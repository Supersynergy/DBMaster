//! Detached lead review tables. No data access or navigation metadata.
use std::{collections::BTreeMap, path::Path, sync::LazyLock};

use anyhow::{Result, ensure};
use dbmaster::data::{CellValue, ColumnInfo, DataTable};

use super::{Hit, MAX_HITS, Role, Snapshot, SourceKey, batch, details, groups, rules};

const MAX_ROWS: usize = 20_000;
const MAX_TEXT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Privacy {
    #[default]
    Redacted,
    Full,
}

// One schema for both modes. Named fields let producers leave inapplicable
// fields as real NULLs without depending on individual column positions.
macro_rules! schema {
    ($($name:ident: $ty:literal),+ $(,)?) => {
        #[derive(Default)]
        struct Row { $($name: Option<CellValue>),+ }

        fn columns() -> Vec<ColumnInfo> {
            vec![$(ColumnInfo { name: stringify!($name).into(), data_type: $ty.into() }),+]
        }

        impl Row {
            fn cells(self) -> Vec<CellValue> {
                vec![$(self.$name.unwrap_or(CellValue::Null)),+]
            }
        }
    };
}

schema! {
    kind: "Utf8",
    mode: "Utf8",
    status: "Utf8",
    coverage: "Utf8",
    input_line: "Int64",
    input_group: "Int64",
    input: "Utf8",
    result_rank: "Int64",
    witness_rank: "Int64",
    match_value: "Utf8",
    reason: "Utf8",
    distance: "Int64",
    score: "Int64",
    rule_mask: "Int64",
    rule_reason: "Utf8",
    needs_review: "Boolean",
    shared_evidence: "Boolean",
    unscoped_id_collision: "Boolean",
    name_collision: "Boolean",
    source: "Utf8",
    source_kind: "Utf8",
    source_path: "Utf8",
    table: "Utf8",
    column: "Utf8",
    checked_roles: "Int64",
    missing_field: "Utf8",
    table_count: "Int64",
    row_count: "Int64",
    total_rows: "Int64",
    issue_count: "Int64",
    omitted_count: "Int64",
}

fn txt(s: &str) -> Option<CellValue> {
    Some(CellValue::String(s.into()))
}

fn num(n: usize) -> Option<CellValue> {
    Some(CellValue::Int(n as i64))
}

fn flag(b: bool) -> Option<CellValue> {
    Some(CellValue::Bool(b))
}

fn guarded(value: &str) -> String {
    static TRIGGER: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)^[\s\p{Cc}\p{Cf}]*([=+@－＋＝＠-]|https?:|ftp:|file:|mailto:)")
            .expect("fixed lead-review text guard")
    });
    if TRIGGER.is_match(value) {
        format!("text: {value}")
    } else {
        value.to_owned()
    }
}

fn protected(privacy: Privacy, value: &str) -> Option<CellValue> {
    (privacy == Privacy::Full).then(|| CellValue::String(guarded(value)))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Source<'a> {
    Native(&'a Path),
    Loaded(u64),
}

impl<'a> From<&'a SourceKey> for Source<'a> {
    fn from(key: &'a SourceKey) -> Self {
        match key {
            SourceKey::Native(path) => Self::Native(path),
            SourceKey::Loaded(id) => Self::Loaded(*id),
        }
    }
}

type TableKey<'a> = (Source<'a>, &'a str);
type ColumnKey<'a> = (TableKey<'a>, &'a str);

fn alias<K: Ord>(aliases: &mut BTreeMap<K, usize>, key: K, prefix: &str) -> Option<CellValue> {
    let next = aliases.len() + 1;
    let ordinal = aliases.entry(key).or_insert(next);
    Some(CellValue::String(format!("{prefix}_{ordinal}")))
}

struct Report<'a> {
    privacy: Privacy,
    table: DataTable,
    text_bytes: usize,
    sources: BTreeMap<Source<'a>, usize>,
    tables: BTreeMap<TableKey<'a>, usize>,
    fields: BTreeMap<ColumnKey<'a>, usize>,
}

impl<'a> Report<'a> {
    fn new(privacy: Privacy) -> Self {
        Self {
            privacy,
            table: DataTable {
                columns: columns(),
                ..DataTable::empty()
            },
            text_bytes: 0,
            sources: BTreeMap::new(),
            tables: BTreeMap::new(),
            fields: BTreeMap::new(),
        }
    }

    fn push(&mut self, row: Row) -> Result<()> {
        ensure!(
            self.table.rows.len() < MAX_ROWS,
            "Lead review exceeds the row limit."
        );
        let cells = row.cells();
        for cell in &cells {
            if let CellValue::String(s) = cell {
                self.text_bytes += s.len();
                ensure!(
                    self.text_bytes <= MAX_TEXT_BYTES && s.encode_utf16().count() <= 32_767,
                    "Lead review exceeds the text limit."
                );
            }
        }
        self.table.rows.push(cells);
        Ok(())
    }

    fn locate(
        &mut self,
        row: &mut Row,
        source: Source<'a>,
        title: Option<&str>,
        path: Option<&Path>,
        table: Option<&'a str>,
        column: Option<&'a str>,
    ) {
        row.source_kind = txt(match source {
            Source::Native(_) => "native",
            Source::Loaded(_) => "loaded",
        });
        if self.privacy == Privacy::Redacted {
            row.source = alias(&mut self.sources, source, "source");
            if let Some(table) = table {
                row.table = alias(&mut self.tables, (source, table), "table");
                if let Some(column) = column {
                    row.column = alias(&mut self.fields, ((source, table), column), "column");
                }
            }
        } else {
            row.source = title.and_then(|s| protected(self.privacy, s));
            row.source_path = path
                .filter(|p| !p.as_os_str().is_empty())
                .and_then(|p| protected(self.privacy, &p.to_string_lossy()));
            row.table = table.and_then(|s| protected(self.privacy, s));
            row.column = column.and_then(|s| protected(self.privacy, s));
        }
    }

    fn witness(
        &mut self,
        mut row: Row,
        hit: &'a Hit,
        title: Option<&str>,
        full_spelling: Option<&str>,
        rule_only: bool,
    ) -> Result<()> {
        let source = hit.tab.map_or(Source::Native(&hit.path), Source::Loaded);
        self.locate(
            &mut row,
            source,
            title,
            Some(&hit.path),
            Some(&hit.table),
            Some(&hit.column),
        );
        row.match_value = protected(self.privacy, full_spelling.unwrap_or(&hit.value));
        let ordinary_reason = row.reason.is_none();
        if ordinary_reason {
            row.reason = txt(if rule_only {
                "rule_match"
            } else if hit.alias_match {
                "company_alias"
            } else {
                match (hit.role, hit.distance) {
                    (Role::Email, _) => "exact_email",
                    (Role::EmailDomain, _) => "exact_email_domain",
                    (Role::Id, _) => "exact_id",
                    (Role::Company, 0) => "normalized_company",
                    (Role::Company, _) => "fuzzy_company",
                    (Role::Person, 0) => "normalized_person",
                    (Role::Person, _) => "fuzzy_person",
                    (Role::City, _) => "normalized_city",
                }
            });
        }
        if ordinary_reason && !rule_only && !hit.alias_match {
            row.distance = num(hit.distance as usize);
            row.score = num(hit.quality as usize);
        }
        if hit.rule_mask != 0 {
            row.rule_mask = Some(CellValue::Int(hit.rule_mask as i64));
        }
        self.push(row)
    }
}

fn extent(partial: bool) -> &'static str {
    if partial { "partial" } else { "complete" }
}

fn mode(mode: batch::Mode) -> &'static str {
    match mode {
        batch::Mode::Exact => "batch_exact",
        batch::Mode::Company => "batch_company",
        batch::Mode::Person => "batch_person",
        batch::Mode::Mixed => "batch_mixed",
    }
}

pub(super) fn for_batch(result: &batch::ResultSet, privacy: Privacy) -> Result<DataTable> {
    for_batch_where(result, privacy, |_| true, result.request.lines.len())
}

pub(super) fn for_batch_filtered(
    result: &batch::ResultSet,
    privacy: Privacy,
    scope: super::batch_panel::FilteredScope,
) -> Result<DataTable> {
    for_batch_where(result, privacy, |summary| scope.includes(summary), scope.shown)
}

fn for_batch_where(
    result: &batch::ResultSet,
    privacy: Privacy,
    include: impl Fn(&batch::Summary<'_>) -> bool,
    expected_lines: usize,
) -> Result<DataTable> {
    ensure!(expected_lines > 0, "No input lines for the review export.");
    let mut exported_lines = 0;

    let mut report = Report::new(privacy);
    let mode = mode(result.request.mode);
    let rule = result.request.rule();
    let redacted_rule = rule
        .filter(|_| privacy == Privacy::Redacted)
        .map(|rule| alias_rule_values(rule, &mut 0));
    let program = redacted_rule.as_ref().or(rule).map(rules::Rule::compile).transpose()?;
    let titles: BTreeMap<_, _> = result
        .lanes
        .iter()
        .map(|lane| (Source::from(&lane.key), lane.title.as_str()))
        .collect();
    for &(line, slot) in &result.request.lines {
        let input = result.request.entries.get(slot);
        ensure!(
            input.is_some(),
            "Lead batch review has an invalid input slot."
        );
        let input = input.and_then(|s| protected(privacy, s));
        let summary = result.summary(slot);
        if !include(&summary) {
            continue;
        }
        exported_lines += 1;
        let coverage = extent(summary.partial);
        let status = match summary.status {
            batch::Status::Found => "found",
            batch::Status::Ambiguous => "ambiguous",
            batch::Status::Unresolved => "unresolved",
            batch::Status::Missing => "missing",
            batch::Status::Unchecked => "unchecked",
        };
        report.push(Row {
            kind: txt("input"),
            mode: txt(mode),
            status: txt(status),
            coverage: txt(coverage),
            input_line: num(line),
            input_group: num(slot + 1),
            input: input.clone(),
            ..Row::default()
        })?;
        let primary = summary
            .hits
            .into_iter()
            .enumerate()
            .map(|(index, hit)| (Some(index + 1), hit, None, None));
        let suggestions = summary.suggestions.into_iter().enumerate()
            .map(|(index, hit)| (Some(index + 1), hit, None, None));
        let alternative = summary
            .alternative_spelling
            .map(|alt| (None, alt.hit, Some(alt.raw), None));
        let orthographic = summary
            .orthographic_spelling
            .map(|alt| (None, alt.hit, Some(alt.raw), txt("sharp_s_variant")));
        for (rank, hit, full_spelling, reason) in primary.chain(suggestions).chain(alternative).chain(orthographic) {
            let is_suggestion = result.request.mode == batch::Mode::Mixed && !hit.role.exact();
            let source = hit.tab.map_or(Source::Native(&hit.path), Source::Loaded);
            report.witness(
                Row {
                    kind: txt(if is_suggestion { "suggestion" } else { "witness" }),
                    mode: txt(mode),
                    status: txt(if is_suggestion { "suggestion" } else { status }),
                    coverage: txt(coverage),
                    input_line: num(line),
                    input_group: num(slot + 1),
                    input: input.clone(),
                    witness_rank: rank.and_then(num),
                    reason,
                    rule_reason: program.as_ref()
                        .filter(|_| hit.rule_mask != 0)
                        .map(|program| program.reason(hit.rule_mask, false))
                        .filter(|reason| !reason.is_empty())
                        .map(CellValue::String),
                    ..Row::default()
                },
                hit,
                titles.get(&source).copied(),
                full_spelling,
                false,
            )?;
        }
    }
    ensure!(exported_lines == expected_lines, "Lead batch review scope changed.");
    // Coverage rows describe the search, not just the exported inputs.
    for lane in &result.lanes {
        let source = Source::from(&lane.key);
        let path = match source {
            Source::Native(p) => Some(p),
            Source::Loaded(_) => None,
        };
        let status = if lane.checked.is_empty() {
            "unchecked"
        } else {
            "checked"
        };
        // Fixed bit assignment: email, id, company, person, city.
        let roles = lane.checked.iter().fold(0, |mask, role| {
            mask | match role {
                Role::Email | Role::EmailDomain => 1,
                Role::Id => 2,
                Role::Company => 4,
                Role::Person => 8,
                Role::City => 16,
            }
        });
        let mut row = Row {
            kind: txt("source_coverage"),
            mode: txt(mode),
            status: txt(status),
            coverage: txt(extent(lane.partial || lane.checked.is_empty())),
            checked_roles: num(roles),
            table_count: num(lane.tables),
            issue_count: num(lane.issues.len()),
            ..Row::default()
        };
        report.locate(&mut row, source, Some(&lane.title), path, None, None);
        report.push(row)?;
    }
    Ok(report.table)
}

fn facet_code(facet: details::Facet) -> &'static str {
    match facet {
        details::Facet::Person => "person",
        details::Facet::Company => "company",
        details::Facet::City => "city",
    }
}

// Preserve Boolean witness rendering and leaf order without passing private
// terms to the redacted renderer.
fn alias_rule_values(rule: &rules::Rule, next: &mut usize) -> rules::Rule {
    match rule {
        rules::Rule::Match { facet, .. } => {
            *next += 1;
            rules::Rule::Match {
                facet: *facet,
                term: format!("condition_{next}"),
            }
        }
        rules::Rule::Group { op, rules } => rules::Rule::Group {
            op: *op,
            rules: rules
                .iter()
                .map(|rule| alias_rule_values(rule, next))
                .collect(),
        },
    }
}

pub(super) fn for_single(
    snapshot: &Snapshot,
    submitted: &str,
    rule_only: bool,
    visible: &[(&groups::Row, Vec<&Hit>)],
    rule: Option<&rules::Rule>,
    privacy: Privacy,
) -> Result<DataTable> {
    ensure!(
        snapshot.finished,
        "Lead review requires a completed search."
    );
    let mut report = Report::new(privacy);
    let mode = if rule_only { "single_rule" } else { "single" };
    let redacted_rule = rule
        .filter(|_| privacy == Privacy::Redacted)
        .map(|rule| alias_rule_values(rule, &mut 0));
    let program = redacted_rule
        .as_ref()
        .or(rule)
        .map(rules::Rule::compile)
        .transpose()?;
    let partial = !snapshot.errors.is_empty()
        || !snapshot.native_failed.is_empty()
        || !snapshot.native_files_failed.is_empty()
        || !snapshot.native_unmatched.is_empty()
        || !snapshot.missing_details.is_empty()
        || snapshot.loaded.values().any(|c| {
            c.changed || !c.covered || c.partial || c.omitted > 0 || !c.missing_details.is_empty()
        });
    let count = visible.len().min(MAX_HITS);
    let status = match (count, snapshot.hits.is_empty(), partial) {
        (0, false, _) => "filtered",
        (0, true, true) => "incomplete",
        (0, true, false) => "empty",
        _ => "found",
    };
    report.push(Row {
        kind: txt("overview"),
        mode: txt(mode),
        status: txt(status),
        coverage: txt(extent(partial)),
        input: protected(privacy, submitted),
        row_count: num(count),
        total_rows: num(visible.len()),
        issue_count: num(snapshot.errors.len()),
        ..Row::default()
    })?;
    for (index, (row, proofs)) in visible.iter().take(MAX_HITS).enumerate() {
        ensure!(
            !proofs.is_empty(),
            "Lead review requires visible evidence for each result."
        );
        for (witness, hit) in proofs.iter().enumerate() {
            ensure!(
                snapshot
                    .hits
                    .iter()
                    .any(|candidate| std::ptr::eq(candidate, *hit)),
                "Lead review evidence is not from the completed search."
            );
            let title = hit
                .tab
                .and_then(|id| snapshot.loaded.get(&id))
                .map(|coverage| coverage.title.as_str());
            let shared = !row.shared.is_empty();
            let rule_reason = program
                .as_ref()
                .filter(|_| hit.rule_mask != 0)
                .map(|compiled| compiled.reason(hit.rule_mask, false))
                .filter(|reason| !reason.is_empty())
                .map(CellValue::String);
            report.witness(
                Row {
                    kind: txt("witness"),
                    mode: txt(mode),
                    coverage: txt(extent(partial)),
                    result_rank: num(index + 1),
                    witness_rank: num(witness + 1),
                    rule_reason,
                    needs_review: flag(shared || row.unscoped_id_collision || row.name_collision),
                    shared_evidence: flag(shared),
                    unscoped_id_collision: flag(row.unscoped_id_collision),
                    name_collision: flag(row.name_collision),
                    ..Row::default()
                },
                hit,
                title,
                None,
                rule_only,
            )?;
        }
    }
    for path in &snapshot.native_files_failed {
        let mut row = Row {
            kind: txt("source_coverage"),
            mode: txt(mode),
            status: txt("failed"),
            coverage: txt("partial"),
            ..Row::default()
        };
        report.locate(&mut row, Source::Native(path), None, Some(path), None, None);
        report.push(row)?;
    }
    for (status, tables) in [
        ("checked", &snapshot.tables),
        ("unmatched", &snapshot.native_unmatched),
        ("failed", &snapshot.native_failed),
    ] {
        for (path, table) in tables {
            let key = (path.clone(), table.clone());
            let partial = status != "checked"
                || snapshot.native_failed.contains(&key)
                || snapshot.missing_details.contains_key(&key);
            let mut row = Row {
                kind: txt("table_coverage"),
                mode: txt(mode),
                status: txt(status),
                coverage: txt(extent(partial)),
                ..Row::default()
            };
            report.locate(
                &mut row,
                Source::Native(path),
                None,
                Some(path),
                Some(table),
                None,
            );
            report.push(row)?;
        }
    }
    for ((path, table), missing) in &snapshot.missing_details {
        for &facet in missing {
            let mut row = Row {
                kind: txt("field_coverage"),
                mode: txt(mode),
                status: txt("missing_field"),
                coverage: txt("partial"),
                missing_field: txt(facet_code(facet)),
                ..Row::default()
            };
            report.locate(
                &mut row,
                Source::Native(path),
                None,
                Some(path),
                Some(table),
                None,
            );
            report.push(row)?;
        }
    }
    for (&id, loaded) in &snapshot.loaded {
        let status = if loaded.changed {
            "changed"
        } else if !loaded.covered {
            "unmatched"
        } else if loaded.partial || loaded.omitted > 0 || !loaded.missing_details.is_empty() {
            "partial"
        } else {
            "complete"
        };
        let mut row = Row {
            kind: txt("source_coverage"),
            mode: txt(mode),
            status: txt(status),
            coverage: txt(extent(status != "complete")),
            row_count: num(loaded.rows),
            total_rows: loaded.total.and_then(num),
            omitted_count: num(loaded.omitted),
            ..Row::default()
        };
        report.locate(
            &mut row,
            Source::Loaded(id),
            Some(&loaded.title),
            None,
            None,
            None,
        );
        report.push(row)?;
        for &facet in &loaded.missing_details {
            let mut row = Row {
                kind: txt("field_coverage"),
                mode: txt(mode),
                status: txt("missing_field"),
                coverage: txt("partial"),
                missing_field: txt(facet_code(facet)),
                ..Row::default()
            };
            report.locate(
                &mut row,
                Source::Loaded(id),
                Some(&loaded.title),
                None,
                None,
                None,
            );
            report.push(row)?;
        }
    }
    Ok(report.table)
}

#[cfg(test)]
#[path = "review_tests.rs"]
mod tests;
