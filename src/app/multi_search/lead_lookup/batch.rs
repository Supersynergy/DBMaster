//! Typed batch lookup with bounded evidence per source and input slot.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use duckdb::{Connection, params_from_iter, types::Value};
use dbmaster::sql::quote_ident;

use super::{
    CheckedNative, Control, FieldScope, Hit, MAX_QUERY_CHARS, Phase, Query, Role, RowContext, SourceKey, aliases,
    TableFields, attach_native_context,
    coverage::{Stage, State},
    details, dictionary_has_binary_order, file_label, fuzzy_batch, inventory,
    mapping::{self, Mappings},
    open,
    origin::{Anchor, SourceVersion},
};

pub(super) const MAX_ENTRIES: usize = 500;
pub(super) const MAX_SOURCES: usize = 32;
pub(super) const MAX_DRAFT_CHARS: usize = MAX_ENTRIES * (MAX_QUERY_CHARS + 1);
const MAX_EVIDENCE: usize = 2;
const MAX_ISSUES: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    Exact,
    Company,
    Person,
    Mixed,
}

impl Mode {
    pub(super) fn role(self) -> Option<Role> {
        match self {
            Self::Exact | Self::Mixed => None,
            Self::Company => Some(Role::Company),
            Self::Person => Some(Role::Person),
        }
    }

    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Exact => "lead_batch.exact",
            Self::Company => "lead_batch.company",
            Self::Person => "lead_batch.person",
            Self::Mixed => "lead_batch.mixed",
        }
    }

    pub(super) fn searches_exact(self) -> bool {
        matches!(self, Self::Exact | Self::Mixed)
    }

    pub(super) fn searches_names(self, role: Role) -> bool {
        self.role() == Some(role)
            || (self == Self::Mixed && matches!(role, Role::Company | Role::Person))
    }
}

#[derive(Debug)]
pub(super) struct Request {
    pub(super) mode: Mode,
    pub(super) entries: Vec<String>,
    pub(super) lines: Vec<(usize, usize)>,
    pub(super) alias_conflicts: BTreeSet<usize>,
    criteria: details::Criteria,
}

impl Request {
    #[cfg(test)]
    pub(super) fn parse(text: &str) -> Result<Self> {
        Self::in_mode(text, Mode::Exact)
    }

    pub(super) fn in_mode(text: &str, mode: Mode) -> Result<Self> {
        let limit = if mode == Mode::Exact {
            MAX_ENTRIES
        } else {
            fuzzy_batch::MAX_TERMS
        };
        if text.chars().take(MAX_DRAFT_CHARS + 1).count() > MAX_DRAFT_CHARS {
            bail!("The batch must not exceed {MAX_DRAFT_CHARS} characters.");
        }
        let mut entries = Vec::new();
        let mut lines = Vec::new();
        let mut slots = BTreeMap::new();
        for (index, value) in text.lines().enumerate() {
            if value.trim().is_empty() {
                continue;
            }
            let line = index + 1;
            if lines.len() == limit {
                bail!("Enter at most {limit} non-empty lines in this mode.");
            }
            if value.chars().take(MAX_QUERY_CHARS + 1).count() > MAX_QUERY_CHARS {
                bail!("Line {line} exceeds {MAX_QUERY_CHARS} characters.");
            }
            let slot = *slots.entry(value).or_insert_with(|| {
                let slot = entries.len();
                entries.push(value.to_owned());
                slot
            });
            lines.push((line, slot));
        }
        if entries.is_empty() {
            match mode {
                Mode::Exact => bail!("Enter at least one ID or email address."),
                Mode::Mixed => bail!("Enter at least one ID, email address or name."),
                _ => bail!("Enter at least one name."),
            }
        }
        Ok(Self {
            mode,
            entries,
            lines,
            alias_conflicts: BTreeSet::new(),
            criteria: details::Criteria::default(),
        })
    }

    pub(super) fn with_criteria(mut self, criteria: details::Criteria) -> Result<Self> {
        Query::with_target(&self.entries[0], &criteria, None)?;
        self.criteria = criteria;
        Ok(self)
    }

    pub(super) fn has_row_filters(&self) -> bool {
        self.criteria.has_input()
    }

    pub(super) fn rule(&self) -> Option<&super::rules::Rule> {
        self.criteria.rule.as_ref()
    }

    pub(super) fn phase(&self) -> Phase {
        if self.mode == Mode::Exact
            || (self.mode == Mode::Mixed && !self.entries.iter().any(|entry| self.wants_names(entry)))
        {
            Phase::Exact
        } else {
            Phase::Similar
        }
    }

    pub(super) fn projection(&self) -> Query<'_> {
        let facet = self.mode.role().and_then(details::Facet::from_role);
        let email = if facet.is_none() {
            self.entries.iter().find(|value| value.contains('@'))
        } else {
            None
        };
        let mut projection = Query {
            text: email.unwrap_or(&self.entries[0]),
            id_text: &self.entries[0],
            email_only: email.is_some(),
            domain_only: false,
            similar: facet.is_some()
                || (self.mode == Mode::Mixed && self.entries.iter().any(|entry| self.wants_names(entry))),
            technical_id: false,
            primary: facet,
            target: None,
            conditions: Vec::new(),
            check_facets: Vec::new(),
            rules: None,
            rules_only: false,
            mixed_batch: self.mode == Mode::Mixed,
            batch_row_filters: self.has_row_filters(),
            company_aliases: None,
        };
        if self.has_row_filters() {
            let filters = Query::with_target(&self.entries[0], &self.criteria, None)
                .expect("validated batch filters");
            projection.conditions = filters.conditions;
            projection.check_facets = filters.check_facets;
            projection.rules = filters.rules;
        }
        projection
    }

    pub(super) fn wants_names(&self, term: &str) -> bool {
        match self.mode {
            Mode::Exact => false,
            Mode::Mixed => {
                let text = term.trim();
                !text.contains('@')
                    && !super::technical_id(text)
                    && text.chars().any(char::is_alphabetic)
            }
            _ => true,
        }
    }

    fn has_checked_role(&self, term: &str, roles: &BTreeSet<Role>) -> bool {
        (self.mode.searches_exact()
            && (roles.contains(&Role::Id) || (term.contains('@') && roles.contains(&Role::Email))))
            || (self.wants_names(term)
                && roles.iter().any(|role| self.mode.searches_names(*role)))
    }

    pub(super) fn build_fuzzy(&self, book: Option<&aliases::Book>) -> Result<Option<fuzzy_batch::Plan>> {
        match self.mode {
            Mode::Exact => Ok(None),
            Mode::Mixed => {
                let terms: Vec<_> = self.entries.iter()
                    .map(|term| if self.wants_names(term) { term.clone() } else { String::new() })
                    .collect();
                if terms.iter().all(String::is_empty) {
                    return Ok(None);
                }
                let mut company = fuzzy_batch::Plan::with_company_aliases(&terms, book)?;
                company.person_variant = Some(Box::new(fuzzy_batch::Plan::with_people(&terms)?));
                Ok(Some(company))
            }
            Mode::Person => fuzzy_batch::Plan::with_people(&self.entries).map(Some),
            Mode::Company => fuzzy_batch::Plan::with_company_aliases(&self.entries, book).map(Some),
        }
    }

    pub(super) fn terms(&self) -> Value {
        Value::List(self.entries.iter().cloned().map(Value::Text).collect())
    }
}

#[derive(Clone)]
struct SpelledHit {
    raw: Arc<str>,
    evidence: Arc<Hit>,
}

impl std::borrow::Borrow<Hit> for SpelledHit {
    fn borrow(&self) -> &Hit {
        &self.evidence
    }
}

impl std::borrow::Borrow<Hit> for &SpelledHit {
    fn borrow(&self) -> &Hit {
        &self.evidence
    }
}

pub(super) struct Lane {
    pub(super) key: SourceKey,
    pub(super) title: String,
    pub(super) checked: BTreeSet<Role>,
    pub(super) tables: usize,
    pub(super) partial: bool,
    pub(super) issues: Vec<String>,
    hits: BTreeMap<usize, ExactEvidence<Arc<Hit>>>,
    fuzzy_ranked: BTreeMap<usize, Vec<SpelledHit>>,
    fuzzy_proof: BTreeMap<usize, Vec<SpelledHit>>,
    fuzzy_spellings: BTreeMap<usize, Vec<SpelledHit>>,
    orthographic_spellings: BTreeMap<usize, SpelledHit>,
    unchecked: BTreeSet<usize>,
}

impl Lane {
    pub(super) fn new(key: SourceKey, title: String) -> Self {
        Self {
            key,
            title,
            checked: BTreeSet::new(),
            tables: 0,
            partial: false,
            issues: Vec::new(),
            hits: BTreeMap::new(),
            fuzzy_ranked: BTreeMap::new(),
            fuzzy_proof: BTreeMap::new(),
            fuzzy_spellings: BTreeMap::new(),
            orthographic_spellings: BTreeMap::new(),
            unchecked: BTreeSet::new(),
        }
    }

    pub(super) fn add(&mut self, slot: usize, hit: Hit) {
        let hits = self.hits.entry(slot).or_default();
        let hit = Arc::new(hit);
        keep_exact_ranked(&mut hits.ranked, hit.clone());
        keep_evidence(&mut hits.proof, hit);
    }

    pub(super) fn missing_filters(&mut self, missing: &[details::Facet]) {
        if !missing.is_empty() {
            let de = dbmaster::i18n::current_language() == "de";
            let facets = missing.iter().map(|facet| facet.label(de)).collect::<Vec<_>>().join(", ");
            self.problem(format!("{}: {facets}", super::label(de, "Filterfelder fehlen", "Missing filter fields")));
        }
    }

    fn problem(&mut self, reason: String) {
        self.partial = true;
        self.note(reason);
    }

    fn note(&mut self, reason: String) {
        if self.issues.len() < MAX_ISSUES && !self.issues.contains(&reason) {
            self.issues.push(reason);
        }
    }

    pub(super) fn invalidate(&mut self, reason: String) {
        self.hits.clear();
        self.fuzzy_ranked.clear();
        self.fuzzy_proof.clear();
        self.fuzzy_spellings.clear();
        self.orthographic_spellings.clear();
        self.checked.clear();
        self.tables = 0;
        // The reason for withdrawing evidence must survive earlier warnings.
        self.issues.clear();
        self.problem(reason);
    }
}

pub(super) fn verified_name_context(hit: &Hit) -> Option<&RowContext> {
    if hit.context.company.is_none() && hit.context.city.is_none() {
        return None;
    }
    // Only selected suggestions reach this guard. Each proof source applies
    // its original format-specific version check (including database WAL).
    let current = match hit.origin.as_ref() {
        Some(Anchor::Native { version, .. } | Anchor::NestedNative { version, .. }) => {
            version.check(&hit.path).is_ok()
        }
        Some(Anchor::Sqlite(bookmark)) => bookmark.decision_evidence().0.unchanged(),
        Some(Anchor::Jsonl(bookmark)) => bookmark.unchanged(),
        Some(Anchor::Parquet(bookmark)) => bookmark.decision_evidence().0.unchanged(),
        #[cfg(unix)]
        Some(Anchor::Delimited(bookmark)) => bookmark.decision_evidence().0.unchanged(),
        #[cfg(unix)]
        Some(Anchor::Xlsx(bookmark)) => bookmark.decision_evidence().0.unchanged(),
        _ => false,
    };
    current.then_some(&hit.context)
}

fn native_row(hit: &Hit) -> Option<i64> {
    match hit.origin.as_ref() {
        Some(Anchor::Native { rowid, .. } | Anchor::NestedNative { rowid, .. }) => Some(*rowid),
        _ => None,
    }
}

fn same_record(a: &Hit, b: &Hit) -> bool {
    if std::ptr::eq(a, b) {
        return true;
    }
    match (a.tab, b.tab) {
        (Some(a_tab), Some(b_tab)) => {
            a_tab == b_tab && a.scan_row.is_some() && a.scan_row == b.scan_row
        }
        (None, None) if a.scan_row.is_some() && b.scan_row.is_some() => {
            a.path == b.path && a.table == b.table && a.scan_row == b.scan_row
        }
        (None, None) => {
            a.path == b.path
                && a.table == b.table
                && native_row(a)
                    .zip(native_row(b))
                    .is_some_and(|(a, b)| a == b)
        }
        _ => false,
    }
}

fn distinct_records(a: &Hit, b: &Hit) -> bool {
    // Ranking and proof may refer to exactly the same observation. This
    // matters especially when both references have no navigable rowid.
    if std::ptr::eq(a, b) {
        return false;
    }
    if a.tab != b.tab || a.path != b.path || a.table != b.table {
        return true;
    }
    if let Some((a, b)) = a.scan_row.zip(b.scan_row) {
        return a != b;
    }
    if a.tab.is_some() {
        return false;
    }
    match native_row(a).zip(native_row(b)) {
        Some((a, b)) => a != b,
        // A single native column scan emits every matching row at most
        // once per slot, even without rowid. Across *different* columns
        // two unlocated fields may belong to the same physical row.
        _ => a.column == b.column,
    }
}

fn keep_evidence<T: std::borrow::Borrow<Hit>>(hits: &mut Vec<T>, hit: T) {
    if hits
        .iter()
        .any(|previous| same_record(previous.borrow(), hit.borrow()))
    {
        return;
    }
    if hits.len() < MAX_EVIDENCE {
        hits.push(hit);
    } else if !distinct_records(hits[0].borrow(), hits[1].borrow()) {
        // Give proven ambiguity precedence. Otherwise keep the latest
        // unresolved field as a witness so its next row can establish it.
        if distinct_records(hits[1].borrow(), hit.borrow()) {
            hits.swap(0, 1);
        }
        hits[1] = hit;
    }
}

fn rank(a: &Hit, b: &Hit) -> std::cmp::Ordering {
    a.rank_band()
        .cmp(&b.rank_band())
        .then_with(|| b.quality.cmp(&a.quality))
        .then_with(|| a.distance.cmp(&b.distance))
        .then_with(|| a.path.cmp(&b.path))
        .then_with(|| a.table.cmp(&b.table))
        .then_with(|| a.column.cmp(&b.column))
        .then_with(|| a.value.cmp(&b.value))
        .then_with(|| a.scan_row.cmp(&b.scan_row))
}

fn keep_ranked<T: std::borrow::Borrow<Hit>>(hits: &mut Vec<T>, hit: T) {
    if let Some(i) = hits
        .iter()
        .position(|old| same_record(old.borrow(), hit.borrow()))
    {
        if rank(hit.borrow(), hits[i].borrow()).is_lt() {
            hits[i] = hit;
        } else {
            return;
        }
    } else {
        hits.push(hit);
    }
    hits.sort_by(|a, b| rank(a.borrow(), b.borrow()));
    hits.truncate(MAX_EVIDENCE);
}

// Exact matches also need independent rank and row proof: later E-mails
// can outrank earlier IDs, but must not hide a proven conflicting row.
struct ExactEvidence<T> {
    ranked: Vec<T>,
    proof: Vec<T>,
}

impl<T> Default for ExactEvidence<T> {
    fn default() -> Self {
        Self {
            ranked: Vec::new(),
            proof: Vec::new(),
        }
    }
}

fn exact_rank(a: &Hit, b: &Hit) -> std::cmp::Ordering {
    a.role.cmp(&b.role)
        .then_with(|| rank(a, b))
        .then_with(|| native_row(a).cmp(&native_row(b)))
}

fn keep_exact_ranked<T: std::borrow::Borrow<Hit>>(hits: &mut Vec<T>, hit: T) {
    if let Some(i) = hits.iter().position(|old| same_record(old.borrow(), hit.borrow())) {
        if !exact_rank(hit.borrow(), hits[i].borrow()).is_lt() {
            return;
        }
        hits[i] = hit;
    } else {
        hits.push(hit);
    }
    hits.sort_by(|a, b| exact_rank(a.borrow(), b.borrow()));
    hits.truncate(MAX_EVIDENCE);
}

impl<'a> ExactEvidence<&'a Hit> {
    fn from_visible(self) -> (Vec<&'a Hit>, bool) {
        let Self { mut ranked, proof } = self;
        let proven_multiple = proof.len() == 2 && distinct_records(proof[0], proof[1]);
        if !ranked.first().is_some_and(|hit| hit.role == Role::Email) {
            // For an ID-only match, keep the established evidence order
            // and the strongest independent pair rather than adding an
            // unrelated unlocated field ahead of that pair.
            return (proof, proven_multiple);
        }
        if proven_multiple && let Some(&first) = ranked.first() {
            let needs_distinct = ranked.get(1).is_none_or(|other| !distinct_records(first, other));
            if needs_distinct {
                ranked.truncate(1);
                if let Some(other) = proof.iter().copied()
                    .filter(|other| distinct_records(first, other))
                    .min_by(|a, b| exact_rank(a, b))
                {
                    ranked.push(other);
                } else {
                    // With shadowed locators the top field may be either of
                    // two independently proven rows. Keep both row witnesses
                    // without suggesting a third distinct person or company.
                    ranked.extend(proof);
                }
            }
        }
        (ranked, proven_multiple)
    }
}

// This reserve is separate from row evidence. A popular spelling may
// occupy both primary slots without crowding out the best other spelling.
fn spelling_rank(a: &SpelledHit, b: &SpelledHit) -> std::cmp::Ordering {
    let (a_hit, b_hit) = (&a.evidence, &b.evidence);
    a_hit.rank_band()
        .cmp(&b_hit.rank_band())
        .then_with(|| b_hit.quality.cmp(&a_hit.quality))
        .then_with(|| a_hit.distance.cmp(&b_hit.distance))
        .then_with(|| a_hit.path.cmp(&b_hit.path))
        .then_with(|| a_hit.table.cmp(&b_hit.table))
        .then_with(|| a_hit.column.cmp(&b_hit.column))
        .then_with(|| a.raw.cmp(&b.raw))
        .then_with(|| a_hit.scan_row.cmp(&b_hit.scan_row))
}

fn keep_spelling(hits: &mut Vec<SpelledHit>, hit: SpelledHit) {
    if let Some(i) = hits.iter().position(|old| old.raw == hit.raw) {
        if spelling_rank(&hit, &hits[i]).is_lt() {
            hits[i] = hit;
        }
    } else {
        hits.push(hit);
    }
    hits.sort_by(spelling_rank);
    hits.truncate(MAX_EVIDENCE);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    Found,
    Ambiguous,
    Unresolved,
    Missing,
    Unchecked,
}

pub(super) struct AlternativeSpelling<'a> {
    pub(super) hit: &'a Hit,
    pub(super) raw: &'a str,
}

pub(super) struct Summary<'a> {
    pub(super) status: Status,
    pub(super) partial: bool,
    pub(super) hits: Vec<&'a Hit>,
    pub(super) suggestions: Vec<&'a Hit>,
    pub(super) alternative_spelling: Option<AlternativeSpelling<'a>>,
    pub(super) orthographic_spelling: Option<AlternativeSpelling<'a>>,
}

pub(super) struct ResultSet {
    pub(super) request: Arc<Request>,
    pub(super) lanes: Vec<Lane>,
}

impl ResultSet {
    pub(super) fn summary(&self, slot: usize) -> Summary<'_> {
        Self::summarize(&self.request, self.lanes.iter(), slot)
    }

    fn summarize<'a>(
        request: &Request,
        lanes: impl Iterator<Item = &'a Lane> + Clone,
        slot: usize,
    ) -> Summary<'a> {
        let term = &request.entries[slot];
        let fuzzy = request.wants_names(term);
        let mut partial = lanes.clone().next().is_none();
        let mut exact = ExactEvidence::<&Hit>::default();
        let mut names = Vec::<&SpelledHit>::with_capacity(MAX_EVIDENCE);
        let mut proof = Vec::<&SpelledHit>::with_capacity(MAX_EVIDENCE);
        for lane in lanes.clone() {
            let checked = request.has_checked_role(term, &lane.checked);
            partial |= lane.partial || !checked || lane.unchecked.contains(&slot);
            if fuzzy {
                if let Some(witnesses) = lane.fuzzy_proof.get(&slot) {
                    for hit in witnesses {
                        keep_evidence(&mut proof, hit);
                    }
                }
                if let Some(lane_hits) = lane.fuzzy_ranked.get(&slot) {
                    for hit in lane_hits {
                        keep_ranked(&mut names, hit);
                    }
                }
            }
            if request.mode.searches_exact() && let Some(lane_hits) = lane.hits.get(&slot) {
                for hit in &lane_hits.ranked {
                    keep_exact_ranked(&mut exact.ranked, hit.as_ref());
                }
                for hit in &lane_hits.proof {
                    keep_evidence(&mut exact.proof, hit.as_ref());
                }
            }
        }
        let fuzzy_multiple =
            proof.len() == 2 && distinct_records(&proof[0].evidence, &proof[1].evidence);
        if fuzzy_multiple
            && names.len() == 2
            && !distinct_records(&names[0].evidence, &names[1].evidence)
        {
            if let Some(other) = proof
                .iter()
                .copied()
                .filter(|hit| distinct_records(&names[0].evidence, &hit.evidence))
                .min_by(|a, b| rank(&a.evidence, &b.evidence))
            {
                names[1] = other;
            } else {
                // A top field without a physical locator can be either of
                // the two rows proved by another column. Keep that strongest
                // suggestion and show both independent row witnesses.
                names.truncate(1);
                names.extend(proof);
            }
            names.sort_by(|a, b| rank(&a.evidence, &b.evidence));
        }
        let alternative_spelling = match names.as_slice() {
            [first, second] if first.raw == second.raw => lanes
                .clone()
                .filter_map(|lane| lane.fuzzy_spellings.get(&slot))
                .flatten()
                .filter(|hit| hit.raw != first.raw)
                .min_by(|a, b| spelling_rank(a, b))
                .map(|hit| AlternativeSpelling {
                    hit: &hit.evidence,
                    raw: &hit.raw,
                }),
            _ => None,
        };
        let orthographic_spelling = lanes
            .filter_map(|lane| lane.orthographic_spellings.get(&slot))
            .filter(|alt| !names.iter().any(|ranked| ranked.raw == alt.raw)
                && alternative_spelling.as_ref().is_none_or(|other| other.raw != alt.raw.as_ref()))
            .min_by(|a, b| spelling_rank(a, b))
            .map(|hit| AlternativeSpelling { hit: &hit.evidence, raw: &hit.raw });
        let (exact_hits, exact_multiple) = exact.from_visible();
        let name_hits: Vec<_> = names.into_iter().map(|hit| hit.evidence.as_ref()).collect();
        let (hits, suggestions, proven_multiple) = if !exact_hits.is_empty() || !fuzzy {
            (exact_hits, name_hits, exact_multiple)
        } else {
            (name_hits, Vec::new(), fuzzy_multiple)
        };
        let status = match hits.len() {
            0 if partial => Status::Unchecked,
            0 if orthographic_spelling.is_some() => Status::Unresolved,
            0 => Status::Missing,
            1 => Status::Found,
            _ if proven_multiple || distinct_records(hits[0], hits[1]) => Status::Ambiguous,
            _ => Status::Unresolved,
        };
        Summary {
            status,
            partial,
            hits,
            suggestions,
            alternative_spelling,
            orthographic_spelling,
        }
    }
}

/// A preview never carries an origin, a row status or any actionable proof.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct PreviewRow {
    pub(super) line: usize,
    pub(super) value: String,
    pub(super) source: String,
    pub(super) table: String,
    pub(super) column: String,
    pub(super) reason_de: String,
    pub(super) reason_en: String,
    pub(super) spelling_only: bool,
}

pub(super) fn preview(request: &Request, completed: &[Lane], checking: Option<&Lane>) -> Vec<PreviewRow> {
    let lanes = completed.iter().chain(checking);
    let mut seen = BTreeSet::new();
    request
        .lines
        .iter()
        .filter_map(|&(line, slot)| {
            if !seen.insert(slot)
                || !lanes.clone().any(|lane| {
                    lane.hits.contains_key(&slot)
                        || lane.fuzzy_ranked.contains_key(&slot)
                        || lane.orthographic_spellings.contains_key(&slot)
                })
            {
                return None;
            }
            let summary = ResultSet::summarize(request, lanes.clone(), slot);
            let (hit, spelling_only) = match summary.hits.first() {
                Some(hit) => (*hit, false),
                None => (summary.orthographic_spelling?.hit, true),
            };
            Some(PreviewRow {
                line,
                value: super::display_value(&hit.value),
                source: if hit.path.as_os_str().is_empty() {
                    String::new()
                } else {
                    file_label(&hit.path)
                },
                table: hit.table.clone(),
                column: hit.column.clone(),
                reason_de: super::evidence_label(hit, true),
                reason_en: super::evidence_label(hit, false),
                spelling_only,
            })
        })
        .take(12)
        .collect()
}

/// Restrict costly detail evaluation to possible exact witnesses. This
/// is only a preselection: the normal exact scorer still proves matches.
pub(super) fn exact_candidate_join(role: Role, value: &str) -> String {
    let raw = format!("CAST({value} AS VARCHAR)");
    if role == Role::Email {
        // The list arm is only a superset: final grouping proves each token
        // exactly. Keep the whole-cell arm hashable even with many input lines.
        let list = super::email_list::candidate_sql(&raw);
        return format!("WHERE ({list}) OR encode(lower(trim({raw}))) IN (
            SELECT encode(lower(trim(term))) FROM UNNEST($1::VARCHAR[]) t(term) WHERE contains(term, '@')
        )");
    }
    format!("SEMI JOIN (
         SELECT encode(term) AS needle FROM UNNEST($1::VARCHAR[]) t(term)
     ) lead_exact_candidates ON encode({raw}) = lead_exact_candidates.needle")
}

#[cfg(test)]
fn exact_sql(source: &str, column: &str, role: Role, locator: Option<&str>, native: bool) -> String {
    exact_sql_with_mask(source, column, role, locator, native, false)
}

fn exact_sql_with_mask(
    source: &str,
    column: &str,
    role: Role,
    locator: Option<&str>,
    native: bool,
    rule_mask: bool,
) -> String {
    let col = quote_ident(column);
    let locator = locator.unwrap_or("NULL::BIGINT");
    let (key, term, filter) = if role == Role::Email {
        (
            "lower(trim(raw))",
            "lower(trim(term))",
            "WHERE contains(term, '@')",
        )
    } else {
        ("raw", "term", "")
    };
    let visible = if role == Role::Email {
        super::email_list::visible_sql("hit.raw")
    } else {
        format!("left(hit.raw, {MAX_QUERY_CHARS})")
    };
    let digest = if native && locator != "NULL::BIGINT" {
        "sha256(hit.raw)"
    } else {
        "NULL::VARCHAR"
    };
    let (mask_column, witness_mask, output_mask) = if rule_mask {
        (", lead_mask", ", rule_mask := lead_mask", ", hit.rule_mask")
    } else {
        ("", "", "")
    };
    let keyed = if role == Role::Email {
        let candidate = super::email_list::candidate_sql("raw");
        let list = super::email_list::keys_sql("raw");
        let over_limit = super::email_list::over_limit_sql("raw");
        format!("SELECT raw, phys{mask_column}, encode({key}) AS match_key FROM records WHERE NOT {over_limit}
            UNION ALL
            SELECT raw, phys{mask_column}, unnest({list}) AS match_key FROM records WHERE {candidate}")
    } else {
        format!("SELECT raw, phys{mask_column}, encode({key}) AS match_key FROM records")
    };
    // Hash-join on bytes so a database or column collation cannot broaden ID
    // equality. min_by(..., n) keeps only n candidates in each aggregate;
    // a window over joined rows would buffer all matches for popular values.
    format!(
        "WITH input AS (
             SELECT (ordinality - 1)::BIGINT AS slot, encode({term}) AS needle
             FROM UNNEST($1::VARCHAR[]) WITH ORDINALITY AS u(term, ordinality) {filter}
         ), records AS NOT MATERIALIZED (
             SELECT CAST({col} AS VARCHAR) AS raw, CAST({locator} AS BIGINT) AS phys{mask_column} FROM {source}
         ), keyed AS ({keyed}), matches AS (
             SELECT slot, unnest(min_by(struct_pack(raw := raw, phys := phys{witness_mask}),
                                        coalesce(phys, 0), {MAX_EVIDENCE})) AS hit
             FROM keyed JOIN input ON match_key = needle GROUP BY slot
         )
         SELECT slot, {visible}, hit.phys, {digest}{output_mask} FROM matches"
    )
}

pub(super) struct ColumnSearch<'a> {
    pub(super) request: &'a Request,
    pub(super) fuzzy: Option<&'a fuzzy_batch::Plan>,
}

impl ColumnSearch<'_> {
    pub(super) fn mark_missing_roles(&self, lane: &mut Lane, roles: &BTreeSet<Role>) {
        if roles.is_empty() {
            lane.partial = true;
            return;
        }
        for (slot, term) in self.request.entries.iter().enumerate() {
            let checked = self.request.has_checked_role(term, roles);
            if !checked {
                lane.unchecked.insert(slot);
            }
        }
    }

    fn plan(&self, role: Role) -> Option<&fuzzy_batch::Plan> {
        if role.exact() {
            return None;
        }
        self.fuzzy.map(|plan| {
            if role == Role::Person {
                plan.person_variant.as_deref().unwrap_or(plan)
            } else {
                plan
            }
        })
    }

    pub(super) fn query(
        &self,
        source: &str,
        column: &str,
        role: Role,
        locator: Option<&str>,
        native: bool,
    ) -> String {
        let rule_mask = self.request.rule().is_some();
        self.plan(role).map_or_else(
            || exact_sql_with_mask(source, column, role, locator, native, rule_mask),
            |plan| if rule_mask {
                plan.query_with_rule_mask(source, column, locator, native)
            } else {
                plan.query(source, column, locator, native)
            },
        )
    }

    fn native_query(
        &self,
        conn: &Connection,
        source: &str,
        column: &str,
        role: Role,
        locator: Option<&str>,
        dictionary_keys: fuzzy_batch::DictionaryKeys,
    ) -> Result<String> {
        if let Some(plan) = self.plan(role)
            && !self.request.has_row_filters()
        {
            plan.native_query(conn, source, column, locator, dictionary_keys)
        } else {
            // The dictionary estimator is not bound to filter parameters.
            Ok(self.query(source, column, role, locator, true))
        }
    }

    pub(super) fn with_primary_retry<T>(
        &self,
        control: &Control,
        role: Role,
        mut attempt: impl FnMut(&ColumnSearch<'_>) -> Result<T>,
    ) -> Result<(T, bool)> {
        match attempt(self) {
            Ok(value) => Ok((value, false)),
            Err(first) => {
                if control.stopped() {
                    return Err(first);
                }
                let Some(plan) = self.plan(role).and_then(fuzzy_batch::Plan::primary_only) else {
                    return Err(first);
                };
                attempt(&ColumnSearch { request: self.request, fuzzy: Some(&plan) })
                    .map(|value| (value, true))
            }
        }
    }

    pub(super) fn mark_spelling_unchecked(&self, lane: &mut Lane, role: Role) {
        if let Some(plan) = self.plan(role) {
            lane.unchecked.extend(plan.orthographic_slots());
            lane.note("Supplementary spelling check incomplete; primary results retained.".into());
        }
    }

    pub(super) fn params(&self, role: Role, loaded: Option<Vec<Value>>) -> Vec<Value> {
        if let Some(plan) = self.plan(role) {
            return plan.params(loaded);
        }
        let mut args = vec![self.request.terms()];
        if let Some(values) = loaded {
            args.push(Value::List(values));
        }
        args
    }

    pub(super) fn read_row(&self, role: Role, row: &duckdb::Row<'_>) -> Result<ColumnHit> {
        let fuzzy = self.plan(role).is_some();
        let rule_mask = if self.request.rule().is_some() {
            let rule_mask = row.get::<_, u64>(if fuzzy { 10 } else { 4 })?;
            anyhow::ensure!(rule_mask != 0, "A filtered lead witness lost its rule evidence.");
            rule_mask
        } else {
            0
        };
        Ok(ColumnHit {
            slot: usize::try_from(row.get::<_, i64>(0)?)?,
            value: row.get(1)?,
            locator: row.get(2)?,
            digest: row.get(3)?,
            distance: if fuzzy { row.get(4)? } else { 0 },
            quality: if fuzzy { row.get(5)? } else { 10_000 },
            alternate: fuzzy && row.get(6)?,
            orthographic: fuzzy && row.get(8)?,
            alias_match: fuzzy && row.get(9)?,
            rule_mask,
            raw_spelling: if fuzzy {
                Some(row.get::<_, String>(7)?.into())
            } else {
                None
            },
        })
    }

    pub(super) fn add_to(
        &self,
        lane: &mut Lane,
        id: usize,
        alternate: bool,
        orthographic: bool,
        raw: Option<Arc<str>>,
        hit: Hit,
    ) -> Result<()> {
        if let Some(plan) = self.plan(hit.role) {
            let aliases = plan.aliases(id);
            if aliases.is_empty() {
                bail!("Unverified fuzzy input group");
            }
            // Ranking and proof answer different questions, but must share
            // the same observation identity, including for shadowed rowid.
            let shared = SpelledHit {
                raw: raw.context("Fuzzy result lacks original spelling")?,
                evidence: Arc::new(hit),
            };
            for &slot in aliases {
                if orthographic {
                    use std::collections::btree_map::Entry;
                    match lane.orthographic_spellings.entry(slot) {
                        Entry::Vacant(slot) => { slot.insert(shared.clone()); }
                        Entry::Occupied(mut slot) => {
                            if spelling_rank(&shared, slot.get()).is_lt() {
                                slot.insert(shared.clone());
                            }
                        }
                    }
                    continue;
                }
                keep_spelling(
                    lane.fuzzy_spellings.entry(slot).or_default(),
                    shared.clone(),
                );
                if !alternate {
                    keep_evidence(lane.fuzzy_proof.entry(slot).or_default(), shared.clone());
                    keep_ranked(lane.fuzzy_ranked.entry(slot).or_default(), shared.clone());
                }
            }
        } else {
            if id >= self.request.entries.len() {
                bail!("Unverified exact input slot");
            }
            lane.add(id, hit);
        }
        Ok(())
    }

    pub(super) fn mark_invalid(&self, lane: &mut Lane) {
        if let Some(plan) = self.fuzzy {
            lane.unchecked.extend(plan.invalid().iter().copied().filter(|slot| {
                self.request.wants_names(&self.request.entries[*slot])
            }));
        }
    }
}

pub(super) struct ColumnHit {
    pub(super) slot: usize,
    pub(super) value: String,
    pub(super) locator: Option<i64>,
    pub(super) digest: Option<String>,
    pub(super) distance: u32,
    pub(super) quality: u32,
    pub(super) alternate: bool,
    pub(super) orthographic: bool,
    pub(super) alias_match: bool,
    pub(super) rule_mask: u64,
    pub(super) raw_spelling: Option<Arc<str>>,
}

#[cfg(test)]
pub(super) fn native(
    paths: Vec<PathBuf>,
    request: &Request,
    control: &Control,
    fields: &FieldScope,
    mappings: &Mappings,
) -> Vec<Lane> {
    native_planned(
        paths,
        &ColumnSearch {
            request,
            fuzzy: None,
        },
        control,
        fields,
        mappings,
    )
}

#[cfg(test)]
pub(super) fn native_planned(
    paths: Vec<PathBuf>,
    search: &ColumnSearch<'_>,
    control: &Control,
    fields: &FieldScope,
    mappings: &Mappings,
) -> Vec<Lane> {
    let mut lanes = Vec::new();
    native_updates(paths, search, control, fields, mappings, |update| {
        if let NativeUpdate::Complete(lane) = update {
            lanes.push(lane);
        }
    });
    lanes
}

pub(super) enum NativeUpdate<'a> {
    Table(&'a Lane),
    Complete(Lane),
}

#[cfg(test)]
pub(super) fn native_updates(
    paths: Vec<PathBuf>,
    search: &ColumnSearch<'_>,
    control: &Control,
    fields: &FieldScope,
    mappings: &Mappings,
    update: impl FnMut(NativeUpdate<'_>),
) {
    native_updates_guarded(paths, &BTreeMap::new(), search, control, fields, mappings, update);
}

pub(super) fn native_updates_guarded(
    paths: Vec<PathBuf>,
    pinned: &BTreeMap<PathBuf, CheckedNative>,
    search: &ColumnSearch<'_>,
    control: &Control,
    fields: &FieldScope,
    mappings: &Mappings,
    mut update: impl FnMut(NativeUpdate<'_>),
) {
    let args: BTreeMap<_, _> = [Role::Id, Role::Email, Role::Company, Role::Person]
        .into_iter().map(|role| (role, search.params(role, None))).collect();
    let mut seen = BTreeSet::new();
    for asked in paths {
        let path = if pinned.contains_key(&asked) { asked } else { asked.canonicalize().unwrap_or(asked) };
        if !seen.insert(path.clone()) {
            continue;
        }
        let mut lane = Lane::new(SourceKey::Native(path.clone()), file_label(&path));
        if !control.stopped() {
            control.coverage.native_begin(Stage::Batch, &path);
        }
        search.mark_invalid(&mut lane);
        if let Err(error) = native_file(&path, search, &args, control, fields, mappings, &mut lane, &mut update, pinned.get(&path)) {
            if !control.stopped() {
                control.coverage.native_failure(Stage::Batch, &path);
            }
            lane.invalidate(format!("{error:#}"));
        }
        update(NativeUpdate::Complete(lane));
    }
}

fn native_file(
    path: &Path,
    search: &ColumnSearch<'_>,
    args: &BTreeMap<Role, Vec<Value>>,
    control: &Control,
    fields: &FieldScope,
    mappings: &Mappings,
    lane: &mut Lane,
    update: &mut impl FnMut(NativeUpdate<'_>),
    pinned: Option<&CheckedNative>,
) -> Result<()> {
    if control.stopped() {
        bail!("Search cancelled.");
    }
    let version = if let Some(binding) = pinned {
        let version = binding.duck_version()?.clone();
        control.coverage.watch_projected(binding);
        version
    } else {
        let version = SourceVersion::read(path).context("Cannot verify the DuckDB source version.")?;
        control.coverage.watch_duckdb(path, &version);
        version
    };
    let conn = open(path)?;
    if let Some(binding) = pinned { binding.duck_version()?; }
    if !control.attach(&conn) {
        bail!("Search cancelled.");
    }
    let scan = version.check(path).and_then(|()| {
        NativeFile {
            path,
            conn: &conn,
            version: &version,
            control,
        }
        .scan(search, args, fields, mappings, lane, update)
    });
    // Drop this read-only connection before the final version check.
    drop(conn);
    if let Ok(mut active) = control.active.lock() {
        *active = None;
    }
    #[cfg(test)]
    if let Some(after_scan) = control.after_native_scan.lock().unwrap().take() {
        after_scan(path);
    }
    version.check(path)?;
    if let Some(binding) = pinned { binding.duck_version()?; }
    scan?;
    if control.stopped() {
        lane.problem("Search cancelled.".into());
    }
    Ok(())
}

struct NativeFile<'a> {
    path: &'a Path,
    conn: &'a Connection,
    version: &'a SourceVersion,
    control: &'a Control,
}

impl NativeFile<'_> {
    fn scan(
        &self,
        search: &ColumnSearch<'_>,
        args: &BTreeMap<Role, Vec<Value>>,
        fields: &FieldScope,
        mappings: &Mappings,
        lane: &mut Lane,
        update: &mut impl FnMut(NativeUpdate<'_>),
    ) -> Result<()> {
        let db: String = self
            .conn
            .query_row("SELECT current_database()", [], |row| row.get(0))?;
        // The selected batch mode, not the single-search panel's target,
        // determines whether typed DuckDB person fields are eligible.
        let batch_fields = FieldScope {
            target: search.request.mode.searches_names(Role::Person).then_some(details::Facet::Person),
            ..fields.clone()
        };
        let query = search.request.projection();
        let tables = inventory(
            self.conn,
            &query,
            search.request.phase(),
            &batch_fields,
            self.path,
            mappings,
        )?;
        let labels: Vec<_> = tables
            .keys()
            .map(|(schema, table)| format!("{}.{}", quote_ident(schema), quote_ident(table)))
            .collect();
        self.control
            .coverage
            .native_catalog(Stage::Batch, self.path, &labels);
        for (((schema, table), cols), label) in tables.into_iter().zip(labels) {
            if self.control.stopped() {
                break;
            }
            let source = format!("{}.{label}", quote_ident(&db));
            let nested: Vec<_> = cols
                .nested_people
                .iter()
                .filter(|field| !cols.rowid_shadowed && field.is_text_in(self.conn, &source))
                .collect();
            if cols.columns.is_empty() && nested.is_empty() {
                self.control
                    .coverage
                    .native_table(Stage::Batch, self.path, &label, State::Skipped);
                continue;
            }
            let missing_filters = cols.detail_columns.missing_filters(&query);
            lane.missing_filters(&missing_filters);
            if !cols.detail_columns.can_test_filters(&query) {
                self.control.coverage.native_table(Stage::Batch, self.path, &label, State::Limited);
                continue;
            }
            if cols.has_generated {
                self.control.coverage.deny_contact();
            }
            self.control
                .coverage
                .native_table(Stage::Batch, self.path, &label, State::Running);
            self.version.check(self.path)?;
            let mut failed = false;
            let spaces = mappings.native_spaces(self.path, &schema, &table);
            let mut checked_table = false;
            // Do not fetch contextual contact or identity fields for a batch.
            let name_context = (search.request.mode != Mode::Exact).then(|| TableFields {
                company: cols.company.clone(),
                city: cols.city.clone(),
                ..Default::default()
            });
            let binary_dictionary = search.fuzzy.is_some()
                && !cols.rowid_shadowed
                && !cols.has_generated
                && !cols.columns.is_empty()
                && dictionary_has_binary_order(self.conn, &db, &schema, &table);
            let fields = cols
                .columns
                .iter()
                .map(|(column, role)| (column.clone(), *role, None))
                .chain(
                    nested
                        .into_iter()
                        .map(|field| (field.label(), Role::Person, Some(field))),
                );
            for (column, role, field) in fields {
                if self.control.stopped() {
                    break;
                }
                let locator = (!cols.rowid_shadowed).then_some("rowid");
                let namespace = (role == Role::Id)
                    .then(|| mapping::namespace(spaces, &column))
                    .flatten();
                let cell = field.map_or_else(|| quote_ident(&column), |field| field.value_sql());
                let dictionary_keys = if binary_dictionary && field.is_none() {
                    fuzzy_batch::DictionaryKeys::VerifiedBinaryText
                } else {
                    fuzzy_batch::DictionaryKeys::Bytes
                };
                let scan = |early_exact| {
                    let mut filtered_params = Vec::new();
                    let (projection, locator, params) = if query.check_facets.is_empty() {
                        (field.map(|field| field.projection(&source)), locator, &args[&role])
                    } else {
                        filtered_params.clone_from(&args[&role]);
                        let catalogue = (&cols.detail_columns, &[][..]);
                        let projected = if early_exact {
                            details::native_exact_batch_source(
                                &source, &cell, locator.is_some(), role, catalogue,
                                &query, &mut filtered_params,
                            )
                        } else {
                            details::native_source_with_value(
                                &source, &cell, locator.is_some(), role, catalogue,
                                &query, &mut filtered_params,
                            )
                        };
                        (Some(projected), locator.map(|_| "lead_origin"), &filtered_params)
                    };
                    let (relation, value) = projection.as_deref()
                        .map_or((source.as_str(), column.as_str()), |relation| (relation, "lead_value"));
                    search.with_primary_retry(self.control, role, |search| {
                        let sql = search.native_query(self.conn, relation, value, role, locator, dictionary_keys)?;
                        self.collect_column(&sql, params, search, role)
                    })
                };
                let early_exact = role.exact() && !query.check_facets.is_empty();
                let result = scan(early_exact).or_else(|error| {
                    if early_exact && !self.control.stopped() {
                        // Retain the checked streaming path if a projected
                        // source cannot bind the exact preselection join.
                        scan(false)
                    } else {
                        Err(error)
                    }
                });
                self.version.check(self.path)?;
                match result {
                    Ok((rows, retried)) => {
                        if retried {
                            search.mark_spelling_unchecked(lane, role);
                        }
                        let mut slots = Vec::with_capacity(rows.len());
                        let mut candidates = Vec::with_capacity(rows.len());
                        for row in rows {
                            let origin = row.locator.zip(row.digest).map(|(rowid, digest)| {
                                if let Some(field) = field {
                                    field.anchor(rowid, digest, self.version)
                                } else {
                                    Anchor::Native {
                                        rowid,
                                        digest,
                                        version: self.version.clone(),
                                    }
                                }
                            });
                            slots.push((row.slot, row.alternate, row.orthographic, row.raw_spelling));
                            candidates.push(Hit {
                                path: self.path.to_owned(),
                                table: label.clone(),
                                column: column.clone(),
                                value: row.value,
                                role,
                                distance: row.distance,
                                quality: row.quality,
                                alias_match: row.alias_match,
                                tab: None,
                                scan_row: None,
                                origin,
                                context: RowContext::default(),
                                namespace: namespace.clone(),
                                rule_mask: row.rule_mask,
                            });
                        }
                        if let Some(columns) = &name_context
                            && !role.exact()
                            && !self.control.stopped()
                            && let Err(error) = attach_native_context(
                                self.conn,
                                &source,
                                &mut candidates,
                                self.path,
                                &label,
                                columns,
                                self.version,
                            )
                            && !self.control.stopped()
                        {
                            // Context is optional and does not change match coverage.
                            lane.note(format!("{label} / context: {error:#}"));
                        }
                        for ((slot, alternate, orthographic, raw), hit) in slots.into_iter().zip(candidates) {
                            search.add_to(lane, slot, alternate, orthographic, raw, hit)?;
                        }
                        lane.checked.insert(role);
                        checked_table = true;
                    }
                    Err(error) if !self.control.stopped() => {
                        failed = true;
                        self.control.coverage.native_table(
                            Stage::Batch,
                            self.path,
                            &label,
                            State::Failed,
                        );
                        lane.problem(format!("{label} / {column}: {error:#}"));
                    }
                    Err(_) => break,
                }
            }
            if !self.control.stopped() && !failed {
                self.control
                    .coverage
                    .native_table(
                        Stage::Batch, self.path, &label,
                        if missing_filters.is_empty() { State::Checked } else { State::Limited },
                    );
            }
            lane.tables += usize::from(checked_table);
            if !self.control.stopped() {
                self.version.check(self.path)?;
                update(NativeUpdate::Table(lane));
            }
        }
        if lane.checked.is_empty() && !self.control.stopped() && !lane.partial {
            lane.problem("No eligible field for this batch mode in the selected scope.".into());
        }
        Ok(())
    }

    fn collect_column(
        &self,
        sql: &str,
        args: &[Value],
        search: &ColumnSearch<'_>,
        role: Role,
    ) -> Result<Vec<ColumnHit>> {
        let mut stmt = self.conn.prepare(sql)?;
        let mut rows = stmt.query(params_from_iter(args))?;
        let mut hits = Vec::new();
        while let Some(row) = rows.next()? {
            hits.push(search.read_row(role, row)?);
        }
        Ok(hits)
    }
}

#[cfg(test)]
#[path = "batch_tests.rs"]
mod tests;
