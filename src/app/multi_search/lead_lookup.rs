//! Explainable, bounded lead lookup over native DuckDB and loaded tables.
//! Only known identity fields qualify. A text match in an unrelated notes
//! column can never outrank, or masquerade as, a lead identifier.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail, ensure};
use duckdb::{AccessMode, Config, Connection, InterruptHandle, params_from_iter, types::Value};
use eframe::egui;
use dbmaster::sql::quote_ident;
use serde::{Deserialize, Serialize};

use super::OctaApp;
use crate::app::state::TabState;

mod aliases;
mod batch;
mod batch_panel;
mod cache;
mod compare;
mod contact;
mod coverage;
mod decisions;
mod delimited;
#[cfg(unix)]
mod delimited_origin;
mod details;
mod email_domain;
mod email_list;
mod fuzzy_batch;
mod groups;
mod import_model;
mod import_preview;
mod jsonl;
mod jsonl_origin;
pub(crate) use import_preview::{ModelScan, ModelScanJob, ModelScanStatus};
mod loaded;
mod mapping;
mod model;
mod nested_person;
mod origin;
mod original_view;
mod parquet_origin;
mod parquet_source;
mod presets;
mod result_kinds;
mod result_sources;
mod review;
mod rules;
mod sqlite;
mod sqlite_origin;
mod xlsx;
#[cfg(unix)]
mod xlsx_origin;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FieldScope {
    schema: String,
    table: String,
    column: String,
    criteria: details::Criteria,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<details::Facet>,
    // The presence of an empty list means no ranges, not the whole source.
    // Keep on-disk searches/models on the existing format.
    #[serde(skip)]
    ranges: Option<Vec<RangePick>>,
    // The local view can enable this mode without extending saved formats.
    #[serde(skip)]
    email_domain: bool,
}

const MAX_RANGE_PICKS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
struct RangePick {
    source: SourceKey,
    schema: String,
    table: String,
    column: String,
    binding: Option<Arc<CheckedNative>>,
}

impl RangePick {
    fn source_matches(&self, source: &SourceKey) -> bool {
        &self.source == source || matches!(source, SourceKey::Native(path)
            if self.binding.as_ref().is_some_and(|binding| binding.canonical() == path))
    }

    fn relation_matches(&self, source: &SourceKey, schema: Option<&str>, table: &str) -> bool {
        self.source_matches(source)
            && self.schema == schema.unwrap_or_default()
            && (self.table.is_empty() || self.table == table)
    }
}

impl FieldScope {
    fn accepts(want: &str, name: &str) -> bool {
        want.trim().is_empty() || want.trim().eq_ignore_ascii_case(name)
    }

    fn table_matches(&self, schema: Option<&str>, table: &str) -> bool {
        Self::accepts(&self.schema, schema.unwrap_or_default()) && Self::accepts(&self.table, table)
    }

    fn column_matches(&self, column: &str) -> bool {
        Self::accepts(&self.column, column)
    }

    fn allows_relation(&self, source: &SourceKey, schema: Option<&str>, table: &str) -> bool {
        self.table_matches(schema, table) && self.ranges.as_ref().is_none_or(|ranges|
            ranges.iter().any(|pick| pick.relation_matches(source, schema, table)))
    }

    fn matches_range_column(&self, source: &SourceKey, schema: Option<&str>, table: &str, column: &str) -> bool {
        self.ranges.as_ref().is_none_or(|ranges|
            ranges.iter().any(|pick| pick.relation_matches(source, schema, table)
                && (pick.column.is_empty() || pick.column == column)))
    }

    fn allows_column(&self, source: &SourceKey, schema: Option<&str>, table: &str, column: &str) -> bool {
        self.column_matches(column) && self.matches_range_column(source, schema, table, column)
    }

    fn range_bindings(&self) -> impl Iterator<Item = &CheckedNative> {
        self.ranges.iter().flatten().filter_map(|pick| pick.binding.as_deref())
    }

    fn validate_ranges(&self) -> Result<()> {
        if let Some(ranges) = &self.ranges {
            anyhow::ensure!(!ranges.is_empty(), "Add a search range or turn off the range list.");
            anyhow::ensure!(ranges.len() <= MAX_RANGE_PICKS, "Too many search ranges.");
            anyhow::ensure!(self.range_bindings().all(CheckedNative::unchanged),
                "A selected range changed. Reload the catalogue and add it again.");
        }
        Ok(())
    }

    fn ranges_current(&self) -> bool {
        self.range_bindings().all(CheckedNative::unchanged)
    }

    fn loaded_ranges_unique<'a>(&self, id: u64, headers: impl Iterator<Item = &'a str> + Clone) -> bool {
        self.ranges.iter().flatten()
            .filter(|pick| pick.source == SourceKey::Loaded(id) && !pick.column.is_empty())
            .all(|pick| {
                headers.clone().any(|name| name == pick.column)
                    && headers.clone().filter(|name|
                        name.trim().eq_ignore_ascii_case(pick.column.trim())).take(2).count() == 1
            })
    }

    fn accepts_source(&self, source: &SourceKey) -> bool {
        self.ranges.as_ref().is_none_or(|ranges|
            ranges.iter().any(|pick| pick.source_matches(source)))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum SourceKey {
    Native(PathBuf),
    Loaded(u64),
}

enum Event {
    Results(Result<Snapshot>),
    Batch(batch::ResultSet, Vec<CheckedNative>),
    Feed(Phase, Option<HashSet<String>>),
    StopFeed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ResultFilter {
    #[default]
    All,
    Exact,
    Similar,
    Review,
}

impl ResultFilter {
    fn for_rules(self, rules_only: bool) -> Self {
        if rules_only && matches!(self, Self::Exact | Self::Similar) {
            Self::All
        } else {
            self
        }
    }

    fn matches(self, hit: &Hit) -> bool {
        match self {
            Self::All | Self::Review => true,
            Self::Exact => hit.distance == 0,
            Self::Similar => hit.distance > 0,
        }
    }
}

const MAX_HITS: usize = 60;
const MAX_QUERY_CHARS: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
#[repr(u8)]
enum Role {
    // These discriminants participate in existing decision fingerprints.
    Email = 0,
    Id = 1,
    Company = 2,
    Person = 3,
    City = 4,
    EmailDomain = 5,
}

impl Role {
    fn classify(label: &str, ty: &str) -> Option<Self> {
        let header: String = label
            .chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(char::to_lowercase)
            .collect();
        let text = ty == "VARCHAR";
        match header.as_str() {
            "email" | "emailaddress" | "emailadresse" | "workemail" | "businessemail"
            | "contactemail" | "primaryemail"
                if text =>
            {
                Some(Self::Email)
            }
            "id" | "uuid" | "guid" | "leadid" | "contactid" | "personid" | "companyid"
            | "accountid" | "recordid" | "customerid" | "externalid" | "crmidentifier"
            | "kundennummer" | "kundenid" | "firmenid"
                if Self::Id.supports(ty) =>
            {
                Some(Self::Id)
            }
            "company" | "companyname" | "organization" | "organizationname" | "organisation"
            | "organisationname" | "businessname" | "legalname" | "firm" | "firma"
            | "firmenname" | "unternehmen" | "unternehmensname"
                if text =>
            {
                Some(Self::Company)
            }
            "name" | "fullname" | "person" | "personname" | "contactname" | "contact"
            | "firstname" | "lastname" | "givenname" | "familyname" | "surname" | "vorname"
            | "nachname" | "kontaktname" | "ansprechpartner"
                if text =>
            {
                Some(Self::Person)
            }
            _ => None,
        }
    }

    fn supports(self, ty: &str) -> bool {
        ty == "VARCHAR"
            || (self == Self::Id
                && matches!(
                    ty,
                    "UUID"
                        | "TINYINT"
                        | "SMALLINT"
                        | "INTEGER"
                        | "BIGINT"
                        | "HUGEINT"
                        | "UTINYINT"
                        | "USMALLINT"
                        | "UINTEGER"
                        | "UBIGINT"
                        | "UHUGEINT"
                ))
    }

    fn exact(self) -> bool {
        matches!(self, Self::Email | Self::EmailDomain | Self::Id)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RowContext {
    company: Option<(String, String)>,
    person: Option<(String, String)>,
    city: Option<(String, String)>,
    emails: Vec<String>,
    scoped_ids: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
struct Hit {
    path: PathBuf,
    table: String,
    column: String,
    value: String,
    role: Role,
    distance: u32,
    quality: u32,
    alias_match: bool,
    tab: Option<u64>,
    // This ordinal identifies a record only within this search snapshot.
    // It must never be accepted as an action/navigation bookmark.
    scan_row: Option<usize>,
    origin: Option<origin::Anchor>,
    context: RowContext,
    namespace: Option<String>,
    rule_mask: u64,
}

impl Hit {
    fn rank_band(&self) -> u8 {
        if self.role.exact() {
            0
        } else if self.distance == 0 {
            1
        } else if self.alias_match {
            2
        } else {
            3
        }
    }
}

fn keep_best(hits: &mut Vec<Hit>) {
    hits.sort_unstable_by(|a, b| {
        a.rank_band()
            .cmp(&b.rank_band())
            .then_with(|| b.quality.cmp(&a.quality))
            .then_with(|| a.distance.cmp(&b.distance))
            .then_with(|| a.role.cmp(&b.role))
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.table.cmp(&b.table))
            .then_with(|| a.column.cmp(&b.column))
            .then_with(|| a.value.cmp(&b.value))
    });
    // When the fuzzy band overflows, keep the first ranked witness of each
    // spelling before filling the remaining places with the best repeats.
    // The final order (including exact identifiers) is still score order.
    let fuzzy = hits.iter().filter(|hit| hit.distance > 0).count();
    if fuzzy > MAX_HITS && !hits.iter().any(|hit| hit.rule_mask != 0) {
        let mut keys = BTreeSet::new();
        let mut chosen = vec![false; hits.len()];
        let mut remaining = MAX_HITS;
        for (index, hit) in hits.iter().enumerate().filter(|(_, hit)| hit.distance > 0) {
            if remaining == 0 {
                break;
            }
            if spelling_key(hit).is_some_and(|key| keys.insert(key)) {
                chosen[index] = true;
                remaining -= 1;
            }
        }
        let mut exact = 0;
        let mut index = 0;
        hits.retain(|hit| {
            let keep = if hit.distance == 0 {
                exact += 1;
                exact <= MAX_HITS
            } else if chosen[index] {
                true
            } else if remaining > 0 {
                remaining -= 1;
                true
            } else {
                false
            };
            index += 1;
            keep
        });
        return;
    }
    // Keep an independent tail of similar matches so selecting that filter
    // remains useful even when exact hits fill the main list.
    let mut exact = 0;
    let mut similar = 0;
    hits.retain(|hit| {
        let n = if hit.distance == 0 {
            &mut exact
        } else {
            &mut similar
        };
        *n += 1;
        *n <= MAX_HITS
    });
}

fn spelling_key(hit: &Hit) -> Option<(u8, Role, &str)> {
    (matches!(hit.role, Role::Company | Role::Person)
        && !hit.value.trim().is_empty()
        && hit.value.chars().count() < 256)
        .then_some((hit.rank_band(), hit.role, hit.value.as_str()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Exact,
    Similar,
    SameName,
}

#[derive(Clone, Copy)]
struct AliasParam {
    slot: usize,
    count: usize,
}

struct Query<'a> {
    text: &'a str,
    id_text: &'a str,
    email_only: bool,
    domain_only: bool,
    similar: bool,
    technical_id: bool,
    primary: Option<details::Facet>,
    target: Option<details::Facet>,
    conditions: Vec<(details::Facet, &'a str)>,
    check_facets: Vec<details::Facet>,
    rules: Option<rules::Program<'a>>,
    rules_only: bool,
    mixed_batch: bool,
    batch_row_filters: bool,
    company_aliases: Option<&'a aliases::Expansion>,
}

fn technical_id(text: &str) -> bool {
    text.len() >= 16
        && text.bytes().filter(u8::is_ascii_digit).take(4).count() >= 4
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"_:/+=.-".contains(&b))
}

impl<'a> Query<'a> {
    #[cfg(test)]
    fn with_details(raw: &'a str, criteria: &'a details::Criteria) -> Result<Self> {
        Self::with_target(raw, criteria, None)
    }

    fn for_scope(raw: &'a str, scope: &'a FieldScope) -> Result<Self> {
        if !scope.email_domain {
            return Self::with_target(raw, &scope.criteria, scope.target);
        }
        let domain = raw.trim();
        anyhow::ensure!(email_domain::valid(domain), "{}", dbmaster::i18n::t("lead_email_domain.invalid"));
        let mut query = Self::with_target(domain, &scope.criteria, None)?;
        query.email_only = true;
        query.domain_only = true;
        query.similar = false;
        query.technical_id = false;
        Ok(query)
    }

    fn result_role(&self, role: Role) -> Role {
        if self.domain_only && role == Role::Email { Role::EmailDomain } else { role }
    }

    fn with_target(
        raw: &'a str,
        criteria: &'a details::Criteria,
        target: Option<details::Facet>,
    ) -> Result<Self> {
        let id_text = raw;
        let raw = raw.trim();
        let rules = criteria
            .rule
            .as_ref()
            .map(rules::Rule::compile)
            .transpose()?;
        let mut conditions: Vec<_> = criteria.values().collect();
        if conditions
            .iter()
            .any(|(_, v)| v.chars().count() > MAX_QUERY_CHARS)
        {
            bail!("Each detail must be at most {MAX_QUERY_CHARS} characters.");
        }
        let (primary, text) = if !raw.is_empty() {
            (target, raw)
        } else if let Some(target) = target {
            if let Some(i) = conditions.iter().position(|(facet, _)| *facet == target) {
                let (_, value) = conditions.remove(i);
                (Some(target), value)
            } else if rules.is_some() {
                // In rule-only mode select witnesses, not a different rule.
                // Keep all direct details as same-row AND conditions.
                (None, raw)
            } else {
                bail!("{}", dbmaster::i18n::t("lead_target.missing"));
            }
        } else if !conditions.is_empty() {
            let (facet, value) = conditions.remove(0);
            (Some(facet), value)
        } else {
            (None, raw)
        };
        let chars = text.chars().count();
        let rules_only = text.is_empty() && rules.is_some();
        if rules_only
            && let Some(target) = target
            && !rules
                .as_ref()
                .is_some_and(|program| program.terms.iter().any(|(facet, _)| *facet == target))
        {
            bail!("{}", dbmaster::i18n::t("lead_target.rule_missing"));
        }
        if (chars == 0 && !rules_only) || chars > MAX_QUERY_CHARS
            || id_text.chars().take(MAX_QUERY_CHARS + 1).count() > MAX_QUERY_CHARS
        {
            bail!("Enter between 1 and {MAX_QUERY_CHARS} characters.");
        }
        let email_only = primary.is_none() && text.contains('@');
        let similar = rules_only
            || primary.is_some()
            || (!email_only && text.chars().any(char::is_alphabetic));
        // Long, digit-rich machine tokens are only treated as IDs once an
        // exact ID was actually found. Ambiguous names like "3M" still get
        // the name pass, and new/unrecognized IDs don't hide name results.
        let technical_id = primary.is_none() && technical_id(text);
        let check_facets = conditions
            .iter()
            .chain(rules.iter().flat_map(|program| &program.terms))
            .map(|(facet, _)| *facet)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        Ok(Self {
            text,
            id_text,
            email_only,
            domain_only: false,
            similar,
            technical_id,
            primary,
            target,
            conditions,
            check_facets,
            rules,
            rules_only,
            mixed_batch: false,
            batch_row_filters: false,
            company_aliases: None,
        })
    }

    fn needle_for(&self, role: Role) -> &'a str {
        if role == Role::Id { self.id_text } else { self.text }
    }

    fn alias_decision(&self, book: &aliases::Book) -> aliases::Decision {
        if self.email_only
            || self.technical_id
            || self.rules_only
            || self
                .primary
                .is_some_and(|facet| facet != details::Facet::Company)
        {
            aliases::Decision::None
        } else {
            book.resolve(self.text)
        }
    }

    fn with_company_aliases(mut self, expansion: Option<&'a aliases::Expansion>) -> Self {
        self.company_aliases = expansion;
        self
    }

    fn alias_parameter(
        &self,
        role: Role,
        phase: Phase,
        params: &mut Vec<Value>,
    ) -> Option<AliasParam> {
        if role != Role::Company || phase != Phase::Similar || self.rules_only {
            return None;
        }
        let expansion = self
            .company_aliases
            .filter(|value| !value.keys.is_empty())?;
        params.push(Value::List(
            expansion.keys.iter().cloned().map(Value::Text).collect(),
        ));
        Some(AliasParam {
            slot: params.len(),
            count: expansion.keys.len(),
        })
    }

    fn coverage_stages(&self) -> impl Iterator<Item = coverage::Stage> + use<> {
        [
            (!self.rules_only && self.primary.is_none()).then_some(coverage::Stage::Exact),
            self.similar.then_some(coverage::Stage::Similar),
        ]
        .into_iter()
        .flatten()
    }

    fn scan(&self) -> Scan {
        if self.rules_only {
            Scan::RulesOnly
        } else if self.rules.is_some() {
            Scan::WithRules
        } else {
            Scan::Lookup
        }
    }

    fn accepts(&self, phase: Phase, role: Role) -> bool {
        if self.domain_only {
            return phase == Phase::Exact && role == Role::Email;
        }
        if self.mixed_batch {
            return match role {
                Role::Id => true,
                Role::Email => self.email_only,
                Role::Company | Role::Person => self.similar,
                Role::City | Role::EmailDomain => false,
            };
        }
        if self.rules_only {
            return phase != Phase::Exact
                && self.target.is_none_or(|facet| facet.role() == role)
                && self.rules.as_ref().is_some_and(|program| {
                    program.terms.iter().any(|(facet, _)| facet.role() == role)
                });
        }
        if let Some(primary) = self.primary {
            return phase != Phase::Exact && role == primary.role();
        }
        if role == Role::City {
            return false;
        }
        match phase {
            Phase::Exact => role == Role::Id || (self.email_only && role == Role::Email),
            Phase::Similar | Phase::SameName => self.similar && !role.exact(),
        }
    }
}

#[cfg(test)]
type NativePostScan = Box<dyn FnOnce(&Path) + Send>;

#[derive(Default)]
struct Control {
    coverage: Arc<coverage::Ledger>,
    cancelled: AtomicBool,
    active: Mutex<Option<Arc<InterruptHandle>>>,
    warm_native: Option<Arc<Mutex<cache::Cache>>>,
    company_aliases: Option<aliases::Expansion>,
    pending_native: Mutex<cache::Cache>,
    #[cfg(test)]
    after_native_scan: Mutex<Option<NativePostScan>>,
}

impl Control {
    fn reusing(warm_native: Arc<Mutex<cache::Cache>>) -> Self {
        Self {
            warm_native: Some(warm_native),
            ..Self::default()
        }
    }

    fn publish_native(&self, snapshot: &Snapshot) {
        // Called only for a final result delivered to the active receiver.
        // Partial results, failed runs, and superseded receivers cannot seed it.
        if !snapshot.finished
            || self.stopped()
            || !snapshot.errors.is_empty()
            || !snapshot.native_failed.is_empty()
        {
            return;
        }
        if let Some(shared) = &self.warm_native
            && let Ok(mut shared) = shared.lock()
            && let Ok(mut pending) = self.pending_native.lock()
        {
            shared.absorb(std::mem::take(&mut *pending));
        }
    }

    fn discard_pending_native(&self) {
        if let Ok(mut pending) = self.pending_native.lock() {
            *pending = cache::Cache::default();
        }
    }

    fn stop(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        if let Ok(active) = self.active.lock()
            && let Some(handle) = &*active
        {
            handle.interrupt();
        }
    }

    fn stopped(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    fn attach(&self, conn: &Connection) -> bool {
        if let Ok(mut active) = self.active.lock() {
            if self.stopped() {
                return false;
            }
            *active = Some(conn.interrupt_handle());
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Default)]
struct Snapshot {
    hits: Vec<Hit>,
    errors: BTreeSet<String>,
    tables: BTreeSet<(PathBuf, String)>,
    loaded: BTreeMap<u64, loaded::Coverage>,
    native_unmatched: BTreeSet<(PathBuf, String)>,
    native_failed: BTreeSet<(PathBuf, String)>,
    native_files_failed: BTreeSet<PathBuf>,
    native_bindings: Vec<CheckedNative>,
    decision_context: Option<decisions::SearchContext>,
    missing_details: BTreeMap<(PathBuf, String), Vec<details::Facet>>,
    finished: bool,
    #[cfg(test)]
    repeated_native_scans: usize,
    #[cfg(test)]
    company_dictionary_scans: usize,
}

impl Snapshot {
    fn projected_failed(&mut self, path: &Path, problem: &str) {
        self.decision_context = None;
        self.hits
            .retain(|hit| hit.tab.is_some() || hit.path != path);
        self.tables.retain(|(file, _)| file != path);
        self.native_unmatched.retain(|(file, _)| file != path);
        self.native_failed.retain(|(file, _)| file != path);
        self.missing_details.retain(|(file, _), _| file != path);
        self.errors
            .insert(format!("{}: {problem}", file_label(path)));
        self.native_files_failed.insert(path.to_owned());
    }

    fn deliver_native(&mut self, ledger: Option<&coverage::Ledger>) {
        for binding in std::mem::take(&mut self.native_bindings) {
            if !binding.unchanged() {
                if let Some(ledger) = ledger {
                    ledger.invalidate(&SourceKey::Native(binding.canonical().to_owned()));
                }
                self.projected_failed(
                    binding.canonical(),
                    "Native source changed before delivery.",
                );
            }
        }
    }

    fn merge_projected(&mut self, part: Snapshot) {
        self.hits.extend(part.hits);
        keep_best(&mut self.hits);
        self.tables.extend(part.tables);
        self.native_unmatched.extend(part.native_unmatched);
        self.native_failed.extend(part.native_failed);
        self.missing_details.extend(part.missing_details);
    }
}

#[derive(Debug)]
struct ExplicitFormatConflict;

impl std::fmt::Display for ExplicitFormatConflict {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(label(
            dbmaster::i18n::current_language() == "de",
            "Dieselbe Datei wurde in unterschiedlichen Formaten ausgewählt. Entferne die Quelle und wähle nur einen Dateinamen aus.",
            "The same source was selected in different formats. Remove it and select a single file name.",
        ))
    }
}

impl std::error::Error for ExplicitFormatConflict {}

fn projected_failure_notice(binding: &Result<CheckedNative>) -> String {
    if let Err(error) = binding
        && let Some(conflict) = error.downcast_ref::<ExplicitFormatConflict>()
    {
        conflict.to_string()
    } else {
        "Source could not be fully checked.".into()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NativeKind {
    DuckDb,
    Sqlite,
    Xlsx,
    Parquet,
    Jsonl,
    Delimited { tsv: bool, codec: Option<dbmaster::formats::compression::Codec> },
    ConflictingFormat,
}

const DIRECT_SOURCE_EXTENSIONS: &[&str] = &[
    "csv", "tsv", "tab", "duckdb", "ddb", "sqlite", "sqlite3", "db", "xlsx", "xlsm", "parquet", "pq", "parq",
    "jsonl", "ndjson", "gz", "zst",
];

impl NativeKind {
    // Match the picker without sniffing or opening files on the UI thread.
    fn selectable(path: &Path) -> Option<Self> {
        if let Some(kind) = Self::delimited(path) {
            Some(kind)
        } else if path.extension().is_some_and(|ext|
            ext.eq_ignore_ascii_case("duckdb") || ext.eq_ignore_ascii_case("ddb"))
        {
            Some(Self::DuckDb)
        } else if xlsx::candidate(path) {
            Some(Self::Xlsx)
        } else if parquet_source::candidate(path) {
            Some(Self::Parquet)
        } else if jsonl::candidate(path) {
            Some(Self::Jsonl)
        } else if path.extension().is_some_and(|ext| {
            ["sqlite", "sqlite3", "db"]
                .iter()
                .any(|e| ext.eq_ignore_ascii_case(e))
        }) {
            Some(Self::Sqlite)
        } else {
            None
        }
    }

    fn delimited(path: &Path) -> Option<Self> {
        use dbmaster::formats::compression;
        let codec = compression::detect_codec(path);
        let inner = codec.and_then(|_| compression::inner_file_name(path));
        let ext = inner.as_deref().map(Path::new).unwrap_or(path).extension()?;
        if ext.eq_ignore_ascii_case("csv") {
            Some(Self::Delimited { tsv: false, codec })
        } else if ext.eq_ignore_ascii_case("tsv") || ext.eq_ignore_ascii_case("tab") {
            Some(Self::Delimited { tsv: true, codec })
        } else {
            None
        }
    }

    fn candidate(path: &Path) -> Option<Self> {
        if xlsx::candidate(path) {
            Some(Self::Xlsx)
        } else if parquet_source::candidate(path) {
            Some(Self::Parquet)
        } else if jsonl::candidate(path) {
            Some(Self::Jsonl)
        } else if sqlite::candidate(path) {
            Some(Self::Sqlite)
        } else {
            None
        }
    }

    fn from_tab(tab: &TabState, path: &Path) -> Option<Self> {
        match tab.table.format_name.as_deref() {
            Some("SQLite") => Some(Self::Sqlite),
            Some("Excel") if xlsx::candidate(path) => Some(Self::Xlsx),
            Some("Parquet") if parquet_source::candidate(path) => Some(Self::Parquet),
            Some("JSONL") if jsonl::candidate(path) => Some(Self::Jsonl),
            None if tab.large.is_some() && jsonl::candidate(path) => Some(Self::Jsonl),
            None if tab.large.is_some() && parquet_source::candidate(path) => Some(Self::Parquet),
            _ => None,
        }
    }

    fn capture(self, path: &Path) -> Result<NativeBinding> {
        self.capture_pinned(path, None, &Control::default())
    }

    fn capture_pinned(self, path: &Path, pinned: Option<&Path>, control: &Control) -> Result<NativeBinding> {
        match self {
            Self::DuckDb => DuckBinding::capture(path, pinned).map(NativeBinding::DuckDb),
            Self::Sqlite => {
                sqlite::Binding::capture_pinned(path, pinned).map(NativeBinding::Sqlite)
            }
            Self::Xlsx => xlsx::Binding::capture(path).map(NativeBinding::Xlsx),
            Self::Parquet => parquet_source::Binding::capture(path).map(NativeBinding::Parquet),
            Self::Jsonl => jsonl::Binding::capture(path, pinned).map(NativeBinding::Jsonl),
            Self::Delimited { tsv, codec } => {
                delimited::Binding::detect_codec(path, tsv, pinned, codec, control).map(NativeBinding::Delimited)
            }
            Self::ConflictingFormat => Err(ExplicitFormatConflict.into()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum NativeBinding {
    DuckDb(DuckBinding),
    Sqlite(sqlite::Binding),
    Xlsx(xlsx::Binding),
    Parquet(parquet_source::Binding),
    Jsonl(jsonl::Binding),
    Delimited(delimited::Binding),
}

impl NativeBinding {
    fn canonical(&self) -> &Path {
        match self {
            Self::DuckDb(binding) => &binding.canonical,
            Self::Sqlite(binding) => binding.canonical(),
            Self::Xlsx(binding) => binding.canonical(),
            Self::Parquet(binding) => binding.canonical(),
            Self::Jsonl(binding) => binding.canonical(),
            Self::Delimited(binding) => binding.canonical(),
        }
    }

    fn unchanged(&self) -> bool {
        match self {
            Self::DuckDb(binding) => binding.unchanged(),
            Self::Sqlite(binding) => binding.unchanged(),
            Self::Xlsx(binding) => binding.unchanged(),
            Self::Parquet(binding) => binding.unchanged(),
            Self::Jsonl(binding) => binding.unchanged(),
            Self::Delimited(binding) => binding.unchanged(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DuckBinding {
    asked: PathBuf,
    canonical: PathBuf,
    version: origin::SourceVersion,
}

impl DuckBinding {
    fn capture(path: &Path, pinned: Option<&Path>) -> Result<Self> {
        let asked = std::path::absolute(path)?;
        let canonical = asked.canonicalize()?;
        anyhow::ensure!(pinned.is_none_or(|p| p == canonical), "Native source path changed.");
        anyhow::ensure!(std::fs::symlink_metadata(&canonical)?.is_file(), "Expected a DuckDB file.");
        let version = origin::SourceVersion::read(&canonical)?;
        let binding = Self { asked, canonical, version };
        anyhow::ensure!(binding.unchanged(), "DuckDB source changed while it was selected.");
        Ok(binding)
    }

    fn unchanged(&self) -> bool {
        self.asked.canonicalize().is_ok_and(|path| path == self.canonical)
            && std::fs::symlink_metadata(&self.canonical).is_ok_and(|meta| meta.is_file())
            && self.version.check(&self.canonical).is_ok()
    }
}

type NativeAliases = BTreeMap<PathBuf, (NativeKind, BTreeSet<PathBuf>)>;

/// Keep the stable source key separate from the path aliases used to open
/// it. A worker must read the selected physical target, never a new target
/// that won a symlink race; the aliases still participate in delivery proof.
#[derive(Clone)]
struct NativeInputs {
    paths: Vec<PathBuf>,
    native_aliases: NativeAliases,
}

impl From<Vec<PathBuf>> for NativeInputs {
    fn from(paths: Vec<PathBuf>) -> Self {
        Self {
            paths,
            native_aliases: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CheckedNative {
    source: NativeBinding,
    aliases: Vec<NativeBinding>,
}

impl CheckedNative {
    fn canonical(&self) -> &Path {
        self.source.canonical()
    }

    fn unchanged(&self) -> bool {
        self.source.unchanged() && self.aliases.iter().all(NativeBinding::unchanged)
    }

    fn duck_version(&self) -> Result<&origin::SourceVersion> {
        let NativeBinding::DuckDb(binding) = &self.source else {
            bail!("Expected a verified DuckDB source.");
        };
        anyhow::ensure!(self.unchanged(), "DuckDB source or selected link changed. Search again.");
        Ok(&binding.version)
    }
}

#[derive(Default)]
struct NativeSplit {
    duckdb: Vec<PathBuf>,
    pinned_duckdb: BTreeMap<PathBuf, CheckedNative>,
    projected: BTreeMap<PathBuf, Result<CheckedNative>>,
}

impl NativeInputs {
    fn plan_coverage(&self, ledger: &coverage::Ledger, stage: coverage::Stage) {
        for asked in &self.paths {
            let path = if self.native_aliases.contains_key(asked) {
                asked.clone()
            } else {
                asked.canonicalize().unwrap_or_else(|_| asked.clone())
            };
            ledger.native_plan(stage, &path);
        }
    }

    fn split(self) -> NativeSplit {
        self.split_controlled(&Control::default())
    }

    fn split_controlled(self, control: &Control) -> NativeSplit {
        let mut sources = NativeSplit::default();
        for asked in self.paths {
            if control.stopped() {
                break;
            }
            let aliases = self.native_aliases.get(&asked);
            let Some(kind) = aliases
                .map(|(kind, _)| *kind)
                .or_else(|| NativeKind::candidate(&asked))
                .or_else(|| NativeKind::delimited(&asked))
            else {
                sources.duckdb.push(asked);
                continue;
            };
            let primary = if matches!(kind, NativeKind::Delimited { .. }) {
                aliases
                    .and_then(|(_, aliases)| aliases.first())
                    .unwrap_or(&asked)
            } else {
                &asked
            };
            let pinned = aliases.map(|_| asked.as_path());
            let binding = kind.capture_pinned(primary, pinned, control).and_then(|source| {
                let mut covered = Vec::new();
                if let Some((_, aliases)) = aliases {
                    anyhow::ensure!(source.canonical() == asked, "Native source path changed.");
                    for alias in aliases.iter().filter(|alias| *alias != primary) {
                        let other = kind.capture_pinned(alias, pinned, control)?;
                        anyhow::ensure!(other.canonical() == asked, "Native source path changed.");
                        covered.push(other);
                    }
                }
                let binding = CheckedNative {
                    source,
                    aliases: covered,
                };
                anyhow::ensure!(binding.unchanged(), "Native source path changed.");
                Ok(binding)
            });
            let canonical = if aliases.is_some() {
                asked
            } else {
                binding.as_ref().map_or_else(
                    |_| asked.canonicalize().unwrap_or_else(|_| asked.clone()),
                    |source| source.canonical().to_owned(),
                )
            };
            match binding {
                Ok(binding) if kind == NativeKind::DuckDb => {
                    sources.duckdb.push(canonical.clone());
                    sources.pinned_duckdb.insert(canonical, binding);
                }
                // Failed direct bindings take the ordinary per-source
                // failure path, never a fallback read of the new target.
                other => { sources.projected.entry(canonical).or_insert(other); }
            }
        }
        sources
    }
}

fn open(path: &Path) -> Result<Connection> {
    let conf = Config::default().access_mode(AccessMode::ReadOnly)?;
    let conn = Connection::open_with_flags(path, conf)?;
    conn.execute_batch("SET enable_external_access = false; SET threads = 2")?;
    Ok(conn)
}

#[derive(Default)]
struct TableFields {
    relevant: bool,
    rowid_shadowed: bool,
    has_generated: bool,
    columns: Vec<(String, Role)>,
    nested_people: Vec<nested_person::Field>,
    detail_columns: details::Columns<String>,
    company: Option<(bool, String)>,
    person: Option<(bool, String)>,
    city: Option<(bool, String)>,
    emails: Vec<String>,
    scoped_ids: Vec<(String, String)>,
}

type Tables = BTreeMap<(String, String), TableFields>;

fn inventory(
    conn: &Connection,
    query: &Query<'_>,
    phase: Phase,
    fields: &FieldScope,
    path: &Path,
    mappings: &mapping::Mappings,
) -> Result<Tables> {
    let mut stmt = conn.prepare(mapping::NATIVE_FIELDS)?;
    let mut rows = stmt.query([])?;
    let mut tables = BTreeMap::new();
    let source = SourceKey::Native(path.to_owned());
    while let Some(row) = rows.next()? {
        let name: String = row.get(2)?;
        let ty: String = row.get(3)?;
        let key = (row.get::<_, String>(0)?, row.get::<_, String>(1)?);
        if !fields.allows_relation(&source, Some(&key.0), &key.1) {
            continue;
        }
        let rules = mappings.native_rules(path, &key.0, &key.1);
        let entry = tables
            .entry(key.clone())
            .or_insert_with(TableFields::default);
        entry.rowid_shadowed |= name.eq_ignore_ascii_case("rowid");
        let generated = row.get::<_, Option<String>>(4)?.as_deref() != Some("NEVER");
        entry.has_generated |= generated;
        if !generated
            && mapping::explicit_rule(rules, &name).is_none()
            && phase == Phase::Similar
            && fields.target == Some(details::Facet::Person)
            && !query.rules_only
            && (query.batch_row_filters
                || query.check_facets.iter().all(|facet| matches!(facet, details::Facet::Company | details::Facet::City)))
            && let Some(nested) = nested_person::Field::detect(&name, &ty)
            // The catalogue choice names a physical column. The manual
            // filter may still select the synthetic member path.
            && fields.matches_range_column(&source, Some(&key.0), &key.1, nested.root())
            && (fields.column_matches(nested.root()) || fields.column_matches(&nested.label()))
        {
            entry.nested_people.push(nested);
        }
        let (company, city) = mapping::context_columns(rules, &name, &ty);
        if company.is_some() {
            mapping::keep_context(&mut entry.company, company, name.clone());
        }
        if city.is_some() {
            mapping::keep_context(&mut entry.city, city, name.clone());
        }
        let person = mapping::person_context(rules, &name, &ty);
        if person.is_some() {
            mapping::keep_context(&mut entry.person, person, name.clone());
        }
        let role = mapping::role(rules, &name, &ty).or(city.map(|_| Role::City));
        if let Some(facet) = role.and_then(details::Facet::from_role) {
            entry.detail_columns.push(facet, name.clone());
        }
        if role == Some(Role::Email) {
            entry.emails.push(name.clone());
        }
        if role == Some(Role::Id)
            && let Some(space) =
                mapping::namespace(mappings.native_spaces(path, &key.0, &key.1), &name)
        {
            entry.scoped_ids.push((space, name.clone()));
        }
        if fields.allows_column(&source, Some(&key.0), &key.1, &name)
            && let Some(role) = role
        {
            entry.relevant |=
                query.accepts(Phase::Exact, role) || query.accepts(Phase::Similar, role);
            if query.accepts(phase, role) {
                entry.columns.push((name, role));
            }
        }
    }
    Ok(tables)
}

fn normalized_folded(expr: &str) -> String {
    format!(r"trim(regexp_replace({expr}, '[^\p{{L}}\p{{N}}]+', ' ', 'g'))")
}

fn normalized(expr: &str) -> String {
    normalized_folded(&format!("lower(strip_accents({expr}))"))
}

/// Only person fields interpret a single comma between two name parts.
/// Keep the original value untouched for display, grouping and provenance.
fn normalized_person_folded(expr: &str) -> String {
    const PART: &str = r"[\p{L}\p{M}]+(?:[-''’\p{Zs}]+[\p{L}\p{M}]+)*";
    const SPACE: &str = "[[:space:]]";
    let segment = |i| format!("regexp_replace(split_part({expr}, ',', {i}), '^{SPACE}+|{SPACE}+$', '', 'g')");
    let given = segment(2);
    let family = segment(1);
    let ordered = format!(
        "CASE WHEN contains({expr}, ',') THEN
             CASE WHEN regexp_full_match({expr}, '^{SPACE}*{PART}{SPACE}*,{SPACE}*{PART}{SPACE}*$')
                       AND {given} NOT IN ('jr', 'sr', 'ii', 'iii', 'iv', 'v', 'vi', 'vii', 'viii', 'ix', 'x')
                  THEN concat({given}, ' ', {family})
                  ELSE {expr} END ELSE {expr} END"
    );
    normalized_folded(&format!("({ordered})"))
}

fn normalized_person(expr: &str) -> String {
    normalized_person_folded(&format!("lower(strip_accents({expr}))"))
}

/// Short alphabetic names accept only one adjacent swap. A general
/// edit budget of one would admit too many unrelated three-letter names.
fn short_name_swaps(needle: &str) -> String {
    format!(
        "CASE WHEN regexp_full_match({needle}, '[a-z]{{3}}') THEN [
            concat(substr({needle}, 2, 1), left({needle}, 1), right({needle}, 1)),
            concat(left({needle}, 1), right({needle}, 1), substr({needle}, 2, 1))
         ] ELSE []::VARCHAR[] END"
    )
}

#[cfg(test)]
fn column_sql(source: &str, name: &str, role: Role, phase: Phase) -> String {
    column_sql_with_origin(source, name, role, phase, None, false, Scan::Lookup)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scan {
    Lookup,
    LookupDictionary,
    LookupSpellings,
    LookupDiverseDictionary,
    LookupDiverseProjection,
    WithRules,
    RulesOnly,
}

#[cfg(test)]
fn column_sql_with_origin(
    source: &str,
    name: &str,
    role: Role,
    phase: Phase,
    locator: Option<&str>,
    native: bool,
    scan: Scan,
) -> String {
    column_sql_with_company_aliases(source, name, role, phase, locator, native, scan, None)
}

fn column_sql_with_company_aliases(
    source: &str,
    name: &str,
    role: Role,
    phase: Phase,
    locator: Option<&str>,
    native: bool,
    scan: Scan,
    alias_param: Option<AliasParam>,
) -> String {
    debug_assert!(
        alias_param.is_none()
            || (role == Role::Company && phase == Phase::Similar && scan != Scan::RulesOnly)
    );
    let col = quote_ident(name);
    let value = format!("CAST({col} AS VARCHAR)");
    let locator_name = locator;
    let locator = locator.unwrap_or("NULL::BIGINT");
    let direct_digest = if native {
        format!("sha256({value})")
    } else {
        "NULL::VARCHAR".into()
    };
    let scored_digest = if native {
        "sha256(hit.raw)"
    } else {
        "NULL::VARCHAR"
    };
    if scan == Scan::RulesOnly {
        // The derived source already verifies this cell as a contributing
        // witness for a satisfied branch. Rule-only ordering is unscored.
        let shown = if role == Role::City {
            format!("trim({value})")
        } else {
            value
        };
        // A satisfied rule is not an exact-name comparison. Keep the
        // origin digest tied to the raw stored value and sort the shown
        // city value just as the already-trimmed loaded path does.
        return format!(
            "SELECT left({shown}, 256), 4294967295::UINTEGER, 0, {locator}, {direct_digest}, lead_mask
             FROM {source} WHERE $1::VARCHAR IS NOT NULL
             ORDER BY {shown}, {locator} LIMIT {MAX_HITS}"
        );
    }
    let mask = if scan == Scan::WithRules {
        ", lead_mask"
    } else {
        ""
    };
    let packed = if scan == Scan::WithRules {
        ", mask := lead_mask"
    } else {
        ""
    };
    let unpacked = if scan == Scan::WithRules {
        ", hit.mask"
    } else {
        ""
    };
    match role {
        // A table/session collation must not create an exact identity.
        // Match the exact batch's binary equality after role-specific
        // normalisation, without encoding every scanned value.
        Role::Email => {
            let keys = email_list::keys_sql(&value);
            let visible = email_list::visible_sql(&value);
            let over_limit = email_list::over_limit_sql(&value);
            format!(
                "SELECT {visible}, 0, 10000, {locator}, {direct_digest}{mask} FROM {source}
                 WHERE (lower(trim({value})) COLLATE \"binary\" = lower($1) COLLATE \"binary\"
                        AND NOT {over_limit})
                    OR list_contains({keys}, encode(lower($1))) LIMIT {MAX_HITS}"
            )
        }
        Role::EmailDomain => format!(
            "SELECT left(trim({value}), 256), 0, 10000, {locator}, {direct_digest}{mask} FROM {source}
             WHERE {} ORDER BY trim({value}) COLLATE \"binary\", {locator} LIMIT {MAX_HITS}",
            email_domain::sql_predicate(&value)
        ),
        Role::Id => format!(
            "SELECT left({value}, 256), 0, 10000, {locator}, {direct_digest}{mask} FROM {source}
             WHERE {value} COLLATE \"binary\" = $1 COLLATE \"binary\" LIMIT {MAX_HITS}"
        ),
        Role::Person | Role::Company | Role::City
            if phase == Phase::SameName || role == Role::City =>
        {
            // The input can contain columns called needle, token or digit.
            // Keep the catalogue identifiers and query parameters separate.
            let col = format!("lead_rows.{col}");
            let value = format!("CAST({col} AS VARCHAR)");
            let locator = locator_name.map_or_else(
                || "NULL::BIGINT".to_owned(),
                |name| format!("lead_rows.{}", quote_ident(name)),
            );
            let digest = if native { format!("sha256({value})") } else { direct_digest };
            let mask = if scan == Scan::WithRules { ", lead_rows.lead_mask" } else { "" };
            let shown = if role == Role::City {
                format!("trim({value})")
            } else {
                value.clone()
            };
            let city_limit = if role == Role::City {
                format!(" AND length({shown}) <= 512")
            } else {
                String::new()
            };
            let normalize = if role == Role::Person { normalized_person } else { normalized };
            let norm = normalize(&shown);
            let needle = normalize("$1");
            // A whole word in a normalized exact name must already be
            // present in the case- and accent-folded text. Testing the
            // longest word first avoids running the regex over every row.
            let exact = format!(
                "CASE WHEN contains(lower(strip_accents({value})), lead_terms.token)
                      THEN {norm} = lead_terms.needle ELSE FALSE END"
            );
            let (anchor, params, predicate) = if phase == Phase::SameName {
                // In the bundled DuckDB, accent removal uses canonical
                // decomposition/composition and marks removal, not
                // compatibility mappings. Neither that nor lower() can
                // introduce an ASCII digit. Test only one digit: a run can
                // be split in the input by marks which strip_accents removes.
                // Keep the entire old check for a token with no ASCII digit.
                (
                    ", anchor AS (SELECT *, regexp_extract(token, '[0-9]') AS digit FROM p)",
                    "anchor",
                    format!(
                        "CASE WHEN lead_terms.digit = '' OR contains({value}, lead_terms.digit)
                              THEN {exact} ELSE FALSE END"
                    ),
                )
            } else {
                ("", "p", exact)
            };
            format!(
                "WITH q AS (SELECT {needle} AS needle),
                 p AS (SELECT needle, list_reduce(string_split(needle, ' '),
                     lambda a, b: CASE WHEN length(a) >= length(b) THEN a ELSE b END) AS token FROM q){anchor}
                 SELECT left({shown}, 256), 0, 10000, {locator}, {digest}{mask}
                 FROM {source} AS lead_rows, {params} AS lead_terms
                 WHERE {col} IS NOT NULL AND length(lead_terms.needle) > 0{city_limit}
                   AND {predicate}
                 ORDER BY {value} LIMIT {MAX_HITS}"
            )
        }
        Role::Person | Role::Company => {
            // Compare only candidates within the possible edit-distance band.
            // DuckDB keeps the projection narrow and applies a bounded top-N.
            // Of k+1 query blocks separated by one guard character, at least
            // one must survive k edits. Even an adjacent swap cannot touch
            // two blocks. Skip expensive distance calculations without
            // losing candidates, including typos at the start of the name.
            // An alphanumeric block that survives name normalization also
            // exists before punctuation is folded. A block with a space is
            // retained conservatively. Most rows avoid regex and distance.
            let (norm, needle) = if role == Role::Person {
                (normalized_person_folded("folded"), normalized_person("$1"))
            } else {
                (normalized_folded("folded"), normalized("$1"))
            };
            // Only a confirmed company group adds these fragments. Test the
            // longest word of each registered spelling before normalizing the
            // row, and evaluate both kinds of evidence in one column scan.
            let (q_alias, keys, gate, alternate, hit, score, include, pack, rank, select) =
                if let Some(AliasParam { slot, count }) = alias_param {
                    (
                        format!(", ${slot}::VARCHAR[] AS alias_keys, list_transform(${slot}::VARCHAR[],
                            lambda key: list_reduce(string_split(key, ' '),
                                lambda a, b: CASE WHEN length(a) >= length(b) THEN a ELSE b END)) AS alias_tokens"),
                        ", alias_keys",
                        (1..=count).map(|i| format!(" OR contains(folded, alias_tokens[{i}])")).collect::<String>(),
                        " WHEN list_contains(alias_keys, norm) THEN 1",
                        ", coalesce(norm <> needle AND list_contains(alias_keys, norm), false) AS alias_match",
                        "CASE WHEN alias_match THEN 9900 ELSE CAST(round(10000.0 * (n - distance) / n) AS INTEGER) END",
                        " OR alias_match",
                        ", alias_match := alias_match",
                        "CASE WHEN alias_match THEN -1 ELSE 10000 - quality END",
                        ", hit.alias_match",
                    )
                } else {
                    (
                        String::new(), "", String::new(), "", "",
                        "CAST(round(10000.0 * (n - distance) / n) AS INTEGER)",
                        "", "", "10000 - quality", "",
                    )
                };
            let marker = if alias_param.is_some() { ", alias_match" } else { "" };
            let tokens = if alias_param.is_some() { ", alias_tokens" } else { "" };
            let diverse_dictionary = scan == Scan::LookupDiverseDictionary;
            let dictionary = scan == Scan::LookupDictionary || diverse_dictionary;
            let (words, witnesses, final_source) = if dictionary {
                debug_assert!(native && locator == "rowid");
                // Only dictionary_has_binary_order may select this path:
                // plain VARCHAR equality then keeps raw spellings distinct
                // without encoding every row twice. Keep the first N spellings
                // per band; every lower spelling already has N witnesses ahead
                // of it. Reopen by exact raw text and rank physical rows by the
                // same score, spelling and locator as the streaming scan.
                let words = format!(
                    "SELECT original, lower(strip_accents(original)) AS folded,
                            NULL::BIGINT AS source_locator
                     FROM (SELECT DISTINCT {value} AS original FROM {source}
                           WHERE {col} IS NOT NULL AND length({value}) <= 512) raw_keys"
                );
                let witness_alias = if alias_param.is_some() { ", shortlist.selected.alias_match AS alias_match" } else { "" };
                let length_band = if diverse_dictionary {
                    // Truncated names still compete for ordinary row slots,
                    // but cannot fill the shortlist for whole spellings.
                    ", distance > 0 AND length(original) < 256"
                } else {
                    ""
                };
                let witnesses = format!(
                    ", shortlist AS (
                       SELECT unnest(arg_min(
                          struct_pack(raw := original, distance := distance, quality := quality{pack}),
                          struct_pack(rank_loss := {rank}, source_value := original), {MAX_HITS}
                       )) AS selected FROM scores GROUP BY distance = 0{length_band}
                     ), witnesses AS (
                       SELECT shortlist.selected.raw AS original, lead_witnesses.rowid AS source_locator,
                              shortlist.selected.distance AS distance, shortlist.selected.quality AS quality{witness_alias}
                       FROM {source} AS lead_witnesses JOIN shortlist
                         ON CAST(lead_witnesses.{col} AS VARCHAR) = shortlist.selected.raw
                     )"
                );
                (words, witnesses, "witnesses")
            } else {
                (
                    format!("SELECT {value} AS original, lower(strip_accents({value})) AS folded,
                                    {locator} AS source_locator{mask} FROM {source}
                             WHERE {col} IS NOT NULL AND length({value}) <= 512"),
                    String::new(),
                    "scores",
                )
            };
            let reserve_priority = "priority := CASE WHEN distance > 0 AND within_spelling = 1
                                          AND length(original) < 256 THEN 0 ELSE 1 END, ";
            let (witnesses, final_source, priority) = if diverse_dictionary {
                // The raw shortlist is already distinct and bounded. Keep
                // bounded row locators per spelling before allocating the
                // global places; no second scan or unbounded row window.
                (
                    format!(
                        "{witnesses}, bounded_witnesses AS (
                            SELECT original, distance, quality{marker},
                                   unnest(arg_min(source_locator, source_locator, {MAX_HITS})) AS source_locator
                            FROM witnesses GROUP BY original, distance, quality{marker}
                        ), variety AS (
                            SELECT *, row_number() OVER (PARTITION BY original, distance = 0
                                                        ORDER BY source_locator) AS within_spelling
                            FROM bounded_witnesses
                        )"
                    ),
                    "variety",
                    reserve_priority,
                )
            } else if scan == Scan::LookupDiverseProjection {
                // A projection is already bounded to one block of slots.
                // Keep one witness per whole spelling before repeat rows,
                // using raw bytes to keep case and accents distinct.
                (
                    ", variety AS (
                         SELECT *, row_number() OVER (PARTITION BY encode(original), distance = 0
                                                     ORDER BY source_locator) AS within_spelling
                         FROM scores
                     )".to_owned(),
                    "variety",
                    reserve_priority,
                )
            } else if scan == Scan::LookupSpellings {
                // Unbounded native input uses an optional rescue scan rather
                // than a window over all matched physical rows.
                (
                    format!(
                        "{witnesses}, spelling_starts AS (
                            SELECT any_value(original) AS original, min(source_locator) AS source_locator,
                                   distance, quality{marker}
                            FROM {final_source}
                            WHERE distance > 0 AND length(original) < 256
                            GROUP BY encode(original), distance, quality{marker}
                        )"
                    ),
                    "spelling_starts",
                    "",
                )
            } else {
                (witnesses, final_source, "")
            };
            let swaps = short_name_swaps("needle");
            format!(
                "WITH q AS (SELECT {needle} AS needle{q_alias}),
                 limits AS (SELECT needle, length(needle) AS n{keys}{tokens}, {swaps} AS short_swaps,
                    CASE WHEN n < 4 THEN 0 WHEN n < 8 THEN 1 WHEN n < 15 THEN 2 ELSE 3 END AS max_edits
                    FROM q),
                 widths AS (SELECT *, (n - max_edits) // (max_edits + 1) AS block FROM limits),
                 params AS (SELECT *, left(needle, block) AS s0,
                        substr(needle, block + 2, block) AS s1,
                        substr(needle, 2 * block + 3, block) AS s2,
                        substr(needle, 3 * block + 4, block) AS s3 FROM widths),
                 words AS ({words}),
                 candidates AS (
                    SELECT original, source_locator, needle, n, max_edits, s0, s1, s2, s3, short_swaps{keys}{mask},
                        CASE WHEN (contains(s0, ' ') OR contains(folded, s0))
                               OR (max_edits >= 1 AND (contains(s1, ' ') OR contains(folded, s1)))
                               OR (max_edits >= 2 AND (contains(s2, ' ') OR contains(folded, s2)))
                               OR (n = 3 AND (contains(folded, short_swaps[1]) OR contains(folded, short_swaps[2])))
                               OR (max_edits >= 3 AND (contains(s3, ' ') OR contains(folded, s3))){gate}
                        THEN {norm} END AS norm
                    FROM words, params WHERE n >= 1),
                 distances AS (SELECT original, source_locator, n, max_edits{mask},
                    list_contains(short_swaps, norm) AS short_swap,
                    CASE WHEN norm = needle THEN 0{alternate}
                         WHEN short_swap THEN 1
                         WHEN max_edits > 0 AND abs(length(norm) - n) <= max_edits
                           AND (contains(norm, s0)
                                OR (max_edits >= 1 AND contains(norm, s1))
                                OR (max_edits >= 2 AND contains(norm, s2))
                                OR (max_edits >= 3 AND contains(norm, s3)))
                         THEN damerau_levenshtein(norm, needle) END AS distance{hit}
                    FROM candidates),
                 scores AS (SELECT original, source_locator, distance,
                        {score} AS quality{mask}{marker}
                    FROM distances WHERE distance <= max_edits OR short_swap{include}){witnesses}
                 SELECT left(hit.raw, 256), hit.distance, hit.quality, hit.locator, {scored_digest}{unpacked}{select}
                 FROM (SELECT unnest(arg_min(
                    struct_pack(raw := original, distance := distance, quality := quality, locator := source_locator{packed}{pack}),
                    struct_pack({priority}rank_loss := {rank}, source_value := original,
                        source_locator := coalesce(source_locator, -1)), {MAX_HITS}
                 )) AS hit FROM {final_source} GROUP BY distance = 0)
                 ORDER BY hit.quality DESC, hit.raw, hit.locator"
            )
        }
        Role::City => unreachable!("city uses normalized exact comparison"),
    }
}

#[cfg(test)]
fn inspect_column(
    conn: &Connection,
    source: &str,
    name: &str,
    role: Role,
    query: &str,
    phase: Phase,
) -> Result<Vec<(String, u32, u32)>> {
    let mut stmt = conn.prepare(&column_sql(source, name, role, phase))?;
    Ok(stmt
        .query_map([query], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<Vec<_>, _>>()?)
}

fn attach_native_context(
    conn: &Connection,
    source: &str,
    hits: &mut [Hit],
    path: &Path,
    target: &str,
    columns: &TableFields,
    version: &origin::SourceVersion,
) -> Result<()> {
    let (company, person, city) = (
        columns.company.as_ref().map(|(_, c)| c.as_str()),
        columns.person.as_ref().map(|(_, c)| c.as_str()),
        columns.city.as_ref().map(|(_, c)| c.as_str()),
    );
    if company.is_none()
        && person.is_none()
        && city.is_none()
        && columns.emails.is_empty()
        && columns.scoped_ids.is_empty()
    {
        return Ok(());
    }
    let rowid = |hit: &Hit| match &hit.origin {
        Some(origin::Anchor::Native { rowid, version: captured, .. }
            | origin::Anchor::NestedNative { rowid, version: captured, .. })
            if hit.path == path && hit.table == target && captured == version => Some(*rowid),
        _ => None,
    };
    let ids: BTreeSet<_> = hits.iter().filter_map(rowid).collect();
    if ids.is_empty() || version.check(path).is_err() {
        return Ok(());
    }
    let expr = |name: Option<&str>| {
        name.map_or_else(
            || "NULL::VARCHAR".to_owned(),
            |name| format!("left(trim(CAST({} AS VARCHAR)), 128)", quote_ident(name)),
        )
    };
    // The only interpolated values are checked catalogue identifiers and
    // integer rowids returned by the same, read-only DuckDB connection.
    let ids = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
    // Keep contextual identity values complete, never use a display
    // truncation as an equality key. Each configured field is represented in
    // catalogue order so scope names can be paired to their exact ID column.
    let complete = |name: &str, trim: bool| {
        let v = format!("CAST({} AS VARCHAR)", quote_ident(name));
        let v = if trim { format!("trim({v})") } else { v };
        format!("CASE WHEN length({v}) BETWEEN 1 AND 256 THEN {v} END")
    };
    let mut projection = vec![expr(company), expr(person), expr(city)];
    projection.extend(columns.emails.iter().map(|name| complete(name, true)));
    projection.extend(
        columns
            .scoped_ids
            .iter()
            .map(|(_, name)| complete(name, false)),
    );
    let mut stmt = conn.prepare(&format!(
        "SELECT rowid, {} FROM {source} WHERE rowid IN ({ids})",
        projection.join(", ")
    ))?;
    let read =
        |r: &duckdb::Row<'_>, i, field: Option<&str>| -> duckdb::Result<Option<(String, String)>> {
            let v = r.get::<_, Option<String>>(i)?;
            Ok(field
                .zip(v.filter(|s| !s.is_empty()))
                .map(|(key, value)| (key.to_owned(), value)))
        };
    let mut records: BTreeMap<i64, RowContext> = BTreeMap::new();
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let mut emails = Vec::new();
        let mut scoped_ids = Vec::new();
        for index in 0..columns.emails.len() {
            if let Some(value) = row.get::<_, Option<String>>(4 + index)? {
                emails.push(value);
            }
        }
        let offset = 4 + columns.emails.len();
        for (index, (space, _)) in columns.scoped_ids.iter().enumerate() {
            if let Some(value) = row.get::<_, Option<String>>(offset + index)? {
                scoped_ids.push((space.clone(), value));
            }
        }
        records.insert(
            row.get(0)?,
            RowContext {
                company: read(row, 1, company)?,
                person: read(row, 2, person)?,
                city: read(row, 3, city)?,
                emails,
                scoped_ids,
            },
        );
    }
    if version.check(path).is_ok() {
        for hit in hits {
            if let Some(record) = rowid(hit).and_then(|id| records.get(&id)) {
                hit.context = record.clone();
            }
        }
    }
    Ok(())
}

fn missing_is_partial(snapshot: &Snapshot, key: &(PathBuf, String)) -> bool {
    snapshot
        .missing_details
        .get(key)
        .is_some_and(|fields| !fields.is_empty())
}

/// One throttle for all provisional emissions in the current phase.
/// Callers check readiness before expensive validation or merging hits.
struct SearchPreview<'a> {
    enabled: bool,
    last: Option<Instant>,
    send: &'a mut dyn FnMut(&Snapshot),
}

impl SearchPreview<'_> {
    fn ready(&self, control: &Control) -> bool {
        self.enabled
            && !control.stopped()
            && self
                .last
                .is_none_or(|last| last.elapsed() >= Duration::from_millis(200))
    }

    fn emit(&mut self, snapshot: &Snapshot) {
        if !snapshot.hits.is_empty() {
            (self.send)(snapshot);
            self.last = Some(Instant::now());
        }
    }
}

enum NativeScan {
    Done,
    RestartWithoutMemo,
}

fn search_file(
    path: &Path,
    query: &Query<'_>,
    phase: Phase,
    control: &Control,
    snapshot: &mut Snapshot,
    fields: &FieldScope,
    mappings: &mapping::Mappings,
    may_memoise: bool,
    preview: &mut SearchPreview<'_>,
    pinned: Option<&CheckedNative>,
) -> Result<NativeScan> {
    if let Some(binding) = pinned {
        let version = binding.duck_version()?;
        control.coverage.watch_projected(binding);
        let conn = open(path)?;
        binding.duck_version()?;
        if !control.attach(&conn) {
            return Ok(NativeScan::Done);
        }
        // Do not publish a direct source mid-scan until its selected
        // aliases and DB/WAL version have survived the complete pass.
        let mut staged = snapshot.clone();
        let mut quiet = SearchPreview { enabled: false, last: None, send: &mut |_| {} };
        let scan = NativeFile { path, conn: &conn, version: Some(version) }
            .scan(query, phase, control, &mut staged, fields, mappings, None, &mut quiet);
        drop(conn);
        #[cfg(test)]
        if let Some(after_scan) = control.after_native_scan.lock().unwrap().take() {
            after_scan(path);
        }
        binding.duck_version()?;
        scan?;
        if !control.stopped() {
            *snapshot = staged;
        }
        return Ok(NativeScan::Done);
    }
    let version = origin::SourceVersion::read(path).ok();
    if let Some(version) = &version {
        control.coverage.watch_duckdb(path, version);
    }
    let conn = open(path)?;
    if !control.attach(&conn) {
        return Ok(NativeScan::Done);
    }
    // Memoise only the plain Similar pass. IDs/emails, identifier fallback,
    // rule/criteria queries, and loaded/edited tabs always follow the real scan.
    // The local Unix file version includes inode and change time for DB and WAL.
    let repeat = control
        .warm_native
        .as_deref()
        .zip(version.as_ref())
        .filter(|(_, stamp)| {
            may_memoise
                && cfg!(unix)
                && phase == Phase::Similar
                && query.primary.is_none()
                && query.check_facets.is_empty()
                && query.scan() == Scan::Lookup
                && stamp.check(path).is_ok()
        });
    let mut memo = repeat.and_then(|(shared, stamp)| {
        let sql = format!("SELECT CAST(to_json([{}, {}]) AS VARCHAR)", normalized("$1"), normalized_person("$1"));
        // Use the very same normaliser as the DuckDB scan (not a Rust
        // approximation). Different spellings can share a fuzzy scan only
        // when they have exactly the same SQL needle.
        let needle: String = conn.query_row(&sql, [query.text], |r| r.get(0)).ok()?;
        (needle != r#"["",""]"#).then_some(NativeMemo {
            shared,
            stamp,
            needle,
            pending: cache::Cache::default(),
            reused: false,
        })
    });
    if let Some(memo) = &mut memo {
        // No cache-backed hit reaches the progressive snapshot before the
        // postimage. A path replacement cannot evict other sources' top hits
        // from the live snapshot while invalid cached candidates are present.
        let mut staged = snapshot.clone();
        let file = NativeFile {
            path,
            conn: &conn,
            version: version.as_ref(),
        };
        file.scan(
            query,
            phase,
            control,
            &mut staged,
            fields,
            mappings,
            Some(memo),
            preview,
        )?;
        #[cfg(test)]
        if let Some(after_scan) = control.after_native_scan.lock().unwrap().take() {
            after_scan(path);
        }
        if control.stopped() {
            return Ok(NativeScan::Done);
        }
        if memo.stamp.check(path).is_ok() {
            if let Ok(mut pending) = control.pending_native.lock() {
                pending.absorb(std::mem::take(&mut memo.pending));
            }
            *snapshot = staged;
            return Ok(NativeScan::Done);
        }
        if !memo.reused {
            // No cached evidence was used. Keep the live read (e.g. a mere
            // timestamp update) but neither publish it nor offer stale row
            // bookmarks from this file.
            for hit in &mut staged.hits {
                if hit.tab.is_none() && hit.path == path {
                    hit.origin = None;
                    hit.context = RowContext::default();
                }
            }
            control
                .coverage
                .invalidate(&SourceKey::Native(path.to_owned()));
            *snapshot = staged;
            return Ok(NativeScan::Done);
        }

        // The global top-N may have discarded records belonging to
        // unrelated files or loaded tabs. Recovering just this file could
        // not restore those records; rerun the whole lookup once, live.
        Ok(NativeScan::RestartWithoutMemo)
    } else {
        NativeFile {
            path,
            conn: &conn,
            version: version.as_ref(),
        }
        .scan(
            query, phase, control, snapshot, fields, mappings, None, preview,
        )?;
        if version
            .as_ref()
            .is_some_and(|stamp| stamp.check(path).is_err())
        {
            control
                .coverage
                .invalidate(&SourceKey::Native(path.to_owned()));
        }
        Ok(NativeScan::Done)
    }
}

struct NativeMemo<'a> {
    shared: &'a Mutex<cache::Cache>,
    stamp: &'a origin::SourceVersion,
    needle: String,
    pending: cache::Cache,
    reused: bool,
}

/// Dictionary deduplication and reopening require byte-for-byte equality.
/// Do not select or rank rows that depend on a session or table collation.
/// DuckDB exposes recreated table DDL here (information_schema does not
/// report column collations). Err on the side of the streaming scan.
fn dictionary_has_binary_order(conn: &Connection, db: &str, schema: &str, table: &str) -> bool {
    conn.query_row(
        "SELECT current_setting('default_collation') = '' AND NOT contains(lower(sql), 'collate')
         FROM duckdb_tables()
         WHERE database_name = ? AND schema_name = ? AND table_name = ?",
        [db, schema, table],
        |r| r.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

struct NativeFile<'a> {
    path: &'a Path,
    conn: &'a Connection,
    version: Option<&'a origin::SourceVersion>,
}

impl NativeFile<'_> {
    fn scan(
        self,
        query: &Query<'_>,
        phase: Phase,
        control: &Control,
        snapshot: &mut Snapshot,
        fields: &FieldScope,
        mappings: &mapping::Mappings,
        mut memo: Option<&mut NativeMemo<'_>>,
        preview: &mut SearchPreview<'_>,
    ) -> Result<()> {
        let Self {
            path,
            conn,
            version,
        } = self;
        let db: String = conn.query_row("SELECT current_database()", [], |r| r.get(0))?;
        use coverage::{Stage, State};
        let stage = Stage::from(phase);
        let tables = inventory(conn, query, phase, fields, path, mappings)?;
        let labels: Vec<_> = tables
            .keys()
            .map(|(schema, table)| format!("{}.{}", quote_ident(schema), quote_ident(table)))
            .collect();
        control.coverage.native_catalog(stage, path, &labels);
        let table_count = labels.len();
        let large_file = phase == Phase::Similar
            && std::fs::metadata(path).is_ok_and(|meta| meta.len() >= 64 * 1024 * 1024);
        for (index, (((schema, table), mut cols), label)) in tables.into_iter().zip(labels).enumerate()
        {
            if control.stopped() {
                break;
            }
            let source = format!(
                "{}.{}.{}",
                quote_ident(&db),
                quote_ident(&schema),
                quote_ident(&table)
            );
            let nested: Vec<_> = cols.nested_people.iter()
                .filter(|field| !cols.rowid_shadowed && version.is_some() && field.is_text_in(conn, &source))
                .collect();
            for field in &nested {
                cols.detail_columns.push(details::Facet::Person, field.label());
            }
            let key = (path.to_owned(), label.clone());
            let missing = cols.detail_columns.missing(query);
            if !missing.is_empty() {
                snapshot.missing_details.insert(key.clone(), missing);
            }
            if !cols.detail_columns.can_search(query) {
                control
                    .coverage
                    .native_table(stage, path, &label, State::Skipped);
                continue;
            }
            if !cols.relevant && nested.is_empty() {
                control
                    .coverage
                    .native_table(stage, path, &label, State::Skipped);
                snapshot.native_unmatched.insert(key);
                continue;
            }
            if cols.columns.is_empty() && nested.is_empty() {
                control
                    .coverage
                    .native_table(stage, path, &label, State::Skipped);
                continue;
            }
            if cols.has_generated {
                control.coverage.deny_contact();
            }
            control
                .coverage
                .native_table(stage, path, &label, State::Running);
            let mut failed = false;
            let mut matched = false;
            snapshot.tables.insert(key.clone());
            let spaces = mappings.native_spaces(path, &schema, &table);
            for (index, (column, role)) in cols.columns.iter().enumerate() {
                let role = *role;
                let namespace = (role == Role::Id)
                    .then(|| mapping::namespace(spaces, column))
                    .flatten();
                if control.stopped() {
                    break;
                }
                let locator = (!cols.rowid_shadowed && version.is_some()).then_some("rowid");
                let found = (|| -> Result<Vec<Hit>> {
                    let mut params = vec![Value::Text(query.needle_for(role).to_owned())];
                    let projected;
                    let (relation, field, locator) = if query.check_facets.is_empty() {
                        (source.as_str(), column.as_str(), locator)
                    } else {
                        let earlier = cols.detail_columns.earlier(query, |field| {
                            cols.columns[..index].iter().any(|(name, _)| name == field)
                        });
                        projected = details::native_source(
                            &source,
                            column,
                            locator.is_some(),
                            role,
                            (&cols.detail_columns, &earlier),
                            query,
                            &mut params,
                        );
                        (
                            projected.as_str(),
                            "lead_value",
                            locator.map(|_| "lead_origin"),
                        )
                    };
                    let alias_param = query.alias_parameter(role, phase, &mut params);
                    let sql_role = query.result_role(role);
                    let sql = column_sql_with_company_aliases(
                        relation,
                        field,
                        sql_role,
                        phase,
                        locator,
                        locator.is_some(),
                        query.scan(),
                        alias_param,
                    );
                    let hit = |raw: cache::Candidate, rule_mask: u64| Hit {
                        path: path.to_owned(),
                        table: label.clone(),
                        column: column.clone(),
                        value: raw.value,
                        role: sql_role,
                        distance: raw.distance,
                        quality: raw.quality,
                        alias_match: raw.alias_match,
                        tab: None,
                        scan_row: None,
                        origin: raw.rowid.zip(raw.digest).zip(version).map(
                            |((rowid, digest), version)| origin::Anchor::Native {
                                rowid,
                                digest,
                                version: version.clone(),
                            },
                        ),
                        context: RowContext::default(),
                        namespace: namespace.clone(),
                        rule_mask,
                    };
                    // Any virtual column is conservatively live: a context field
                    // or relevance mapping may otherwise depend on evaluation
                    // not represented by the filesystem stamp.
                    let key = memo
                        .as_deref()
                        .filter(|_| !cols.has_generated && locator.is_some())
                        .map(|memo| {
                            let key = cache::Key::new(path, memo.stamp, &sql, &memo.needle);
                            if alias_param.is_some() {
                                key.with_aliases(
                                    &query.company_aliases.expect("alias parameter").keys,
                                )
                            } else {
                                key
                            }
                        });
                    if let Some(key) = &key
                        && let Some(memo) = &mut memo
                        && let Ok(mut shared) = memo.shared.lock()
                        && let Some(found) = shared.get(key)
                    {
                        memo.reused = true;
                        #[cfg(test)]
                        {
                            snapshot.repeated_native_scans += 1;
                        }
                        return Ok(found.iter().cloned().map(|raw| hit(raw, 0)).collect());
                    }
                    let read = |sql: &str| -> Result<Vec<(cache::Candidate, u64)>> {
                        let mut stmt = conn.prepare(sql)?;
                        let mut rows = stmt.query(params_from_iter(params.iter()))?;
                        let mut hits = Vec::new();
                        while let Some(r) = rows.next()? {
                            hits.push((
                                cache::Candidate {
                                    value: r.get(0)?,
                                    distance: r.get(1)?,
                                    quality: r.get(2)?,
                                    rowid: r.get(3)?,
                                    digest: r.get(4)?,
                                    alias_match: alias_param.is_some()
                                        && r.get(if query.rules.is_some() { 6 } else { 5 })?,
                                },
                                if query.rules.is_some() { r.get(5)? } else { 0 },
                            ));
                        }
                        Ok(hits)
                    };
                    let grouped = large_file
                        && role == Role::Company
                        && query.scan() == Scan::Lookup
                        && query.check_facets.is_empty()
                        && !cols.has_generated
                        && locator == Some("rowid")
                        && dictionary_has_binary_order(conn, &db, &schema, &table)
                        && fuzzy_batch::prefers_dictionary_for_column(
                            conn,
                            relation,
                            field,
                            224.0 * 1024.0 * 1024.0,
                            4,
                            fuzzy_batch::DictionaryKeys::VerifiedBinaryText,
                        )
                        .unwrap_or(false);
                    if control.stopped() {
                        return Ok(Vec::new());
                    }
                    let mut used_dictionary = false;
                    let mut entries = if grouped {
                        let grouped_sql = column_sql_with_company_aliases(
                            relation,
                            field,
                            role,
                            phase,
                            locator,
                            true,
                            Scan::LookupDiverseDictionary,
                            alias_param,
                        );
                        match read(&grouped_sql) {
                            Ok(entries) => {
                                used_dictionary = true;
                                #[cfg(test)]
                                {
                                    snapshot.company_dictionary_scans += 1;
                                }
                                entries
                            }
                            Err(_) if !control.stopped() => read(&sql)?,
                            Err(error) => return Err(error),
                        }
                    } else {
                        read(&sql)?
                    };
                    let mut memo_safe = true;
                    if !used_dictionary
                        && query.scan() == Scan::Lookup
                        && phase == Phase::Similar
                        && matches!(role, Role::Company | Role::Person)
                        && locator.is_some()
                        && version.is_some()
                        && !cols.has_generated
                        && !control.stopped()
                    {
                        let mut fuzzy = 0;
                        let mut names = BTreeSet::new();
                        let mut may_hide_spellings = false;
                        for (row, _) in entries.iter().filter(|(row, _)| row.distance > 0) {
                            fuzzy += 1;
                            may_hide_spellings |= row.value.trim().is_empty()
                                || row.value.chars().count() >= 256
                                || !names.insert((row.alias_match, row.value.as_str()));
                        }
                        if fuzzy >= MAX_HITS && may_hide_spellings {
                            let spellings = column_sql_with_company_aliases(
                                relation,
                                field,
                                role,
                                phase,
                                locator,
                                true,
                                Scan::LookupSpellings,
                                alias_param,
                            );
                            match read(&spellings) {
                                Ok(candidates) => {
                                    for candidate in candidates {
                                        if !entries.contains(&candidate) {
                                            entries.push(candidate);
                                        }
                                    }
                                }
                                // An optional rescue failure must not discard
                                // verified regular matches or cement a partial
                                // memo for a later retry.
                                Err(_) if !control.stopped() => memo_safe = false,
                                Err(error) => return Err(error),
                            }
                        }
                    }
                    if memo_safe
                        && let Some(key) = key
                        && let Some(memo) = &mut memo
                    {
                        let to_save = entries
                            .iter()
                            .map(|(raw, _)| raw.clone())
                            .collect::<Vec<_>>();
                        memo.pending.insert(key, to_save.into());
                    }
                    let hits = entries
                        .into_iter()
                        .map(|(raw, mask)| hit(raw, mask))
                        .collect();
                    Ok(hits)
                })();
                match found {
                    Ok(found) => {
                        matched |= !found.is_empty();
                        snapshot.hits.extend(found);
                        keep_best(&mut snapshot.hits);
                    }
                    Err(error) if !control.stopped() => {
                        failed = true;
                        control
                            .coverage
                            .native_table(stage, path, &label, State::Failed);
                        snapshot.native_failed.insert(key.clone());
                        snapshot.errors.insert(format!(
                            "{} · {label} · {column}: {error}",
                            file_label(path)
                        ));
                    }
                    Err(_) => {}
                }
            }
            if let Some(version) = version {
                for field in nested {
                    if control.stopped() {
                        break;
                    }
                    match field.search(
                        conn, &source, path, &label, version, query, &cols.detail_columns, control,
                    ) {
                        Ok(found) => {
                            matched |= !found.is_empty();
                            snapshot.hits.extend(found);
                            keep_best(&mut snapshot.hits);
                        }
                        Err(error) if !control.stopped() => {
                            failed = true;
                            control.coverage.native_table(stage, path, &label, State::Failed);
                            snapshot.native_failed.insert(key.clone());
                            snapshot.errors.insert(format!(
                                "{} · {label} · {}: {error}",
                                file_label(path), field.label()
                            ));
                        }
                        Err(_) => {}
                    }
                }
            }
            if control.stopped() {
                break;
            }
            if !failed {
                control.coverage.native_table(
                    stage,
                    path,
                    &label,
                    if missing_is_partial(snapshot, &key) {
                        State::Limited
                    } else {
                        State::Checked
                    },
                );
            }
            if let Some(version) = version
                && let Err(error) = attach_native_context(
                    conn,
                    &source,
                    &mut snapshot.hits,
                    path,
                    &label,
                    &cols,
                    version,
                )
                && !control.stopped()
            {
                snapshot
                    .errors
                    .insert(format!("{} · {label} · context: {error}", file_label(path)));
            }
            // Read-only provisional evidence may be published after a table,
            // but cache-backed candidates remain staged until the file postimage.
            if index + 1 < table_count
                && matched
                && !failed
                && preview.ready(control)
                && !memo.as_ref().is_some_and(|memo| memo.reused)
                && version.is_some_and(|version| version.check(path).is_ok())
            {
                preview.emit(snapshot);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
fn run_search(
    paths: Vec<PathBuf>,
    query: &str,
    control: &Control,
    on_progress: impl FnMut(&Snapshot),
) -> Result<Snapshot> {
    run_scoped(
        paths,
        query,
        control,
        &FieldScope::default(),
        &mapping::Mappings::default(),
        None,
        on_progress,
    )
}

fn run_scoped(
    paths: impl Into<NativeInputs>,
    query: &str,
    control: &Control,
    fields: &FieldScope,
    mappings: &mapping::Mappings,
    loaded: Option<&dyn loaded::SearchInput>,
    mut progress: impl FnMut(&Snapshot),
) -> Result<Snapshot> {
    // An expired catalogue binding is never eligible for a provisional hit.
    let mut on_progress = |snapshot: &Snapshot| {
        if fields.ranges_current() { progress(snapshot); }
        else { progress(&Snapshot::default()); }
    };
    let raw_query = query;
    let query =
        Query::for_scope(query, fields)?.with_company_aliases(control.company_aliases.as_ref());
    fields.validate_ranges()?;
    let mut inputs = paths.into();
    inputs.paths.retain(|path| fields.accepts_source(&SourceKey::Native(path.clone())));
    for stage in query.coverage_stages() {
        inputs.plan_coverage(&control.coverage, stage);
    }
    let NativeSplit { duckdb: paths, pinned_duckdb, projected: projected_files } = inputs.split_controlled(control);
    let projected_matcher = (!projected_files.is_empty())
        .then(loaded::ProjectedSearch::new)
        .transpose();
    let paths: BTreeSet<_> = paths
        .into_iter()
        .map(|p| if pinned_duckdb.contains_key(&p) { p } else { p.canonicalize().unwrap_or(p) })
        .collect();
    // The loaded worker is eligible only when it searches bound files,
    // never when it reads a partial, virtual or edited table.
    // A standalone DuckDB's selected aliases are not part of the durable
    // decision format. Keep review/preview read-only for that scope.
    let decision_context = (pinned_duckdb.is_empty() && fields.ranges.is_none() && !fields.email_domain).then(|| loaded
        .map_or_else(|| Some(Vec::new()), loaded::SearchInput::decision_files)
        .and_then(|delimited| {
            decisions::SearchContext::capture_native(
                &paths,
                &projected_files,
                delimited,
                raw_query,
                fields,
                mappings,
                control.company_aliases.as_ref(),
            )
        })).flatten();
    let mut loaded = loaded;
    let mut previous_loaded_error = None;
    let mut may_memoise = true;
    'request: loop {
        let mut snapshot = Snapshot::default();
        snapshot.errors.extend(previous_loaded_error.clone());
        if control.stopped() {
            return Ok(snapshot);
        }
        for phase in [Phase::Exact, Phase::Similar] {
            if phase == Phase::Exact && (query.rules_only || query.primary.is_some()) {
                // A typed name/city query has no ID/email phase. Avoid
                // opening native connections to scan for no eligible fields.
                continue;
            }
            if phase == Phase::Similar && !query.similar {
                break;
            }
            let phase = if phase == Phase::Similar
                && query.technical_id
                && snapshot.hits.iter().any(|h| h.role == Role::Id)
            {
                Phase::SameName
            } else {
                phase
            };
            let stage = coverage::Stage::from(phase);
            // Complete the exact phase across both backends before running any
            // similarity queries. Loaded names can appear before a long native
            // fuzzy pass, but exact hits still retain global priority.
            if let Some(input) = loaded
                && let Err(error) = input.search(phase, &query, control, &mut snapshot)
            {
                input.stop();
                loaded = None;
                if !control.stopped() {
                    let message = format!("Loaded tables: {error:#}");
                    snapshot.errors.insert(message.clone());
                    previous_loaded_error = Some(message);
                }
            }
            let mut preview = SearchPreview {
                enabled: phase != Phase::Exact,
                last: None,
                send: &mut on_progress,
            };
            if loaded.is_some()
                && (!paths.is_empty() || !projected_files.is_empty())
                && preview.ready(control)
            {
                preview.emit(&snapshot);
            }
            for (index, path) in paths.iter().enumerate() {
                if control.stopped() {
                    return Ok(snapshot);
                }
                if pinned_duckdb.contains_key(path) && snapshot.native_files_failed.contains(path) {
                    continue;
                }
                control.coverage.native_begin(stage, path);
                match search_file(
                    path,
                    &query,
                    phase,
                    control,
                    &mut snapshot,
                    fields,
                    mappings,
                    may_memoise,
                    &mut preview,
                    pinned_duckdb.get(path),
                ) {
                    Ok(NativeScan::RestartWithoutMemo) => {
                        control.discard_pending_native();
                        control.coverage.restart();
                        may_memoise = false;
                        on_progress(&Snapshot::default());
                        continue 'request;
                    }
                    Err(error) if !control.stopped() => {
                        if pinned_duckdb.contains_key(path) {
                            snapshot.projected_failed(path, &format!("{error:#}"));
                        } else {
                            snapshot.errors.insert(format!("{}: {error:#}", file_label(path)));
                            snapshot.native_files_failed.insert(path.clone());
                        }
                        control.coverage.native_failure(stage, path);
                        control
                            .coverage
                            .invalidate(&SourceKey::Native(path.clone()));
                    }
                    Ok(NativeScan::Done) | Err(_) => {}
                }
                if (index + 1 < paths.len() || !projected_files.is_empty())
                    && preview.ready(control)
                {
                    preview.emit(&snapshot);
                }
            }
            for (index, (path, binding)) in projected_files.iter().enumerate() {
                if control.stopped() {
                    return Ok(snapshot);
                }
                if snapshot.native_files_failed.contains(path) {
                    continue;
                }
                control.coverage.native_begin(stage, path);
                let result = match (&projected_matcher, binding) {
                    (Ok(Some(matcher)), Ok(binding)) => {
                        control.coverage.watch_projected(binding);
                        matcher.single(
                            &binding.source,
                            fields,
                            mappings,
                            control,
                            &query,
                            phase,
                            |part| {
                                if preview.ready(control)
                                    && !part.hits.is_empty()
                                    && binding.unchanged()
                                {
                                    // Keep the worker's ranking untouched until the file
                                    // has completed and its postimage was checked.
                                    let mut intermediate = snapshot.clone();
                                    intermediate.merge_projected(part.clone());
                                    preview.emit(&intermediate);
                                }
                            },
                        )
                    }
                    _ => Err(anyhow::anyhow!(
                        "Could not initialise the complete file search."
                    )),
                };
                match result {
                    Ok(part) => snapshot.merge_projected(part),
                    Err(_) if !control.stopped() => {
                        snapshot.projected_failed(path, &projected_failure_notice(binding));
                        control.coverage.native_failure(stage, path);
                        control
                            .coverage
                            .invalidate(&SourceKey::Native(path.clone()));
                    }
                    Err(_) => {}
                }
                if index + 1 < projected_files.len() && preview.ready(control) {
                    preview.emit(&snapshot);
                }
            }
            on_progress(&snapshot);
        }
        snapshot.finished = !control.stopped();
        if snapshot.finished {
            if snapshot.errors.is_empty()
                && snapshot.native_failed.is_empty()
                && snapshot.native_files_failed.is_empty()
                && snapshot.missing_details.is_empty()
            {
                snapshot.decision_context = decision_context
                    .filter(|context| context.fresh() && context.covered(&snapshot));
            }
            snapshot.native_bindings = projected_files
                .values()
                .filter_map(|binding| binding.as_ref().ok().cloned())
                .chain(pinned_duckdb.values().cloned())
                .chain(fields.range_bindings().cloned())
                .collect();
            for binding in &snapshot.native_bindings.clone() {
                if !binding.unchanged() {
                    control
                        .coverage
                        .invalidate(&SourceKey::Native(binding.canonical().to_owned()));
                    snapshot.projected_failed(
                        binding.canonical(),
                        "Native source changed while searching.",
                    );
                }
            }
        }
        return Ok(snapshot);
    }
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn label<'a>(de: bool, german: &'a str, english: &'a str) -> &'a str {
    if de { german } else { english }
}

fn target_title(target: Option<details::Facet>) -> String {
    use details::Facet::*;
    dbmaster::i18n::t(match target {
        None => "lead_target.all",
        Some(Person) => "lead_target.person",
        Some(Company) => "lead_target.company",
        Some(City) => "lead_target.location",
    })
}

fn display_value(value: &str) -> String {
    value.replace(['\n', '\r', '\t'], " ")
}

fn group_caption(key: &groups::SharedKey, de: bool) -> String {
    match key {
        groups::SharedKey::Email(value) => format!(
            "{}: {}",
            label(de, "Gemeinsame E-Mail", "Shared email"),
            display_value(value)
        ),
        groups::SharedKey::ScopedId { space, value } => format!(
            "{}: {} / {}",
            label(de, "Gemeinsame ID", "Shared ID"),
            display_value(space),
            display_value(value)
        ),
    }
}

fn evidence_label(hit: &Hit, de: bool) -> String {
    if hit.alias_match {
        return format!(
            "{} · {}",
            dbmaster::i18n::t("lead_alias.hit"),
            display_value(&hit.value)
        );
    }
    let reason = match (hit.role, hit.distance) {
        (Role::City, _) => label(
            de,
            "Gleicher Ort, normalisiert",
            "Same city after normalization",
        ),
        (Role::Email, _) if email_list::looks_like_list(&hit.value) => {
            label(de, "Exakte E-Mail in Liste", "Exact email in address list")
        }
        (Role::Email, _) => label(de, "Exakte E-Mail", "Exact email"),
        (Role::EmailDomain, _) => label(de, "Gleiche E-Mail-Domain", "Same email domain"),
        (Role::Id, _) => label(de, "Exakte ID", "Exact ID"),
        (Role::Company, 0) => label(
            de,
            "Gleicher Firmenname, normalisiert",
            "Same company name after normalization",
        ),
        (Role::Person, 0) => label(
            de,
            "Gleicher Name, normalisiert",
            "Same person name after normalization",
        ),
        (Role::Company, _) => label(de, "Ähnlicher Firmenname", "Similar company name"),
        (Role::Person, _) => label(de, "Ähnlicher Personenname", "Similar person name"),
    };
    let edits = if hit.distance > 0 {
        format!(
            " · {} {}",
            hit.distance,
            label(de, "Zeichenwechsel", "character edits")
        )
    } else {
        String::new()
    };
    format!("{reason}{edits} · {}", display_value(&hit.value))
}

fn show_spelling_group(
    ui: &mut egui::Ui,
    submitted: &str,
    hit: &Hit,
    count: usize,
    de: bool,
    rows: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    egui::CollapsingHeader::new(format!(
        "{} ({count} {})",
        evidence_label(hit, de),
        dbmaster::i18n::t("status_bar.rows")
    ))
    .id_salt((
        "lead_spelling_rows",
        submitted,
        hit.role as u8,
        hit.rank_band(),
        hit.distance,
        hit.value.as_str(),
    ))
    .show(ui, rows)
    .header_response
    .on_hover_text(dbmaster::i18n::t("lead_target.spelling_rows_hint"))
}

#[derive(Clone, Copy)]
enum ReviewChoice {
    Default(review::Privacy),
    Visible(review::Privacy, batch_panel::FilteredScope),
}

#[derive(Default)]
struct ReviewControls {
    open: bool,
    focus: bool,
    include_values: bool,
    failure: Option<String>,
}

impl ReviewControls {
    fn reset_consent(&mut self) {
        self.include_values = false;
        self.failure = None;
    }

    fn set_open(&mut self, open: bool) {
        self.open = open;
        self.focus = open;
        self.reset_consent();
    }

    fn toggle(&mut self, ui: &mut egui::Ui) {
        use dbmaster::i18n::t;
        if ui
            .selectable_label(self.open, t("lead_review.title"))
            .on_hover_text(t("lead_review.title_hint"))
            .clicked()
        {
            self.set_open(!self.open);
        }
    }

    fn render(
        &mut self,
        ui: &egui::Ui,
        ready: bool,
        filtered_scope: Option<batch_panel::FilteredScope>,
        source_note: Option<&str>,
    ) -> Option<ReviewChoice> {
        use dbmaster::i18n::t;
        if !self.open {
            return None;
        }
        let mut open = true;
        let mut chosen = None;
        egui::Window::new(t("lead_review.title"))
            .id(egui::Id::new("lead_review_export_window"))
            .default_width(420.0)
            .collapsible(false)
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                ui.label(t("lead_review.preview_hint"));
                if let Some(note) = source_note {
                    ui.small(note);
                }
                if !ready {
                    self.include_values = false;
                    ui.small(t("lead_review.need_current"));
                }
                dbmaster::ui::control_row::control_line(ui, |ui| {
                    ui.add_enabled(
                        ready,
                        egui::Checkbox::new(&mut self.include_values, t("lead_review.full")),
                    )
                    .on_hover_text(t("lead_review.full_hint"))
                    .on_disabled_hover_text(t("lead_review.need_current"));
                });
                dbmaster::ui::control_row::control_line(ui, |ui| {
                    let preview = ui
                        .add_enabled(ready, egui::Button::new(t("lead_review.preview")))
                        .on_hover_text(t("lead_review.preview_hint"))
                        .on_disabled_hover_text(t("lead_review.need_current"));
                    if ready && std::mem::take(&mut self.focus) {
                        preview.request_focus();
                    }
                    if preview.clicked() {
                        chosen = Some(ReviewChoice::Default(self.privacy()));
                        self.reset_consent();
                    }
                    if filtered_scope.is_some() {
                        ui.small(t("lead_batch.status_export_all"));
                    }
                });
                if let Some(scope) = filtered_scope {
                    ui.small(scope.note());
                    if ui
                        .add_enabled(
                            ready && scope.shown > 0,
                            egui::Button::new(t("lead_review.preview_filtered")),
                        )
                        .on_hover_text(t("lead_review.preview_filtered_hint"))
                        .on_disabled_hover_text(t(if !ready {
                            "lead_review.need_current"
                        } else {
                            "search.no_matches"
                        }))
                        .clicked()
                    {
                        chosen = Some(ReviewChoice::Visible(self.privacy(), scope));
                        self.reset_consent();
                    }
                }
                if let Some(failure) = &self.failure {
                    ui.colored_label(ui.visuals().error_fg_color, failure);
                }
            });
        if !open {
            self.set_open(false);
            return None;
        }
        chosen
    }

    fn privacy(&self) -> review::Privacy {
        if self.include_values {
            review::Privacy::Full
        } else {
            review::Privacy::Redacted
        }
    }
}

fn lead_sources(app: &OctaApp) -> (Sources, Sources, NativeAliases) {
    let edited_native: BTreeSet<_> = app
        .tabs
        .iter()
        .filter(|tab| tab.is_modified() || tab.holds_rows())
        .filter_map(|tab| {
            let (opened_as, pinned, _) = tab.lead_file_binding.as_ref()?;
            NativeKind::from_tab(tab, opened_as).map(|_| pinned.clone())
        })
        .collect();
    let prefer_opened: BTreeSet<_> = app
        .tabs
        .iter()
        .filter(|tab| app.multi_search.lead.opened_preference.contains(&tab.id.0))
        .filter_map(|tab| {
            tab.lead_file_binding
                .as_ref()
                .map(|(_, pinned, _)| pinned.clone())
        })
        .collect();
    let mut sources = BTreeMap::new();
    // Keep pre-upgrade saved bound tabs resolvable even though the
    // normal default for these formats is now the physical file.
    let mut alternatives = BTreeMap::new();
    let mut native_aliases = NativeAliases::new();
    for tab in app
        .tabs
        .iter()
        .filter(|tab| tab.protected_origin.is_none() && tab.table.col_count() > 0)
    {
        let source = tab.table.source_path.as_deref().map(PathBuf::from);
        let projected_kind = source
            .as_deref()
            .and_then(|path| NativeKind::from_tab(tab, path));
        let native = if let Some(kind) = projected_kind {
            source.as_ref().and_then(|path| {
                let (opened_as, pinned, _) = tab.lead_file_binding.as_ref()?;
                let eligible = path == opened_as
                    && !tab.is_modified()
                    && !tab.holds_rows()
                    && !edited_native.contains(pinned)
                    && tab.cloud_origin.is_none()
                    && tab.compressed_origin.is_none()
                    && path.canonicalize().ok().as_ref() == Some(pinned);
                eligible.then(|| {
                    native_aliases
                        .entry(pinned.clone())
                        .or_insert_with(|| (kind, BTreeSet::new()))
                        .1
                        .insert(path.clone());
                    pinned.clone()
                })
            })
        } else {
            source.filter(|p| {
                p.extension().is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("duckdb") || ext.eq_ignore_ascii_case("ddb")
                })
            })
        };
        let loaded_key = SourceKey::Loaded(tab.id.0);
        let loaded_info = (
            tab.title_display(),
            tab.table
                .source_path
                .as_deref()
                .map(PathBuf::from)
                .unwrap_or_default(),
        );
        if let Some(path) = native {
            let key = SourceKey::Native(path.clone());
            let info = (file_label(&path), path.clone());
            if (projected_kind.is_some() && prefer_opened.contains(&path))
                || app.multi_search.lead.opened_preference.contains(&tab.id.0)
            {
                sources.insert(loaded_key, loaded_info);
                alternatives.insert(key, info);
            } else {
                sources.insert(key, info);
                if projected_kind.is_some() {
                    alternatives.insert(loaded_key, loaded_info);
                }
            }
        } else {
            sources.insert(loaded_key, loaded_info);
        }
    }
    let open_paths: BTreeSet<_> = app.tabs.iter().filter_map(open_lead_file).collect();
    for (path, (kind, aliases)) in &app.multi_search.lead.direct_files {
        // An open tab is the current view of this file, including its
        // unsaved edits; don't silently search both versions of its rows.
        if !open_paths.contains(path.as_path()) {
            let key = SourceKey::Native(path.clone());
            sources.insert(key, (file_label(path), path.clone()));
            native_aliases.insert(path.clone(), (*kind, aliases.clone()));
        }
    }
    if let Some(scope) = &app.multi_search.lead.import_scope {
        for tab in &app.tabs {
            let key = SourceKey::Loaded(tab.id.0);
            if scope.bindings.contains_key(&key)
                && tab.protected_origin.is_none()
                && tab.table.col_count() > 0
            {
                alternatives
                    .entry(key)
                    .or_insert_with(|| import_model::loaded_info(tab));
            }
        }
    }
    (sources, alternatives, native_aliases)
}

type Sources = BTreeMap<SourceKey, (String, PathBuf)>;

fn open_lead_file(tab: &TabState) -> Option<&Path> {
    let (asked, canonical, _) = tab.lead_file_binding.as_ref()?;
    (tab.protected_origin.is_none()
        && tab.table.col_count() > 0
        && tab.table.source_path.as_deref().map(Path::new) == Some(asked.as_path()))
    .then_some(canonical.as_path())
}

/// Source-list permission for read-only inspection, never for contact actions.
struct DirectPreview {
    canonical: PathBuf,
    kind: NativeKind,
    aliases: BTreeSet<PathBuf>,
}

fn direct_source_unavailable() -> &'static str {
    label(
        dbmaster::i18n::current_language() == "de",
        "Suchquelle geändert oder entfernt. Suche erneut.",
        "Search source changed or was removed. Search again.",
    )
}

impl DirectPreview {
    fn current(&self, files: &NativeAliases, tabs: &[TabState]) -> bool {
        files
            .get(&self.canonical)
            .is_some_and(|(kind, aliases)| *kind == self.kind && aliases == &self.aliases)
            && !tabs
                .iter()
                .filter_map(open_lead_file)
                .any(|p| p == self.canonical)
            && self
                .canonical
                .canonicalize()
                .is_ok_and(|path| path == self.canonical)
            && self.aliases.iter().all(|alias| {
                alias
                    .canonicalize()
                    .is_ok_and(|path| path == self.canonical)
            })
    }
}

fn lead_contact_launcher(ui: &mut egui::Ui) -> bool {
    ui.small_button(dbmaster::i18n::t("lead_contact.action"))
        .on_hover_text(dbmaster::i18n::t("lead_contact.action_hint"))
        .clicked()
}

struct BatchReturn {
    query: String,
    scope: FieldScope,
    filter: ResultFilter,
    result_kind: result_kinds::Filter,
    order: presets::Order,
    coverage: Option<Arc<coverage::Ledger>>,
    coverage_targets: Vec<loaded::Target>,
}

#[derive(Default)]
pub(super) struct LeadLookup {
    pub(super) enabled: bool,
    control: Option<Arc<Control>>,
    rx: Option<Receiver<Event>>,
    producer: Option<loaded::Producer>,
    proof: Option<loaded::Proof>,
    jump: Option<origin::LoadedJump>,
    duckdb_origin: Option<origin::DuckInspector>,
    sqlite_origin: Option<sqlite_origin::Inspector>,
    parquet_origin: Option<parquet_origin::Inspector>,
    jsonl_origin: Option<jsonl_origin::Inspector>,
    #[cfg(unix)]
    delimited_origin: Option<delimited_origin::Inspector>,
    #[cfg(unix)]
    xlsx_origin: Option<xlsx_origin::Inspector>,
    origin_error: Option<String>,
    excluded: BTreeSet<SourceKey>,
    direct_files: NativeAliases,
    direct_preview: Option<DirectPreview>,
    field_editor: mapping::Editor,
    field_editor_open: bool,
    alias_editor: aliases::Editor,
    submitted_alias: Option<aliases::Decision>,
    aliases_stale: bool,
    presets: presets::Editor,
    preset_scope: Option<(String, presets::Scope)>,
    import_scope: Option<import_model::Scope>,
    opened_preference: BTreeSet<u64>,
    order: presets::Order,
    submitted_mappings: mapping::Mappings,
    scope: FieldScope,
    submitted_scope: FieldScope,
    submitted_sources: BTreeSet<SourceKey>,
    filter: ResultFilter,
    group: Option<groups::SharedKey>,
    result_kind: result_kinds::Filter,
    result_source: result_sources::Filter,
    snapshot: Snapshot,
    coverage: Option<Arc<coverage::Ledger>>,
    coverage_targets: Vec<loaded::Target>,
    coverage_checked: Option<std::time::Instant>,
    contact: contact::Panel,
    #[cfg(test)]
    contact_dispatched: Vec<String>,
    file_targets: Vec<loaded::Target>,
    validate_files: bool,
    native_memo: Arc<Mutex<cache::Cache>>,
    batch: batch_panel::Panel,
    batch_mode: bool,
    batch_return: Option<BatchReturn>,
    review: ReviewControls,
    compare: compare::Compare,
    failure: Option<String>,
    submitted: String,
}

impl LeadLookup {
    fn adopt_catalogue_scope(&mut self, choice: mapping::ScopeChoice, sources: &Sources) {
        if sources.contains_key(&choice.source) {
            if choice.append {
                if self.scope.ranges.is_none() {
                    // Start a list rather than intersecting with the previous
                    // single selection. Other details and rules stay in force.
                    self.scope.ranges = Some(Vec::new());
                    self.scope.schema.clear();
                    self.scope.table.clear();
                    self.scope.column.clear();
                }
                let ranges = self.scope.ranges.as_mut().expect("active range list");
                let pick = RangePick { source: choice.source, schema: choice.schema,
                    table: choice.table, column: choice.column, binding: choice.binding.map(Arc::new) };
                if let Some(old) = ranges.iter_mut().find(|old|
                    old.source == pick.source && old.schema == pick.schema
                        && old.table == pick.table && old.column == pick.column)
                {
                    *old = pick;
                    self.failure = None;
                } else if ranges.len() < MAX_RANGE_PICKS {
                    ranges.push(pick);
                    self.failure = None;
                } else {
                    self.failure = Some(format!("Maximum {MAX_RANGE_PICKS} search ranges."));
                }
                return;
            }
            self.scope.ranges = None;
            // Search defaults change, never the active request or a saved preset.
            self.excluded = sources
                .keys()
                .filter(|key| *key != &choice.source)
                .cloned()
                .collect();
            self.scope.schema = choice.schema;
            self.scope.table = choice.table;
            self.scope.column = choice.column;
        }
    }

    fn add_direct_files(&mut self, paths: Vec<PathBuf>) {
        for path in paths {
            let Some(kind) = NativeKind::selectable(&path) else {
                continue;
            };
            let Ok(asked) = std::path::absolute(&path) else {
                continue;
            };
            // Keep selection pinned to the physical path while also checking
            // that an alias still leads there when the search runs.
            let canonical = asked.canonicalize().unwrap_or_else(|_| asked.clone());
            self.excluded.remove(&SourceKey::Native(canonical.clone()));
            self.direct_files
                .entry(canonical)
                .and_modify(|(previous, _)| {
                    if *previous != kind {
                        *previous = NativeKind::ConflictingFormat;
                    }
                })
                .or_insert_with(|| (kind, BTreeSet::new()))
                .1
                .insert(asked);
        }
    }

    fn enter_batch_followup(&mut self, slot: usize, query: &mut String) -> bool {
        let Some(result) = &self.batch.result else {
            return false;
        };
        let target = match result.request.mode {
            batch::Mode::Company => details::Facet::Company,
            batch::Mode::Person => details::Facet::Person,
            batch::Mode::Exact | batch::Mode::Mixed => return false,
        };
        let Some(term) = result.request.entries.get(slot) else {
            return false;
        };
        let next_scope = FieldScope {
            target: Some(target),
            email_domain: false,
            ..self.scope.clone()
        };
        if Query::for_scope(term, &next_scope).is_err() {
            return false;
        }
        self.batch_return = Some(BatchReturn {
            query: std::mem::replace(query, term.clone()),
            scope: std::mem::replace(&mut self.scope, next_scope),
            filter: std::mem::replace(&mut self.filter, ResultFilter::All),
            result_kind: std::mem::take(&mut self.result_kind),
            order: std::mem::replace(&mut self.order, presets::Order::Rank),
            coverage: self.coverage.take(),
            coverage_targets: std::mem::take(&mut self.coverage_targets),
        });
        self.batch_mode = false;
        true
    }

    fn enter_batch_form(&mut self, query: &mut String, from_single_panel: bool) {
        if self.batch_mode {
            self.batch.focus = true;
            return;
        }
        let returning_to_batch = self.batch_return.is_some();
        self.cancel();
        self.restore_batch_followup(query);
        if from_single_panel && !returning_to_batch {
            self.prefill_batch_from_single(query);
        }
        self.batch_mode = true;
        self.batch.focus = true;
    }

    fn prefill_batch_from_single(&mut self, query: &str) {
        // Never reinterpret a user-authored draft, or silently strip
        // predicates that a batch cannot evaluate.
        if !self.batch.draft.is_empty()
            || self.batch.result.is_some()
            || self.scope.criteria.has_input()
            || self.scope.email_domain
            || query.contains(['\r', '\n'])
        {
            return;
        }
        let Ok(current) = Query::for_scope(query, &self.scope) else {
            return;
        };
        let mode = match current.primary {
            Some(details::Facet::Company) => batch::Mode::Company,
            Some(details::Facet::Person) => batch::Mode::Person,
            None if current.email_only || !current.similar => batch::Mode::Exact,
            _ => return, // An untyped name might be a person, a company or an ID.
        };
        if batch::Request::in_mode(query, mode).is_ok() {
            self.batch.draft = query.to_owned();
            self.batch.mode = mode;
        }
    }

    fn restore_batch_followup(&mut self, query: &mut String) {
        if let Some(saved) = self.batch_return.take() {
            *query = saved.query;
            self.scope = saved.scope;
            self.filter = saved.filter;
            self.result_kind = saved.result_kind;
            self.order = saved.order;
            self.coverage = saved.coverage;
            self.coverage_targets = saved.coverage_targets;
        }
    }

    pub(super) fn cancel(&mut self) {
        self.coverage = None;
        self.coverage_targets.clear();
        self.coverage_checked = None;
        self.stop_worker();
    }

    fn cancel_search(&mut self) {
        if let Some(ledger) = &self.coverage {
            ledger.abort();
        }
        self.stop_worker();
    }

    fn stop_worker(&mut self) {
        self.contact.clear();
        if let Some(control) = self.control.take() {
            control.stop();
        }
        self.rx = None;
        self.producer = None;
        self.proof = None;
        self.file_targets.clear();
        self.validate_files = false;
        self.jump = None;
        self.sqlite_origin = None;
        self.parquet_origin = None;
        self.jsonl_origin = None;
        #[cfg(unix)]
        {
            self.delimited_origin = None;
            self.xlsx_origin = None;
        }
        self.review.reset_consent();
        self.compare = compare::Compare::default();
        self.batch.feeding = None;
        self.batch.preview = None;
        self.batch.targets.clear();
        if std::mem::take(&mut self.batch.needs_validation) {
            self.batch.result = None;
        }
    }

    fn effective_mappings(&self) -> &mapping::Mappings {
        self.import_scope
            .as_ref()
            .map_or(&self.field_editor.mappings, |scope| &scope.mappings)
    }

    fn apply_preset(&mut self, query: &mut String, template: presets::Template) {
        let search = template.search;
        *query = search.query;
        self.scope = search.fields;
        self.filter = search.filter;
        self.order = search.order;
        self.group = None;
        self.result_kind = result_kinds::Filter::default();
        self.result_source = result_sources::Filter::default();
        self.import_scope = None;
        self.preset_scope = Some((template.name, search.scope));
    }

    fn snapshot_preset(
        &self,
        query: &str,
        sources: &BTreeMap<SourceKey, (String, PathBuf)>,
        catalogue: &presets::Catalogue,
    ) -> Result<presets::Search> {
        if self.scope.email_domain {
            bail!("Turn off email-domain search before saving a search template.");
        }
        if self.scope.ranges.is_some() {
            bail!("Turn off the session range list before saving a search template.");
        }
        if self.import_scope.is_some() {
            bail!("Detach the imported scope before saving a search template.");
        }
        let scope = if let Some((_, scope)) = &self.preset_scope {
            if !catalogue.resolve(scope).ready() {
                bail!("Restore all template sources or detach the scope before saving.");
            }
            scope.clone()
        } else {
            let selected = sources
                .keys()
                .filter(|key| !self.excluded.contains(*key))
                .cloned()
                .collect();
            catalogue.capture(&selected)?
        };
        Ok(presets::Search {
            query: query.to_owned(),
            fields: self.scope.clone(),
            filter: self.filter,
            order: self.order,
            scope,
        })
    }

    #[cfg(test)]
    fn start(&mut self, paths: Vec<PathBuf>, query: String, ctx: egui::Context) -> Result<()> {
        self.start_request(paths, Vec::new(), FieldScope::default(), query, ctx)
    }

    fn start_request(
        &mut self,
        paths: impl Into<NativeInputs>,
        targets: Vec<loaded::Target>,
        fields: FieldScope,
        query: String,
        ctx: egui::Context,
    ) -> Result<()> {
        fields.validate_ranges()?;
        let paths = paths.into();
        self.cancel();
        self.snapshot = Snapshot::default();
        self.group = None;
        self.result_kind = result_kinds::Filter::default();
        self.result_source = result_sources::Filter::default();
        self.failure = None;
        self.origin_error = None;
        self.submitted.clear();
        self.submitted_scope = FieldScope::default();
        let request = Query::for_scope(&query, &fields)?;
        self.alias_editor.init();
        let decision = request.alias_decision(self.alias_editor.book());
        let company_aliases = match &decision {
            aliases::Decision::Unique(expansion) => Some(expansion.clone()),
            _ => None,
        };
        self.submitted_alias = Some(decision);
        self.aliases_stale = false;
        // A Boolean rule has no per-card exact/similar class.
        self.filter = self.filter.for_rules(request.rules_only);
        if paths.paths.is_empty() && targets.is_empty() {
            bail!("No selected table matches this scope.");
        }
        let control = Arc::new(Control {
            company_aliases,
            ..Control::reusing(self.native_memo.clone())
        });
        for stage in request.coverage_stages() {
            paths.plan_coverage(&control.coverage, stage);
            for target in &targets {
                target.plan_coverage(&control.coverage, stage);
            }
        }
        self.coverage = Some(control.coverage.clone());
        self.coverage_targets = targets.clone();
        let worker_control = control.clone();
        let (tx, rx) = mpsc::channel();
        let feeder = if targets.is_empty() {
            None
        } else {
            self.file_targets = targets.clone();
            let (files, loaded): (Vec<_>, Vec<_>) =
                targets.into_iter().partition(loaded::Target::has_file);
            let (send, receive) = mpsc::sync_channel(2);
            let only_file_targets = loaded.is_empty();
            self.producer = Some(loaded::Producer::new(send, loaded));
            Some((receive, files, only_file_targets))
        };
        self.submitted = query.clone();
        self.submitted_scope = fields.clone();
        let mappings = self.effective_mappings().clone();
        self.submitted_mappings = mappings.clone();
        std::thread::Builder::new()
            .name("lead-lookup".into())
            .spawn(move || {
                let out = (|| {
                    let loaded = feeder
                        .map(|(r, files, only_file_targets)| {
                            loaded::Consumer::new(
                                r,
                                tx.clone(),
                                ctx.clone(),
                                files,
                                only_file_targets,
                            )
                        })
                        .transpose()?;
                    run_scoped(
                        paths,
                        &query,
                        &worker_control,
                        &fields,
                        &mappings,
                        loaded
                            .as_ref()
                            .map(|input| input as &dyn loaded::SearchInput),
                        |snapshot| {
                            let _ = tx.send(Event::Results(Ok(snapshot.clone())));
                            ctx.request_repaint();
                        },
                    )
                })();
                let _ = tx.send(Event::Results(out));
                ctx.request_repaint();
            })
            .context("starting lead lookup worker")?;
        self.control = Some(control);
        self.rx = Some(rx);
        Ok(())
    }

    fn start_batch_request(
        &mut self,
        paths: impl Into<NativeInputs>,
        targets: Vec<loaded::Target>,
        fields: FieldScope,
        sources: BTreeSet<SourceKey>,
        tabs: &[crate::app::state::TabState],
        ctx: egui::Context,
    ) -> Result<()> {
        fields.validate_ranges()?;
        let mut paths = paths.into();
        paths.paths.retain(|path| fields.accepts_source(&SourceKey::Native(path.clone())));
        let count = paths.paths.len().saturating_add(targets.len());
        if count == 0 || count > batch::MAX_SOURCES {
            bail!(
                "Select between 1 and {} sources within the table scope.",
                batch::MAX_SOURCES
            );
        }
        let mut request = batch::Request::in_mode(&self.batch.draft, self.batch.mode)?
            .with_criteria(fields.criteria.clone())?;
        let company_book = if request.mode.searches_names(Role::Company) {
            self.alias_editor.init();
            let book = self.alias_editor.book().clone();
            request.alias_conflicts = request.entries.iter().enumerate().filter_map(|(slot, entry)| {
                (request.wants_names(entry)
                    && matches!(book.resolve(entry), aliases::Decision::Conflict)).then_some(slot)
            }).collect();
            Some(book)
        } else {
            None
        };
        let request = Arc::new(request);
        self.cancel();
        self.batch.submitted_alias_book = company_book.clone();
        self.batch.result = None;
        self.batch.clear_selection();
        self.failure = None;
        self.origin_error = None;
        self.batch.submitted_draft = self.batch.draft.clone();
        self.batch.submitted_fields = fields.clone();
        self.batch.submitted_sources = sources;
        let mappings = self.effective_mappings().clone();
        self.batch.submitted_mappings = mappings.clone();
        let mut lanes: Vec<_> = targets
            .iter()
            .map(|t| t.batch_lane(&request, tabs))
            .collect();
        let control = Arc::new(Control::default());
        paths.plan_coverage(&control.coverage, coverage::Stage::Batch);
        for target in &targets {
            target.plan_coverage(&control.coverage, coverage::Stage::Batch);
        }
        self.coverage = Some(control.coverage.clone());
        self.coverage_targets = targets.clone();
        let worker_control = control.clone();
        let (tx, rx) = mpsc::channel();
        let feeder = if targets.is_empty() {
            None
        } else {
            let (send, receive) = mpsc::sync_channel(2);
            self.batch.targets = targets.clone();
            let (files, loaded): (Vec<_>, Vec<_>) =
                targets.into_iter().partition(loaded::Target::has_file);
            let only_file_targets = loaded.is_empty();
            if !only_file_targets {
                self.producer = Some(loaded::Producer::for_batch(send, loaded, &request));
                self.batch.feeding = Some(request.clone());
            }
            Some((receive, files, only_file_targets))
        };
        let preview: batch_panel::Preview = Arc::default();
        let worker_preview = preview.clone();
        std::thread::Builder::new()
            .name("lead-batch".into())
            .spawn(move || {
                let fuzzy = match request.build_fuzzy(company_book.as_ref()) {
                    Ok(plan) => plan,
                    Err(error) => {
                        let _ = tx.send(Event::Results(Err(error.context("Preparing name candidates"))));
                        ctx.request_repaint();
                        return;
                    }
                };
                if worker_control.stopped() {
                    return;
                }
                let search = batch::ColumnSearch { request: &request, fuzzy: fuzzy.as_ref() };
                for lane in &mut lanes {
                    search.mark_invalid(lane);
                }
                if let Some((feed, files, only_file_targets)) = feeder {
                    let loaded = loaded::Consumer::new(feed, tx.clone(), ctx.clone(), files, only_file_targets)
                        .and_then(|consumer| consumer.search_batch(&search, &worker_control, &mut lanes));
                    if let Err(error) = loaded {
                        if !worker_control.stopped() {
                            for lane in &lanes {
                                worker_control.coverage.invalidate(&lane.key);
                            }
                        }
                        for lane in &mut lanes {
                            lane.invalidate(format!("Loaded source could not be checked: {error:#}"));
                        }
                    }
                }
                if worker_control.stopped() {
                    return;
                }
                let publish = |lanes: &[batch::Lane], checking: Option<&batch::Lane>| {
                    if !fields.ranges_current() {
                        if let Ok(mut rows) = worker_preview.lock() { rows.clear(); }
                        ctx.request_repaint();
                        return;
                    }
                    if worker_control.stopped() || (lanes.is_empty() && checking.is_none()) {
                        return;
                    }
                    let preview = batch::preview(&request, lanes, checking);
                    if let Ok(mut rows) = worker_preview.lock()
                        && preview != *rows
                    {
                        *rows = preview;
                        ctx.request_repaint();
                    }
                };
                publish(&lanes, None);
                let NativeSplit { duckdb: paths, pinned_duckdb, projected: projected_files } = paths.split_controlled(&worker_control);
                let projected_matcher = (!projected_files.is_empty()).then(loaded::ProjectedSearch::new).transpose();
                for (path, binding) in &projected_files {
                    if worker_control.stopped() {
                        return;
                    }
                    worker_control.coverage.native_begin(coverage::Stage::Batch, path);
                    let result = match (&projected_matcher, binding) {
                        (Ok(Some(matcher)), Ok(binding)) => {
                            worker_control.coverage.watch_projected(binding);
                            matcher.batch(&binding.source, &fields, &mappings, &worker_control, &search)
                        }
                        _ => Err(anyhow::anyhow!("Could not initialise the complete file search.")),
                    };
                    let lane = result.unwrap_or_else(|_| {
                        if !worker_control.stopped() {
                            worker_control.coverage.native_failure(coverage::Stage::Batch, path);
                        }
                        let mut lane =
                            batch::Lane::new(SourceKey::Native(path.clone()), file_label(path));
                        lane.invalidate(projected_failure_notice(binding));
                        lane
                    });
                    lanes.push(lane);
                    publish(&lanes, None);
                }
                // Validate all selected native paths again after the last
                // scan, including those with no hit to carry a bookmark.
                let versions: BTreeMap<_, _> = paths.iter().filter_map(|path| {
                    let canonical = path.canonicalize().ok()?;
                    let stamp = origin::SourceVersion::read(&canonical).ok()?;
                    Some((path.clone(), (canonical, stamp)))
                }).collect();
                let binding_current = |key: &SourceKey| match key {
                    SourceKey::Native(path) => {
                        if let Some(binding) = pinned_duckdb.get(path) {
                            return binding.unchanged();
                        }
                        let mut bindings = versions.iter().filter(|(_, (canonical, _))| canonical == path);
                        matches!(bindings.next(), Some((asked, (canonical, stamp)))
                            if asked.canonicalize().ok().as_ref() == Some(canonical)
                                && stamp.check(canonical).is_ok())
                            && bindings.all(|(asked, (canonical, _))| {
                                asked.canonicalize().ok().as_ref() == Some(canonical)
                            })
                    }
                    SourceKey::Loaded(_) => true,
                };
                let invalidate_changed = |lane: &mut batch::Lane| {
                    if !binding_current(&lane.key) {
                        worker_control.coverage.invalidate(&lane.key);
                        lane.invalidate("Source changed during the batch or its version could not be verified.".into());
                    }
                };
                let native_start = lanes.len();
                batch::native_updates_guarded(paths, &pinned_duckdb, &search, &worker_control, &fields, &mappings, |update| {
                    match update {
                        batch::NativeUpdate::Table(lane) => {
                            if binding_current(&lane.key) {
                                publish(&lanes, Some(lane));
                            }
                        }
                        batch::NativeUpdate::Complete(mut lane) => {
                            invalidate_changed(&mut lane);
                            lanes.push(lane);
                            publish(&lanes, None);
                        }
                    }
                });
                if !worker_control.stopped() {
                    // An early native source can change while a later source
                    // is still running, even if it had no result row.
                    for lane in &mut lanes[native_start..] {
                        invalidate_changed(lane);
                    }
                    let bindings = projected_files.into_values().filter_map(Result::ok)
                        .chain(pinned_duckdb.into_values())
                        .chain(fields.range_bindings().cloned()).collect();
                    let _ = tx.send(Event::Batch(batch::ResultSet { request, lanes }, bindings));
                    ctx.request_repaint();
                }
            })
            .context("starting batch lead lookup worker")?;
        self.batch.preview = Some(preview);
        self.control = Some(control);
        self.rx = Some(rx);
        Ok(())
    }

    fn contact_scope_possible(&self, selected: &BTreeSet<SourceKey>) -> bool {
        self.coverage
            .as_ref()
            .is_some_and(|ledger| ledger.permits_contact(selected))
            && selected.iter().all(|source| match source {
                SourceKey::Native(_) => true,
                SourceKey::Loaded(id) => self
                    .coverage_targets
                    .iter()
                    .find(|target| target.id() == *id)
                    .is_some_and(loaded::Target::contact_bound),
            })
    }

    fn contact_scope_current(&self, selected: &BTreeSet<SourceKey>, tabs: &[TabState]) -> bool {
        if let Some(ledger) = &self.coverage {
            ledger.refresh_native();
        }
        self.contact_scope_possible(selected)
            && self
                .coverage_targets
                .iter()
                .all(|target| target.contact_current(tabs))
    }

    fn begin_contact(
        &mut self,
        offer: contact::Offer,
        selected: &BTreeSet<SourceKey>,
        tabs: &[TabState],
    ) {
        self.origin_error = None;
        if self.contact_scope_current(selected, tabs) {
            self.contact.begin(offer, tabs);
        } else {
            self.contact.clear();
            self.origin_error = Some(dbmaster::i18n::t("lead_contact.stale"));
        }
    }

    fn poll_contact(
        &mut self,
        ctx: &egui::Context,
        offer: Option<&contact::Offer>,
        selected: &BTreeSet<SourceKey>,
        tabs: &[TabState],
    ) -> Option<String> {
        let uri = self.contact.render(ctx, offer, tabs)?;
        if self.contact_scope_current(selected, tabs) {
            Some(uri)
        } else {
            self.origin_error = Some(dbmaster::i18n::t("lead_contact.stale"));
            None
        }
    }

    fn refresh_coverage(&mut self, tabs: &[TabState], ctx: &egui::Context) {
        if self.rx.is_some() {
            let fields = if self.batch_mode { &self.batch.submitted_fields } else { &self.submitted_scope };
            if fields.ranges.is_some() {
                let interval = Duration::from_millis(250);
                let elapsed = self.coverage_checked.map_or(interval, |time| time.elapsed());
                if elapsed >= interval {
                    // A worker might be blocked on a later source and unable
                    // to send a new preview when an earlier source changes.
                    if !fields.ranges_current() {
                        self.snapshot.hits.clear();
                        if let Some(preview) = &self.batch.preview
                            && let Ok(mut rows) = preview.lock()
                        {
                            rows.clear();
                        }
                    }
                    self.coverage_checked = Some(Instant::now());
                }
                ctx.request_repaint_after(if elapsed >= interval { interval } else { interval - elapsed });
            }
            return;
        }
        let Some(ledger) = &self.coverage else { return };
        let interval = std::time::Duration::from_secs(1);
        let elapsed = self
            .coverage_checked
            .map_or(interval, |time| time.elapsed());
        if elapsed >= interval {
            ledger.refresh_native();
            self.coverage_targets.retain(|target| {
                let id = target.id();
                if target.verifies_batch(id, tabs) {
                    true
                } else {
                    ledger.mark_stale(&SourceKey::Loaded(id));
                    if let Some(details) = self.snapshot.loaded.get_mut(&id) {
                        details.changed = true;
                        details.covered = false;
                    }
                    false
                }
            });
            self.coverage_checked = Some(std::time::Instant::now());
        }
        ctx.request_repaint_after(if elapsed >= interval {
            interval
        } else {
            interval - elapsed
        });
    }

    fn validate_complete_files(&mut self, tabs: &[TabState]) {
        if !std::mem::take(&mut self.validate_files) {
            return;
        }
        for target in &self.file_targets {
            let id = target.id();
            if !target.verifies_batch(id, tabs) {
                self.snapshot.decision_context = None;
                self.compare.invalidate();
                if let Some(ledger) = &self.coverage {
                    ledger.invalidate(&SourceKey::Loaded(id));
                }
                self.snapshot.hits.retain(|hit| hit.tab != Some(id));
                if let Some(coverage) = self.snapshot.loaded.get_mut(&id) {
                    coverage.changed = true;
                    coverage.partial = true;
                    coverage.covered = false;
                    coverage.rows = 0;
                    coverage.total = None;
                }
            }
        }
        self.file_targets.clear();
    }

    fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        loop {
            match rx.try_recv() {
                Ok(Event::Results(Ok(mut snapshot))) => {
                    if snapshot.finished {
                        self.validate_files = true;
                        snapshot.deliver_native(self.coverage.as_deref());
                        if let Some(ledger) = &self.coverage {
                            ledger.complete();
                        }
                        if let Some(control) = &self.control {
                            control.publish_native(&snapshot);
                        }
                        self.proof = self
                            .producer
                            .take()
                            .and_then(|producer| producer.proof(&mut snapshot.hits));
                    }
                    // Early results are useful but have not been compared
                    // against the rest of the loaded source for duplicates.
                    for hit in &mut snapshot.hits {
                        if matches!(hit.origin, Some(origin::Anchor::Loaded(_))) {
                            hit.origin = None;
                        }
                    }
                    self.snapshot = snapshot;
                }
                Ok(Event::Batch(mut result, bindings)) => {
                    for binding in bindings {
                        if !binding.unchanged() {
                            if let Some(ledger) = &self.coverage {
                                ledger
                                    .invalidate(&SourceKey::Native(binding.canonical().to_owned()));
                            }
                            for lane in &mut result.lanes {
                                if matches!(&lane.key, SourceKey::Native(path) if path == binding.canonical())
                                {
                                    lane.invalidate(
                                        "Native source changed before delivery.".into(),
                                    );
                                }
                            }
                        }
                    }
                    if let Some(ledger) = &self.coverage {
                        ledger.complete();
                    }
                    self.batch.result = Some(result);
                    self.batch.preview = None;
                    self.batch.feeding = None;
                    self.batch.needs_validation = true;
                }
                Ok(Event::Results(Err(err))) => {
                    if let Some(ledger) = &self.coverage {
                        ledger.fail();
                    }
                    self.failure = Some(format!("{err:#}"));
                    self.batch.preview = None;
                }
                Ok(Event::StopFeed) => self.producer = None,
                Ok(Event::Feed(phase, ascii_emails)) => {
                    if let Some(producer) = &mut self.producer {
                        producer.begin_with_email_filter(phase, ascii_emails);
                    }
                }
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    if let Some(ledger) = &self.coverage {
                        ledger.fail();
                    }
                    self.control = None;
                    self.rx = None;
                    self.producer = None;
                    self.batch.feeding = None;
                    self.batch.preview = None;
                    return;
                }
            }
        }
    }
}

impl Drop for LeadLookup {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl OctaApp {
    pub(crate) fn open_lead_compare(&mut self, ctx: &egui::Context) {
        self.cancel_multi_search();
        self.multi_search.visible = true;
        let lead = &mut self.multi_search.lead;
        if lead.batch_mode {
            lead.cancel();
            lead.batch_mode = false;
        }
        lead.enabled = true;
        lead.compare.open = true;
        ctx.request_repaint();
    }

    pub(crate) fn open_lead_review(&mut self, ctx: &egui::Context) {
        self.cancel_multi_search();
        self.multi_search.visible = true;
        let lead = &mut self.multi_search.lead;
        lead.enabled = true;
        lead.review.set_open(true);
        ctx.request_repaint();
    }

    fn open_lead_review_tab(
        &mut self,
        table: dbmaster::data::DataTable,
        privacy: review::Privacy,
        scope_note: Option<String>,
    ) {
        use dbmaster::i18n::t;
        // A detached result, never a save target pointing at a source.
        let mut tab = TabState::new(self.settings.default_search_mode);
        tab.table = table;
        tab.table.source_path = None;
        tab.table.format_name = Some("Excel".into()); // Default Save As preserves ID text.
        tab.custom_tab_label = Some(t(match privacy {
            review::Privacy::Redacted => "lead_review.tab_redacted",
            review::Privacy::Full => "lead_review.tab_full",
        }));
        tab.filter_dirty = true;
        tab.parse_error_banner = Some(scope_note.unwrap_or_else(|| t("lead_review.preview_hint")));
        // A preview should not silently add an unrecognised source to the
        // next batch or dilute its coverage. The user can opt it back in.
        self.multi_search
            .lead
            .excluded
            .insert(SourceKey::Loaded(tab.id.0));
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;
    }

    pub(crate) fn open_lead_search(&mut self, ctx: &egui::Context) {
        if self.lead_search_unavailable().is_some() {
            return;
        }
        self.multi_search.visible = true;
        let lead = &mut self.multi_search.lead;
        lead.enabled = true;
        self.multi_search.focus_query = !lead.batch_mode;
        if lead.batch_mode {
            lead.batch.focus = true;
        }
        ctx.request_repaint();
    }

    pub(crate) fn open_lead_batch(&mut self, ctx: &egui::Context) {
        self.cancel_multi_search();
        let from_single_panel = self.multi_search.visible && self.multi_search.lead.enabled;
        self.multi_search.visible = true;
        let lead = &mut self.multi_search.lead;
        lead.enter_batch_form(&mut self.multi_search.query, from_single_panel);
        lead.enabled = true;
        ctx.request_repaint();
    }

    pub(crate) fn lead_email_domain_unavailable(&self) -> Option<String> {
        (self.multi_search_running() || self.multi_search.lead.rx.is_some())
            .then(|| dbmaster::i18n::t("lead_review.need_current"))
    }

    pub(crate) fn open_lead_email_domain(&mut self, ctx: &egui::Context) {
        if self.lead_email_domain_unavailable().is_some() {
            return;
        }
        self.multi_search.visible = true;
        self.multi_search.focus_query = true;
        let lead = &mut self.multi_search.lead;
        lead.restore_batch_followup(&mut self.multi_search.query);
        lead.batch_mode = false;
        lead.enabled = true;
        lead.scope.target = None;
        lead.scope.email_domain = true;
        lead.filter = ResultFilter::All;
        ctx.request_repaint();
    }

    pub(crate) fn lead_result_sources_unavailable(&self) -> Option<String> {
        self.multi_search_running()
            .then(|| dbmaster::i18n::t("lead_review.need_current"))
    }

    pub(crate) fn open_lead_result_sources(&mut self, ctx: &egui::Context) {
        if self.lead_result_sources_unavailable().is_some() {
            return;
        }
        self.multi_search.visible = true;
        let lead = &mut self.multi_search.lead;
        lead.enabled = true;
        if lead.batch_mode {
            lead.batch.focus_result_source();
        } else {
            lead.result_source.focus();
        }
        ctx.request_repaint();
    }

    pub(crate) fn lead_catalogue_unavailable(&self) -> Option<String> {
        self.multi_search.lead.import_scope.is_some().then(||
            label(dbmaster::i18n::current_language() == "de",
                "Löse zuerst den festen Modellumfang.", "Detach the pinned model scope first.").into()
        )
    }

    pub(crate) fn open_lead_catalogue(&mut self, ctx: &egui::Context) {
        if self.lead_catalogue_unavailable().is_some() {
            return;
        }
        self.cancel_multi_search();
        self.multi_search.visible = true;
        self.multi_search.lead.enabled = true;
        self.multi_search.lead.field_editor_open = true;
        ctx.request_repaint();
    }

    pub(crate) fn load_lead_alias_config(&mut self) {
        self.multi_search.lead.alias_editor.init();
    }

    pub(super) fn render_lead_lookup(&mut self, ui: &mut egui::Ui) {
        let de = dbmaster::i18n::current_language() == "de";
        self.multi_search.lead.poll();
        let (mut sources, alternatives, native_aliases) = lead_sources(self);
        let lead = &mut self.multi_search.lead;
        lead.field_editor.init();
        lead.excluded.retain(|key| sources.contains_key(key));
        lead.batch
            .validate_with_coverage(&self.tabs, lead.coverage.as_deref());
        lead.validate_complete_files(&self.tabs);
        lead.refresh_coverage(&self.tabs, ui.ctx());
        if let Some(producer) = &mut lead.producer {
            let did_work = if let Some(request) = &lead.batch.feeding {
                producer.pump(&self.tabs, &request.projection())
            } else {
                Query::for_scope(&lead.submitted, &lead.submitted_scope)
                    .is_ok_and(|query| producer.pump(&self.tabs, &query))
            };
            if did_work {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(8));
            }
        }
        dbmaster::ui::control_row::control_row(ui, |ui| {
            if ui
                .selectable_label(lead.batch_mode, dbmaster::i18n::t("lead_batch.mode"))
                .on_hover_text(dbmaster::i18n::t("lead_batch.mode_hint"))
                .clicked()
            {
                if lead.batch_mode {
                    lead.cancel();
                    lead.batch_mode = false;
                    lead.batch.focus = false;
                } else {
                    lead.enter_batch_form(&mut self.multi_search.query, true);
                }
                self.multi_search.focus_query = !lead.batch_mode;
                lead.failure = None;
                lead.origin_error = None;
            }
            lead.review.toggle(ui);
        });
        if let Some(proof) = &mut lead.proof {
            if proof.step(&self.tabs, &mut lead.snapshot.hits) {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(8));
            } else {
                lead.proof = None;
            }
        }
        if ui
            .small_button(label(de, "Suchvorlagen", "Saved searches"))
            .clicked()
        {
            lead.presets.open = true;
        }
        let catalogue = (lead.presets.open || lead.preset_scope.is_some()).then(|| {
            let options = sources
                .iter()
                .chain(&alternatives)
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            presets::Catalogue::new(&self.tabs, &options)
        });
        let mut preset_submit = false;
        if let Some(catalogue) = &catalogue
            && let Some(action) = lead
                .presets
                .window(ui.ctx(), de, lead.rx.is_some(), catalogue)
        {
            match action {
                presets::Action::Apply(template, run) => {
                    lead.batch_mode = false;
                    lead.apply_preset(&mut self.multi_search.query, template);
                    preset_submit = run;
                }
                presets::Action::Save { name, replaces } => {
                    let result = lead
                        .snapshot_preset(&self.multi_search.query, &sources, catalogue)
                        .and_then(|search| lead.presets.save(name, search, replaces));
                    if let Err(error) = result {
                        lead.presets.report(error);
                    }
                }
            }
        }
        let mut pinned = lead
            .preset_scope
            .as_ref()
            .and_then(|(_, scope)| catalogue.as_ref().map(|catalogue| catalogue.resolve(scope)));
        if let Some(scope) = &lead.import_scope {
            let resolved = scope.resolve(&self.tabs, &sources, &alternatives);
            ui.small(label(
                de,
                "Fest gebundene Modellquellen",
                "Pinned model sources",
            ));
            resolved.render_issues(ui, de);
            for key in &resolved.selected {
                if let Some(source) = alternatives.get(key) {
                    sources.insert(key.clone(), source.clone());
                }
            }
            if ui
                .small_button(label(de, "Modellumfang lösen", "Detach model scope"))
                .clicked()
            {
                lead.opened_preference = resolved
                    .selected
                    .iter()
                    .filter_map(|key| match key {
                        SourceKey::Loaded(id) => Some(*id),
                        SourceKey::Native(_) => None,
                    })
                    .collect();
                lead.excluded = sources
                    .keys()
                    .chain(alternatives.keys())
                    .filter(|key| !resolved.selected.contains(*key))
                    .cloned()
                    .collect();
                lead.import_scope = None;
            } else {
                pinned = Some(resolved);
            }
        }
        if let Some((name, _)) = &lead.preset_scope {
            ui.small(format!(
                "{}: {name}",
                label(de, "Fester Vorlagenumfang", "Pinned template scope")
            ));
            if let Some(resolved) = &pinned {
                resolved.render_issues(ui, de);
                for key in &resolved.selected {
                    if let Some(source) = alternatives.get(key) {
                        sources.insert(key.clone(), source.clone());
                    }
                }
            }
            if ui
                .small_button(label(de, "Vorlagenumfang lösen", "Detach template scope"))
                .clicked()
            {
                let allowed = pinned.take().map(|r| r.selected).unwrap_or_default();
                // Detach keeps the old sheet/tab selection rather than
                // broadening that search to an entire workbook.
                lead.opened_preference = allowed
                    .iter()
                    .filter_map(|key| match key {
                        SourceKey::Loaded(id) => Some(*id),
                        SourceKey::Native(_) => None,
                    })
                    .collect();
                lead.excluded = sources
                    .keys()
                    .chain(alternatives.keys())
                    .filter(|key| !allowed.contains(*key))
                    .cloned()
                    .collect();
                lead.preset_scope = None;
            }
        }
        let mut remove_direct = None;
        let mut choose_direct = false;
        egui::CollapsingHeader::new(label(de, "Quellen und Suchbereich", "Sources and scope"))
            .default_open(sources.is_empty())
            .show(ui, |ui| {
            ui.add_enabled_ui(pinned.is_none(), |ui| {
                dbmaster::ui::control_row::control_row(ui, |ui| {
                    choose_direct = ui.button(dbmaster::i18n::t("lead_delimited.add_sources"))
                        .on_hover_text(dbmaster::i18n::t("lead_delimited.add_sources_hint"))
                        .clicked();
                    if ui.add_enabled(lead.scope.ranges.is_none(), egui::Button::new(label(de, "Alle Quellen", "All sources"))).clicked() {
                        lead.excluded.clear();
                        lead.opened_preference.clear();
                    }
                    if ui.add_enabled(lead.scope.ranges.is_none(), egui::Button::new(label(de, "Keine", "None"))).clicked() {
                        lead.excluded.extend(sources.keys().cloned());
                    }
                });
                egui::ScrollArea::vertical().id_salt("lead_sources").max_height(90.0).show(ui, |ui| {
                    for (key, (name, path)) in &sources {
                        let mut include = pinned.as_ref().map_or_else(|| {
                            lead.scope.ranges.as_ref().map_or_else(
                                || !lead.excluded.contains(key),
                                |ranges| ranges.iter().any(|pick| &pick.source == key),
                            )
                        }, |r| r.selected.contains(key));
                        let response = ui.add_enabled(lead.scope.ranges.is_none(), egui::Checkbox::new(&mut include, name))
                            .on_hover_text(path.display().to_string());
                        if response.changed() {
                            if include {
                                lead.excluded.remove(key);
                            } else {
                                lead.excluded.insert(key.clone());
                            }
                        }
                        if let SourceKey::Native(path) = key
                            && lead.direct_files.contains_key(path)
                        {
                            response.context_menu(|ui| {
                                if ui.button(dbmaster::i18n::t("file_menu.remove_from_list"))
                                    .on_hover_text(dbmaster::i18n::t("lead_delimited.remove_source_hint"))
                                    .clicked()
                                {
                                    remove_direct = Some(path.clone());
                                    ui.close();
                                }
                            });
                        }
                    }
                });
            });
            let mut disable = false;
            if let Some(ranges) = &mut lead.scope.ranges {
                ui.small(label(de, "Nur Bereiche aus dieser Liste. Die Textfilter gelten zusätzlich.",
                    "Only ranges from this list. Text filters apply in addition."));
                let mut remove = None;
                egui::ScrollArea::vertical().id_salt("lead_selected_ranges").max_height(100.0)
                    .show(ui, |ui| {
                        for (i, pick) in ranges.iter().enumerate() {
                            ui.push_id(i, |ui| {
                                dbmaster::ui::control_row::control_row(ui, |ui| {
                                    let file = sources.get(&pick.source).map(|(name, _)| name.clone())
                                        .unwrap_or_else(|| match &pick.source {
                                            SourceKey::Native(path) => file_label(path),
                                            SourceKey::Loaded(id) => format!("#{id}"),
                                        });
                                    let title = [file.as_str(), &pick.schema, &pick.table, &pick.column]
                                        .into_iter().filter(|part| !part.is_empty())
                                        .map(mapping::literal_caption)
                                        .collect::<Vec<_>>().join(" / ");
                                    ui.add(egui::Label::new(title.clone()).truncate()).on_hover_text(&title);
                                    if ui.small_button(dbmaster::i18n::t("file_menu.remove_from_list"))
                                        .on_hover_text(title).clicked()
                                    { remove = Some(i); }
                                });
                            });
                        }
                    });
                if let Some(i) = remove { ranges.remove(i); }
                disable = ui.small_button(dbmaster::i18n::t("lead_catalogue.disable_ranges"))
                    .on_hover_text(dbmaster::i18n::t("lead_catalogue.disable_ranges_hint")).clicked();
            }
            if disable { lead.scope.ranges = None; }
            dbmaster::ui::control_row::control_row(ui, |ui| {
                for (value, hint) in [
                    (&mut lead.scope.schema, label(de, "Schema (exakt)", "Schema (exact)")),
                    (&mut lead.scope.table, label(de, "Tabelle/Blatt (exakt)", "Table/sheet (exact)")),
                    (&mut lead.scope.column, label(de, "Fachspalte (exakt)", "Identity column (exact)")),
                ] {
                    ui.add(egui::TextEdit::singleline(value).hint_text(hint).desired_width(128.0));
                }
            });
            ui.small(label(de,
                "Leere Filter gelten für alle passenden Quellen. Schema gilt nur für Tabellen mit Schema.",
                "Blank filters include all matching sources. Schema matches only sources with a schema."));
        });
        if let Some(path) = remove_direct {
            lead.direct_files.remove(&path);
            let key = SourceKey::Native(path);
            sources.remove(&key);
            lead.excluded.remove(&key);
        }
        if choose_direct
            && let Some(paths) = rfd::FileDialog::new()
                .add_filter(
                    "CSV / TSV / CSV and TSV (gzip or zstd) / DuckDB / SQLite / Excel / Parquet / JSONL",
                    DIRECT_SOURCE_EXTENSIONS,
                )
                .pick_files()
        {
            lead.add_direct_files(paths);
            ui.ctx().request_repaint();
        }
        if ui
            .add_enabled(
                lead.import_scope.is_none(),
                egui::Button::new(label(de, "Fachfelder zuordnen", "Map identity fields")).small(),
            )
            .clicked()
        {
            lead.field_editor_open = true;
        }
        if lead.field_editor_open
            && let Some(choice) =
                egui::Window::new(label(de, "Fachfelder zuordnen", "Map identity fields"))
                    .id(egui::Id::new("lead_identity_field_editor"))
                    .default_width(540.0)
                    .open(&mut lead.field_editor_open)
                    .show(ui.ctx(), |ui| {
                        lead.field_editor.render(
                            ui,
                            de,
                            &self.tabs,
                            &sources,
                            &native_aliases,
                            pinned.is_none(),
                        )
                    })
                    .and_then(|window| window.inner)
                    .flatten()
        {
            lead.adopt_catalogue_scope(choice, &sources);
        }
        let selected: BTreeSet<_> =
            pinned
                .as_ref()
                .map(|r| r.selected.clone())
                .unwrap_or_else(|| {
                    lead.scope.ranges.as_ref().map_or_else(|| {
                        sources.keys().filter(|key| !lead.excluded.contains(*key)).cloned().collect()
                    }, |ranges| ranges.iter().map(|pick| pick.source.clone()).collect())
                });
        let range_sources_ready = lead.scope.ranges.is_none()
            || selected.iter().all(|key| sources.contains_key(key)
                && match key {
                    SourceKey::Loaded(id) => self.tabs.iter().find(|tab| tab.id.0 == *id)
                        .is_some_and(|tab| lead.scope.loaded_ranges_unique(*id,
                            tab.table.columns.iter().map(|column| column.name.as_str()))),
                    SourceKey::Native(_) => true,
                });
        let has_sources = range_sources_ready && pinned
            .as_ref()
            .map_or(!selected.is_empty(), presets::Resolution::ready);
        if !range_sources_ready {
            ui.small(label(de, "Ein Suchbereich fehlt oder ist nicht mehr eindeutig. Füge ihn erneut hinzu oder entferne ihn.",
                "A search range is missing or no longer unambiguous. Add it again or remove it."));
        }
        if (!lead.batch_mode || lead.batch.mode.searches_names(Role::Company))
            && ui.small_button(dbmaster::i18n::t("lead_alias.title"))
                .on_hover_text(dbmaster::i18n::t("lead_alias.scope"))
                .clicked()
        {
            lead.alias_editor.init();
            lead.alias_editor.open = true;
        }
        if lead.alias_editor.open {
            let previous = lead.alias_editor.book().clone();
            lead.alias_editor.show(ui.ctx(), de);
            lead.aliases_stale |= previous != *lead.alias_editor.book();
        }
        let running = lead.rx.is_some();
        coverage::render(ui, lead.coverage.as_deref());
        let detail_submit = lead
            .scope
            .criteria
            .panel(ui, de)
            .body_returned
            .unwrap_or(false);
        let rule_title = if lead.scope.criteria.rule.is_some() {
            label(de, "Regelbaukasten (aktiv)", "Rule builder (active)")
        } else {
            label(de, "Regelbaukasten: UND / ODER", "Rule builder: AND / OR")
        };
        let rule_submit = egui::CollapsingHeader::new(rule_title)
            .id_salt("lead_rule_builder")
            .show(ui, |ui| {
                ui.small(if lead.batch_mode {
                    label(de,
                        "Der Regelbaum gilt für jede Eingabe. Alle Bedingungen werden auf derselben Quellzeile geprüft.",
                        "The rule tree applies to every input. All conditions are checked on the same source row.",
                    )
                } else {
                    label(de,
                        "Alle Regeln werden auf derselben Quellzeile geprüft. Ein Hauptsuchbegriff ist optional.",
                        "Rules are checked on the same source row. The main search term is optional.",
                    )
                });
                egui::ScrollArea::vertical().id_salt("lead_rule_tree_scroll")
                    .max_height(130.0)
                    .show(ui, |ui| rules::render(&mut lead.scope.criteria.rule, ui, de)).inner
            })
            .body_returned
            .unwrap_or(false);
        if lead.batch_mode {
            let disabled = if !has_sources && pinned.is_none() {
                Some(dbmaster::i18n::t("lead_delimited.add_sources_hint"))
            } else if !has_sources {
                Some(dbmaster::i18n::t("lead_batch.need_sources"))
            } else if selected.len() > batch::MAX_SOURCES {
                Some(dbmaster::i18n::t("lead_batch.need_sources"))
            } else {
                None
            };
            let stale = lead
                .batch
                .is_stale(&lead.scope, &selected, lead.effective_mappings(), lead.alias_editor.book());
            let action = egui::ScrollArea::vertical()
                .id_salt("lead_batch_panel")
                .show(ui, |ui| {
                    if let Some(error) = &lead.failure {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    if let Some(error) = &lead.origin_error {
                        ui.small(error);
                    }
                    lead.batch
                        .render(ui, de, running, disabled.as_deref(), stale, &self.tabs)
                })
                .inner;
            if action.cancel {
                lead.cancel_search();
            }
            if action.close {
                lead.cancel();
                self.multi_search.visible = false;
                return;
            }
            let submit = action.submit || detail_submit || rule_submit;
            if submit && !running && disabled.is_none() {
                let paths = batch_panel::Panel::native_paths(
                    &selected,
                    pinned
                        .as_ref()
                        .map(|resolved| resolved.native_paths.as_slice()),
                );
                let targets = self
                    .tabs
                    .iter()
                    .filter(|t| selected.contains(&SourceKey::Loaded(t.id.0)))
                    .filter_map(|t| {
                        loaded::Target::from_tab(t, lead.effective_mappings()).scoped(&lead.scope)
                    })
                    .collect();
                if let Err(error) = lead.start_batch_request(
                    NativeInputs {
                        paths,
                        native_aliases: native_aliases.clone(),
                    },
                    targets,
                    lead.scope.clone(),
                    selected.clone(),
                    &self.tabs,
                    ui.ctx().clone(),
                ) {
                    lead.failure = Some(format!("{error:#}"));
                }
            }
            // Check the request after drawing its inputs so a same-frame
            // change cannot generate a preview of the previous result.
            let review_ready = lead.rx.is_none()
                && disabled.is_none()
                && !lead
                    .batch
                    .is_stale(&lead.scope, &selected, lead.effective_mappings(), lead.alias_editor.book())
                && !submit
                && !action.cancel
                && lead
                    .batch
                    .result
                    .as_ref()
                    .is_some_and(|result| lead.batch.mode == result.request.mode);
            if review_ready
                && let Some(slot) = action.followup
                && lead.enter_batch_followup(slot, &mut self.multi_search.query)
            {
                let paths = batch_panel::Panel::native_paths(
                    &selected,
                    pinned
                        .as_ref()
                        .map(|resolved| resolved.native_paths.as_slice()),
                );
                let targets = self
                    .tabs
                    .iter()
                    .filter(|t| selected.contains(&SourceKey::Loaded(t.id.0)))
                    .filter_map(|t| {
                        loaded::Target::from_tab(t, lead.effective_mappings()).scoped(&lead.scope)
                    })
                    .collect();
                lead.submitted_sources = selected;
                self.multi_search.focus_query = true;
                if let Err(error) = lead.start_request(
                    NativeInputs { paths, native_aliases },
                    targets,
                    lead.scope.clone(),
                    self.multi_search.query.clone(),
                    ui.ctx().clone(),
                ) {
                    lead.failure = Some(format!("{error:#}"));
                }
                ui.ctx().request_repaint();
                return;
            }
            let contact_offer = if review_ready {
                lead.batch
                    .contact_offer()
                    .filter(|_| lead.contact_scope_possible(&selected))
            } else {
                None
            };
            if let Some(offer) = contact_offer.as_ref()
                && lead_contact_launcher(ui)
            {
                lead.begin_contact(offer.clone(), &selected, &self.tabs);
            }
            let contact_uri =
                lead.poll_contact(ui.ctx(), contact_offer.as_ref(), &selected, &self.tabs);
            let filtered_scope = lead.review.open.then(|| lead.batch.filtered_scope()).flatten();
            let source_note = lead.batch.result_source_active()
                .then(|| dbmaster::i18n::t("lead_result_source.batch_note"));
            if let Some(choice) = lead.review.render(ui, review_ready, filtered_scope, source_note.as_deref())
                && let Some(result) = &lead.batch.result
            {
                let (report, privacy, note) = match choice {
                    ReviewChoice::Default(privacy) => (review::for_batch(result, privacy), privacy, None),
                    ReviewChoice::Visible(privacy, scope) => (
                        review::for_batch_filtered(result, privacy, scope),
                        privacy,
                        Some(scope.note()),
                    ),
                };
                match report {
                    Ok(table) => {
                        lead.review.set_open(false);
                        self.open_lead_review_tab(table, privacy, note);
                        return;
                    }
                    Err(error) => lead.review.failure = Some(format!("{error:#}")),
                }
            }
            if let Some(id) = action.tab
                && let Some(index) = self
                    .tabs
                    .iter()
                    .position(|tab| tab.id.0 == id && tab.protected_origin.is_none())
            {
                self.active_tab = index;
            }
            if let Some(hit) = action.origin {
                self.begin_lead_origin(hit);
            }
            if !submit && let Some(path) = action.reveal {
                self.reveal_lead_source(&path);
            }
            self.poll_lead_origin(ui.ctx());
            if let Some(uri) = contact_uri {
                self.dispatch_lead_contact(ui.ctx(), uri);
            }
            return;
        }
        dbmaster::ui::control_row::control_row(ui, |ui| {
            ui.label(dbmaster::i18n::t("lead_target.title"));
            for target in [
                None,
                Some(details::Facet::Person),
                Some(details::Facet::Company),
                Some(details::Facet::City),
            ] {
                if ui.radio(!lead.scope.email_domain && lead.scope.target == target, target_title(target))
                    .on_hover_text(dbmaster::i18n::t("lead_target.hint")).clicked()
                {
                    if lead.scope.email_domain {
                        lead.filter = ResultFilter::All;
                    }
                    lead.scope.target = target;
                    lead.scope.email_domain = false;
                }
            }
            if ui.radio(lead.scope.email_domain, dbmaster::i18n::t("lead_email_domain.title"))
                .on_hover_text(dbmaster::i18n::t("lead_email_domain.hint")).clicked()
            {
                lead.scope.target = None;
                lead.scope.email_domain = true;
                lead.filter = ResultFilter::All;
            }
        });
        let mut submit = (detail_submit || rule_submit || preset_submit) && has_sources && !running;
        let mut close = false;
        dbmaster::ui::control_row::control_line(ui, |ui| {
            let input = ui.add(
                egui::TextEdit::singleline(&mut self.multi_search.query)
                    .char_limit(MAX_QUERY_CHARS)
                    .hint_text(if lead.scope.email_domain {
                        dbmaster::i18n::t("lead_email_domain.hint")
                    } else {
                        label(de, "E-Mail, ID, Firma oder Person", "Email, ID, company or person").into()
                    }),
            );
            if std::mem::take(&mut self.multi_search.focus_query) {
                input.request_focus();
            }
            if running {
                if ui.button(dbmaster::i18n::t("common.cancel")).clicked() {
                    lead.cancel_search();
                }
            } else {
                submit |= ui
                    .add_enabled(
                        has_sources,
                        egui::Button::new(dbmaster::i18n::t("multi_search.search")),
                    )
                    .clicked()
                    || (has_sources
                        && input.lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter)));
            }
            if ui
                .small_button("×")
                .on_hover_text(dbmaster::i18n::t("multi_search.close_hint"))
                .clicked()
            {
                close = true;
            }
        });
        if close {
            lead.cancel();
            self.multi_search.visible = false;
            return;
        }
        if submit {
            let paths = if let Some(resolved) = &pinned {
                resolved.native_paths.clone()
            } else {
                selected
                    .iter()
                    .filter_map(|src| match src {
                        SourceKey::Native(path) => Some(path.clone()),
                        SourceKey::Loaded(_) => None,
                    })
                    .collect()
            };
            let targets = self
                .tabs
                .iter()
                .filter(|t| selected.contains(&SourceKey::Loaded(t.id.0)))
                .filter_map(|t| {
                    loaded::Target::from_tab(t, lead.effective_mappings()).scoped(&lead.scope)
                })
                .collect();
            lead.submitted_sources = selected.clone();
            if let Err(error) = lead.start_request(
                NativeInputs {
                    paths,
                    native_aliases,
                },
                targets,
                lead.scope.clone(),
                self.multi_search.query.clone(),
                ui.ctx().clone(),
            ) {
                lead.failure = Some(format!("{error:#}"));
            }
        }
        if !has_sources {
            ui.label(if pinned.is_some() {
                label(
                    de,
                    "Die Vorlage wartet auf alle gespeicherten Quellen.",
                    "The template needs all saved sources to be open.",
                )
            } else {
                label(
                    de,
                    "Wähle mindestens eine geöffnete Quelle.",
                    "Select at least one open source.",
                )
            });
        } else {
            ui.label(label(
                de,
                "DuckDB, SQLite, Parquet, XLSX/XLSM, JSONL und geeignete CSV/TSV: ganze Quellen. Andere Tabs: geladene Zeilen samt lokalen Änderungen.",
                "DuckDB, SQLite, Parquet, XLSX/XLSM, JSONL and eligible CSV/TSV: complete sources. Other tabs: loaded rows including local edits.",
            ));
        }
        if let Some(error) = &lead.failure {
            ui.label(error);
        }
        if !lead.snapshot.errors.is_empty() {
            ui.collapsing(
                label(
                    de,
                    "Nicht vollständig durchsucht",
                    "Some sources could not be searched",
                ),
                |ui| {
                    for error in &lead.snapshot.errors {
                        ui.label(error);
                    }
                },
            );
        }
        if lead.snapshot.finished
            && (!lead.snapshot.loaded.is_empty() || !lead.snapshot.missing_details.is_empty())
        {
            ui.collapsing(dbmaster::i18n::t("lead_coverage.details"), |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("lead_loaded_coverage_details")
                    .max_height(115.0)
                    .show(ui, |ui| {
                        for ((path, table), missing) in &lead.snapshot.missing_details {
                            let fields = missing
                                .iter()
                                .map(|facet| facet.label(de))
                                .collect::<Vec<_>>()
                                .join(", ");
                            ui.small(format!(
                                "{} · {table} · {}: {fields}",
                                file_label(path),
                                if lead
                                    .snapshot
                                    .tables
                                    .contains(&(path.clone(), table.clone()))
                                {
                                    label(
                                        de,
                                        "Geprüft mit verfügbaren Zweigen; Fachfelder fehlen",
                                        "Available branches checked; missing fields",
                                    )
                                } else {
                                    label(de, "Fachfelder fehlen", "Missing fields")
                                }
                            ));
                        }
                        for c in lead.snapshot.loaded.values() {
                            let coverage = if c.changed {
                                label(
                                    de,
                                    "Quelle geändert oder geschlossen – erneut suchen",
                                    "Source changed or closed – search again",
                                )
                                .into()
                            } else if !c.missing_details.is_empty() {
                                let fields = c
                                    .missing_details
                                    .iter()
                                    .map(|facet| facet.label(de))
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                format!(
                                    "{}: {fields}",
                                    if c.covered {
                                        label(
                                            de,
                                            "Teilweise geprüft; Fachfelder fehlen",
                                            "Partially checked; missing fields",
                                        )
                                    } else {
                                        label(de, "Fachfelder fehlen", "Missing fields")
                                    }
                                )
                            } else if !c.covered {
                                label(
                                    de,
                                    "Keine passende Fachspalte",
                                    "No matching identity column",
                                )
                                .into()
                            } else if c.partial {
                                if let Some(total) = c.total {
                                    format!(
                                        "{} / {total} {}",
                                        c.rows,
                                        label(de, "Zeilen geladen", "rows loaded")
                                    )
                                } else {
                                    format!(
                                        "{} {}",
                                        c.rows,
                                        label(de, "Teilzeilen geladen", "partial rows loaded")
                                    )
                                }
                            } else {
                                format!(
                                    "{} {}",
                                    c.rows,
                                    label(de, "Zeilen geprüft", "rows checked")
                                )
                            };
                            ui.small(format!("{} · {coverage}", c.title));
                            if c.omitted > 0 {
                                ui.small(format!(
                                    "{} {}",
                                    c.omitted,
                                    label(
                                        de,
                                        "zu lange Namen nicht bewertet",
                                        "names above length limit"
                                    )
                                ));
                            }
                        }
                    });
            });
        }
        if lead
            .snapshot
            .loaded
            .values()
            .any(|c| c.partial && c.covered)
        {
            ui.small(label(
                de,
                "Teilabdeckung: Einige Tabs enthalten nur geladene Zeilen.",
                "Partial coverage: some tabs contain only loaded rows.",
            ));
        }
        let submitted_rules = Query::for_scope(&lead.submitted, &lead.submitted_scope).ok();
        let rule_only = submitted_rules.as_ref().is_some_and(|q| q.rules_only);
        let program = submitted_rules.as_ref().and_then(|q| q.rules.as_ref());
        let grouped = groups::View::from_hits(&lead.snapshot.hits);
        if lead
            .group
            .as_ref()
            .is_some_and(|group| !grouped.shared.contains_key(group))
        {
            lead.group = None;
        }
        dbmaster::ui::control_row::control_row(ui, |ui| {
            ui.selectable_value(
                &mut lead.filter,
                ResultFilter::All,
                label(de, "Alle", "All"),
            );
            if !rule_only {
                ui.selectable_value(
                    &mut lead.filter,
                    ResultFilter::Exact,
                    label(de, "Exakt", "Exact"),
                );
                ui.selectable_value(
                    &mut lead.filter,
                    ResultFilter::Similar,
                    label(de, "Ähnlich", "Similar"),
                );
            }
            ui.selectable_value(
                &mut lead.filter,
                ResultFilter::Review,
                label(de, "Mehrdeutig", "Review"),
            );
            if !grouped.shared.is_empty() {
                egui::ComboBox::from_id_salt("lead_shared_proofs")
                    .selected_text(
                        lead.group
                            .as_ref()
                            .map(|key| group_caption(key, de))
                            .unwrap_or_else(|| label(de, "Alle Belege", "All evidence").into()),
                    )
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut lead.group,
                            None,
                            label(de, "Alle Belege", "All evidence"),
                        );
                        for (key, shared) in &grouped.shared {
                            ui.selectable_value(
                                &mut lead.group,
                                Some(key.clone()),
                                format!("{} · {}", group_caption(key, de), shared.count),
                            );
                        }
                    });
            }
        });
        let order_title = |order: presets::Order| {
            if rule_only && order == presets::Order::Rank {
                label(de, "Standard", "Default")
            } else {
                order.title(de)
            }
        };
        egui::ComboBox::from_id_salt("lead_result_order")
            .selected_text(order_title(lead.order))
            .show_ui(ui, |ui| {
                for order in [
                    presets::Order::Rank,
                    presets::Order::Source,
                    presets::Order::Company,
                ] {
                    ui.selectable_value(&mut lead.order, order, order_title(order));
                }
            });
        let stale = lead.aliases_stale
            || lead.submitted != self.multi_search.query
            || lead.submitted_scope != lead.scope
            || lead.submitted_sources != selected
            || &lead.submitted_mappings != lead.effective_mappings();
        let source_filter = lead.result_source.show(
            ui, &lead.snapshot.hits, lead.rx.is_none(),
            has_sources && lead.snapshot.finished && !stale,
        );
        let kind_changed = lead.result_kind.show(ui, &lead.snapshot.hits, lead.rx.is_none(), de);
        if source_filter.changed || kind_changed {
            lead.compare.invalidate();
            lead.review.reset_consent();
        }
        // Keep conflicts from all sources, but sort each visible row by its
        // visible evidence, never by a hidden exact cell.
        let visible = grouped.ordered_where(
            &lead.snapshot.hits,
            lead.filter,
            lead.group.as_ref(),
            lead.order,
            |hit| lead.result_kind.matches(hit) && lead.result_source.matches(hit),
        );
        let source_note = (lead.result_source.active() || lead.result_kind.active())
            .then(|| dbmaster::i18n::t("lead_result_source.single_note"));
        if let Some(note) = &source_note {
            ui.small(note);
        }
        if lead.rx.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(if visible.is_empty() {
                    label(de, "Suche läuft …", "Searching …")
                } else {
                    label(
                        de,
                        "Vorläufige Treffer · Die Reihenfolge kann sich ändern.",
                        "Preliminary results · Ranking may change.",
                    )
                });
            });
        } else if lead.failure.is_some() {
            ui.label(label(
                de,
                "Suche fehlgeschlagen · Treffer sind unvollständig.",
                "Search failed · Results are incomplete.",
            ));
        } else if lead.snapshot.finished {
            let n = visible.len().min(MAX_HITS);
            let tables = lead.snapshot.tables.len()
                + lead
                    .snapshot
                    .loaded
                    .values()
                    .filter(|c| c.covered && !c.changed)
                    .count();
            ui.label(if n == MAX_HITS {
                if de {
                    format!("Beste {n} Ergebniszeilen aus {tables} Tabellen")
                } else {
                    format!("Top {n} result rows from {tables} tables")
                }
            } else if de {
                format!("{n} Ergebniszeilen aus {tables} Tabellen")
            } else {
                format!("{n} result rows from {tables} tables")
            });
        } else if !lead.submitted.is_empty() || lead.submitted_scope.criteria.has_input() {
            ui.label(label(
                de,
                "Suche nicht abgeschlossen · Treffer sind unvollständig.",
                "Search did not finish · Results are incomplete.",
            ));
        }
        if (!lead.submitted.is_empty() || lead.submitted_scope.criteria.has_input()) && stale {
            ui.label(label(
                de,
                "Treffer stammen aus der vorherigen Suche.",
                "Results are from the previous search.",
            ));
        }
        match &lead.submitted_alias {
            Some(aliases::Decision::Conflict) => {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    dbmaster::i18n::t("lead_alias.conflict"),
                );
            }
            Some(aliases::Decision::Unique(expansion)) => {
                if !expansion.keys.is_empty() {
                    ui.small(format!(
                        "{}: {}",
                        dbmaster::i18n::t("lead_alias.resolved"),
                        display_value(&expansion.canonical)
                    ));
                }
                if expansion.blocked > 0 {
                    ui.small(format!(
                        "{}: {}",
                        dbmaster::i18n::t("lead_alias.blocked"),
                        expansion.blocked
                    ));
                }
            }
            _ => {}
        }
        if lead.proof.is_some() {
            ui.small(label(
                de,
                "Prüft Originalzeilen …",
                "Verifying original rows …",
            ));
        }
        if let Some(error) = &lead.origin_error {
            ui.small(error);
        }
        let review_ready = has_sources
            && lead.snapshot.finished
            && lead.rx.is_none()
            && lead.proof.is_none()
            && !stale;
        if !review_ready {
            lead.compare.invalidate();
        }
        lead.compare.launcher(ui);
        if lead.compare.open
            && lead
                .snapshot
                .decision_context
                .as_ref()
                .is_some_and(|context| !context.tabs_current(&self.tabs, &lead.coverage_targets))
        {
            lead.snapshot.decision_context = None;
            lead.compare.invalidate();
        }
        lead.compare.bind(
            &grouped,
            &lead.snapshot.hits,
            lead.snapshot.decision_context.as_ref(),
        );
        lead.compare.render(
            ui.ctx(),
            &grouped,
            &lead.snapshot.hits,
            program,
            rule_only,
            de,
            lead.result_kind.active() || lead.result_source.active() || lead.filter != ResultFilter::All,
        );
        if let Some(ReviewChoice::Default(privacy)) =
            lead.review.render(ui, review_ready, None, source_note.as_deref())
        {
            match review::for_single(
                &lead.snapshot,
                &lead.submitted,
                rule_only,
                &visible,
                lead.submitted_scope.criteria.rule.as_ref(),
                privacy,
            ) {
                Ok(table) => {
                    lead.review.set_open(false);
                    self.open_lead_review_tab(table, privacy, source_note.clone());
                    return;
                }
                Err(error) => lead.review.failure = Some(format!("{error:#}")),
            }
        }
        let contact_offer = if review_ready && !lead.submitted_scope.criteria.has_input() {
            contact::Offer::single(&lead.snapshot, &lead.submitted).filter(|offer| {
                lead.contact_scope_possible(&selected) && visible.iter().any(|(_, proofs)|
                    proofs.iter().any(|hit| offer.belongs_to(hit)))
            })
        } else {
            None
        };
        let mut begin_contact = false;
        let mut open_tab = None;
        let mut open_origin = None;
        egui::ScrollArea::vertical()
            .id_salt("lead_results")
            .show(ui, |ui| {
                let buckets = groups::spelling_buckets(
                    visible
                        .iter()
                        .take(MAX_HITS)
                        .enumerate()
                        .filter_map(|(index, (_, proofs))| proofs.first().map(|hit| (index, *hit))),
                    !rule_only
                        && lead.order == presets::Order::Rank
                        && lead.filter != ResultFilter::Review
                        && lead.group.is_none(),
                );
                let submitted = lead.submitted.as_str();
                let mut render_row = |ui: &mut egui::Ui, idx: usize| {
                    let (row, proofs) = &visible[idx];
                    let Some(hit) = proofs.first() else { return };
                    ui.push_id(idx, |ui| {
                        if rule_only {
                            ui.label(format!(
                                "{}: {}",
                                label(de, "Regel erfüllt", "Rule matched"),
                                display_value(&hit.value)
                            ));
                        } else {
                            ui.label(evidence_label(hit, de));
                        }
                        if let Some(program) = program
                            && hit.rule_mask != 0
                        {
                            ui.small(program.reason(hit.rule_mask, de));
                        }
                        dbmaster::ui::control_row::control_row(ui, |ui| {
                            if review_ready && let Some(id) = row.comparison_id() {
                                lead.compare.pick_button(ui, id);
                            }
                            let filename = if hit.path.as_os_str().is_empty() {
                                label(de, "Offener Tab", "Open tab").to_owned()
                            } else {
                                file_label(&hit.path)
                            };
                            ui.small(format!("{filename} · {} · {}", hit.table, hit.column))
                                .on_hover_text(hit.path.display().to_string());
                            if hit.origin.is_some()
                                && ui
                                    .add_enabled(
                                        review_ready,
                                        egui::Button::new(label(
                                            de,
                                            "Originalzeile",
                                            "Original row",
                                        ))
                                        .small(),
                                    )
                                    .on_disabled_hover_text(label(
                                        de,
                                        "Erst nach Abschluss der aktuellen Suche verfügbar.",
                                        "Available after the current search finishes.",
                                    ))
                                    .clicked()
                            {
                                open_origin = Some((*hit).clone());
                            }
                            if contact_offer
                                .as_ref()
                                .is_some_and(|offer| proofs.iter().any(|hit| offer.belongs_to(hit)))
                                && lead_contact_launcher(ui)
                            {
                                begin_contact = true;
                            }
                            if let Some(id) = hit.tab
                                && ui
                                    .small_button(label(de, "Quelltab", "Source tab"))
                                    .clicked()
                            {
                                open_tab = Some(id);
                            }
                        });
                        for (name, value) in [
                            (label(de, "Name", "Name"), &hit.context.person),
                            (label(de, "Firma", "Company"), &hit.context.company),
                            (label(de, "Ort", "City"), &hit.context.city),
                        ] {
                            if let Some((field, value)) = value {
                                ui.small(format!("{name}: {}", display_value(value)))
                                    .on_hover_text(field);
                            }
                        }
                        if let Some(space) = &hit.namespace {
                            ui.small(format!(
                                "{}: {}",
                                label(de, "ID-Raum", "ID namespace"),
                                display_value(space)
                            ));
                        }
                        if proofs.len() > 1 {
                            ui.collapsing(
                                format!(
                                    "{} {}",
                                    proofs.len(),
                                    label(de, "Feldbelege", "field matches")
                                ),
                                |ui| {
                                    for proof in proofs {
                                        ui.small(format!(
                                            "{} · {}",
                                            proof.column,
                                            if rule_only {
                                                display_value(&proof.value)
                                            } else {
                                                evidence_label(proof, de)
                                            }
                                        ));
                                    }
                                },
                            );
                        }
                        for key in &row.shared {
                            if let Some(shared) = grouped.shared.get(key) {
                                ui.small(format!(
                                    "{} · {} {}",
                                    group_caption(key, de),
                                    shared.count,
                                    label(de, "getrennte Quellbelege", "separate source records")
                                ));
                                if shared.differences.any() {
                                    let mut fields = Vec::new();
                                    if shared.differences.person {
                                        fields.push(label(de, "Name", "name"));
                                    }
                                    if shared.differences.company {
                                        fields.push(label(de, "Firma", "company"));
                                    }
                                    if shared.differences.city {
                                        fields.push(label(de, "Ort", "city"));
                                    }
                                    ui.small(format!(
                                        "{}: {}",
                                        label(
                                            de,
                                            "Abweichende Angaben",
                                            "Different reported values"
                                        ),
                                        fields.join(", ")
                                    ));
                                } else {
                                    ui.small(label(
                                        de,
                                        "Identität nicht bestätigt",
                                        "Identity not confirmed",
                                    ));
                                }
                            }
                        }
                        if row.unscoped_id_collision {
                            ui.small(label(
                                de,
                                "Gleiche ID ohne bestätigten gemeinsamen ID-Raum.",
                                "Equal ID without a confirmed shared namespace.",
                            ));
                        }
                        if row.name_collision {
                            ui.small(label(
                                de,
                                "Gleicher Treffername – Quellzeilen getrennt.",
                                "Same matched name – source rows remain separate.",
                            ));
                        }
                        ui.separator();
                    });
                };
                for bucket in buckets {
                    if let [index] = bucket.as_slice() {
                        render_row(ui, *index);
                    } else {
                        let Some(head) = visible[bucket[0]].1.first() else {
                            continue;
                        };
                        let _ =
                            show_spelling_group(ui, submitted, head, bucket.len(), de, |ui| {
                                for index in bucket {
                                    render_row(ui, index);
                                }
                            });
                    }
                }
            });
        if begin_contact && let Some(offer) = contact_offer.as_ref() {
            lead.begin_contact(offer.clone(), &selected, &self.tabs);
        }
        let contact_uri =
            lead.poll_contact(ui.ctx(), contact_offer.as_ref(), &selected, &self.tabs);
        if let Some(id) = open_tab
            && let Some(idx) = self.tabs.iter().position(|tab| tab.id.0 == id)
        {
            self.active_tab = idx;
        }
        if let Some(hit) = open_origin {
            self.begin_lead_origin(hit);
        }
        if let Some(path) = source_filter.reveal {
            self.reveal_lead_source(&path);
        }
        self.poll_lead_origin(ui.ctx());
        if let Some(uri) = contact_uri {
            self.dispatch_lead_contact(ui.ctx(), uri);
        }
    }

    fn reveal_lead_source(&mut self, path: &Path) {
        let status = (|| {
            // Validate on activation, not on every UI frame. This locates
            // the file on disk without re-opening it as a lead source.
            ensure!(path.is_absolute() && path.metadata().is_ok_and(|meta| meta.is_file()),
                "{}", dbmaster::i18n::t("greyed.need_file"));
            dbmaster::platform::reveal_in_file_manager(path)?;
            anyhow::Ok(())
        })();
        self.multi_search.lead.origin_error = status.err().map(|error| {
            dbmaster::i18n::t("msg.open_failed")
                .replace("{file}", &path.display().to_string())
                .replace("{error}", &error.to_string())
        });
    }

    fn dispatch_lead_contact(&mut self, ctx: &egui::Context, uri: String) {
        #[cfg(not(test))]
        self.open_contact_uri(ctx, uri);
        #[cfg(test)]
        {
            let _ = ctx;
            self.multi_search.lead.contact_dispatched.push(uri);
        }
    }

    fn begin_lead_origin(&mut self, hit: Hit) {
        self.multi_search.lead.jump = None;
        self.multi_search.lead.duckdb_origin = None;
        self.multi_search.lead.sqlite_origin = None;
        self.multi_search.lead.parquet_origin = None;
        self.multi_search.lead.jsonl_origin = None;
        self.multi_search.lead.direct_preview = None;
        #[cfg(unix)]
        {
            self.multi_search.lead.delimited_origin = None;
            self.multi_search.lead.xlsx_origin = None;
        }
        self.multi_search.lead.origin_error = self
            .start_lead_origin(hit)
            .err()
            .map(|error| format!("{error:#}"));
    }

    fn start_lead_origin(&mut self, hit: Hit) -> Result<()> {
        match hit.origin {
            Some(origin::Anchor::Native { rowid, digest, version }) => {
                let (path, table, column) = (hit.path, hit.table, hit.column);
                let source = path.clone();
                let relation = table.clone();
                let proof = version.clone();
                self.start_duckdb_original(path, table, version, move ||
                    origin::open_native(source, relation, column, rowid, digest, proof))?;
            }
            Some(origin::Anchor::NestedNative { rowid, digest, version, field }) => {
                let (path, table) = (hit.path, hit.table);
                let source = path.clone();
                let relation = table.clone();
                let proof = version.clone();
                self.start_duckdb_original(path, table, version, move ||
                    field.open(source, relation, rowid, digest, proof))?;
            }
            Some(origin::Anchor::Sqlite(bookmark)) => {
                let direct = self.direct_preview_for(&hit.path, NativeKind::Sqlite);
                let inspector = sqlite_origin::Inspector::start(
                    &self.tabs,
                    bookmark,
                    hit.column,
                    direct.is_some(),
                )?;
                self.multi_search.lead.sqlite_origin = Some(inspector);
                self.multi_search.lead.direct_preview = direct;
            }
            Some(origin::Anchor::Parquet(bookmark)) => {
                let direct = self.direct_preview_for(&hit.path, NativeKind::Parquet);
                let inspector = parquet_origin::Inspector::start(
                    &self.tabs,
                    bookmark,
                    hit.column,
                    direct.is_some(),
                )?;
                self.multi_search.lead.parquet_origin = Some(inspector);
                self.multi_search.lead.direct_preview = direct;
            }
            Some(origin::Anchor::Jsonl(bookmark)) => {
                let direct = self.direct_preview_for(&hit.path, NativeKind::Jsonl);
                let inspector = jsonl_origin::Inspector::start(&self.tabs, bookmark, hit.column, direct.is_some())?;
                self.multi_search.lead.direct_preview = direct;
                self.multi_search.lead.jsonl_origin = Some(inspector);
            }
            #[cfg(unix)]
            Some(origin::Anchor::Delimited(bookmark)) => {
                let direct = if hit.tab.is_none() {
                    let kind = self.multi_search.lead.direct_files.get(&hit.path)
                        .map(|(kind, _)| *kind)
                        .filter(|kind| matches!(kind, NativeKind::Delimited { .. }))
                        .context(direct_source_unavailable())?;
                    Some(self.direct_preview_for(&hit.path, kind).context(direct_source_unavailable())?)
                } else {
                    None
                };
                let inspector =
                    delimited_origin::Inspector::start(&self.tabs, hit.tab, bookmark, hit.column)?;
                self.multi_search.lead.delimited_origin = Some(inspector);
                self.multi_search.lead.direct_preview = direct;
            }
            #[cfg(unix)]
            Some(origin::Anchor::Xlsx(bookmark)) => {
                let direct = self.direct_preview_for(&hit.path, NativeKind::Xlsx);
                let inspector = xlsx_origin::Inspector::start(
                    &self.tabs,
                    bookmark,
                    hit.table,
                    hit.column,
                    direct.is_some(),
                )?;
                self.multi_search.lead.xlsx_origin = Some(inspector);
                self.multi_search.lead.direct_preview = direct;
            }
            Some(origin::Anchor::Loaded(anchor)) => {
                let tab = self
                    .tabs
                    .iter()
                    .find(|t| Some(t.id.0) == hit.tab && t.protected_origin.is_none())
                    .context("Source tab was closed.")?;
                let current_path = tab
                    .table
                    .source_path
                    .as_deref()
                    .map(PathBuf::from)
                    .unwrap_or_default();
                let current_table = tab
                    .table
                    .db_meta
                    .as_ref()
                    .map(|m| m.table_name.as_str())
                    .or(tab.sheet_name.as_deref());
                if current_path != hit.path || current_table.is_some_and(|s| s != hit.table) {
                    bail!("Source tab no longer contains the original data. Search again.");
                }
                self.multi_search.lead.jump = Some(origin::LoadedJump::new(
                    tab,
                    hit.column,
                    anchor,
                    hit.value,
                    matches!(hit.role, Role::Email | Role::EmailDomain | Role::City),
                ));
            }
            None => {}
        }
        Ok(())
    }

    fn start_duckdb_original(
        &mut self,
        path: PathBuf,
        table: String,
        version: origin::SourceVersion,
        locate: impl FnOnce() -> Result<origin::DuckPage> + Send + 'static,
    ) -> Result<()> {
        if let Some(direct) = self.direct_preview_for(&path, NativeKind::DuckDb) {
            let inspector = origin::DuckInspector::start(path, table, version, locate)?;
            self.multi_search.lead.duckdb_origin = Some(inspector);
            self.multi_search.lead.direct_preview = Some(direct);
            return Ok(());
        }
        if !self.tabs.iter().any(|t| {
            t.protected_origin.is_none()
                && t.table.source_path.as_deref().is_some_and(|source|
                    dbmaster::data::same_file(Path::new(source), &path))
        }) {
            bail!("Source database is no longer open or selected.");
        }
        let checked = path.clone();
        if !self.start_large_lead_origin(path, table, locate, move || version.check(&checked)) {
            bail!("Another file is opening. Try the original row again when it finishes.");
        }
        Ok(())
    }

    fn direct_preview_for(&self, path: &Path, kind: NativeKind) -> Option<DirectPreview> {
        let files = &self.multi_search.lead.direct_files;
        let (registered_kind, aliases) = files.get(path)?;
        if *registered_kind != kind {
            return None;
        }
        let direct = DirectPreview {
            canonical: path.to_owned(),
            kind,
            aliases: aliases.clone(),
        };
        direct.current(files, &self.tabs).then_some(direct)
    }

    fn poll_lead_origin(&mut self, ctx: &egui::Context) {
        let lead = &mut self.multi_search.lead;
        if lead
            .direct_preview
            .as_ref()
            .is_some_and(|direct| !direct.current(&lead.direct_files, &self.tabs))
        {
            lead.direct_preview = None;
            lead.duckdb_origin = None;
            lead.sqlite_origin = None;
            lead.parquet_origin = None;
            lead.jsonl_origin = None;
            #[cfg(unix)]
            {
                lead.xlsx_origin = None;
                lead.delimited_origin = None;
            }
            lead.origin_error = Some(direct_source_unavailable().into());
        }
        if let Some(source) = &mut lead.duckdb_origin {
            match source.advance(ctx) {
                Ok(()) if source.show(ctx) => {}
                Ok(()) => lead.duckdb_origin = None,
                Err(error) => {
                    lead.duckdb_origin = None;
                    lead.origin_error = Some(format!("{error:#}"));
                }
            }
        }
        if let Some(source) = &mut lead.sqlite_origin {
            match source.advance(&self.tabs, ctx) {
                Ok(()) if source.show(ctx) => {}
                Ok(()) => lead.sqlite_origin = None,
                Err(error) => {
                    lead.sqlite_origin = None;
                    lead.origin_error = Some(format!("{error:#}"));
                }
            }
        }

        if let Some(source) = &mut lead.jsonl_origin {
            match source.advance(&self.tabs, ctx) {
                Ok(()) if source.show(ctx) => {}
                Ok(()) => lead.jsonl_origin = None,
                Err(error) => {
                    lead.jsonl_origin = None;
                    lead.origin_error = Some(format!("{error:#}"));
                }
            }
        }
        if let Some(source) = &mut lead.parquet_origin {
            match source.advance(&self.tabs, ctx) {
                Ok(()) if source.show(ctx) => {}
                Ok(()) => lead.parquet_origin = None,
                Err(error) => {
                    lead.parquet_origin = None;
                    lead.origin_error = Some(format!("{error:#}"));
                }
            }
        }

        #[cfg(unix)]
        if let Some(source) = &mut lead.delimited_origin {
            match source.advance(&self.tabs, ctx) {
                Ok(()) if source.show(ctx) => {}
                Ok(()) => lead.delimited_origin = None,
                Err(error) => {
                    lead.delimited_origin = None;
                    lead.origin_error = Some(format!("{error:#}"));
                }
            }
        }

        #[cfg(unix)]
        if let Some(source) = &mut lead.xlsx_origin {
            match source.advance(&self.tabs, ctx) {
                Ok(()) if source.show(ctx) => {}
                Ok(()) => lead.xlsx_origin = None,
                Err(error) => {
                    lead.xlsx_origin = None;
                    lead.origin_error = Some(format!("{error:#}"));
                }
            }
        }

        let Some(jump) = &mut self.multi_search.lead.jump else {
            return;
        };
        match jump.step(&self.tabs) {
            Ok(Some((idx, row, col))) => {
                self.multi_search.lead.jump = None;
                self.active_tab = idx;
                // Inactive tabs can have a pending, editable filter. Apply
                // it before resolving the selected row to a display index.
                if self.tabs[idx].filter_dirty {
                    self.recompute_filter();
                }
                if let Err(error) = origin::select_loaded(&mut self.tabs[idx], row, col) {
                    self.multi_search.lead.origin_error = Some(format!("{error:#}"));
                }
            }
            Ok(None) => ctx.request_repaint_after(std::time::Duration::from_millis(8)),
            Err(error) => {
                self.multi_search.lead.jump = None;
                self.multi_search.lead.origin_error = Some(format!("{error:#}"));
            }
        }
    }
}

#[cfg(test)]
#[path = "lead_lookup_tests.rs"]
mod tests;
