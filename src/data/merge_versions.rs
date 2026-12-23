//! Merge versions: two or more edited copies of one table, merged per row
//! and per cell, optionally against the original they were all edited from.
//!
//! **With an original** Octa knows who changed what, the way git does: a cell
//! only one version changed takes that change, several versions making the
//! same change is fine, and only genuinely different changes ask for a
//! decision. A row deleted by some versions and left alone by the rest is
//! deleted; deleted by some and edited by others, it asks.
//!
//! **Without an original** there is nothing to tell "changed" from
//! "unchanged", so every cell where the versions disagree asks, and a row any
//! version has is kept (an added row and a deleted one look the same).
//!
//! Rows are matched by the key column(s), by name; with no key, row position
//! is the key. A repeated key pairs in input order (the 2nd `id=7` with the
//! 2nd `id=7`). Columns are unioned by name; with an original, a column it
//! had and any version dropped is dropped. Cell equality is
//! `CellValue::to_string()`, like every other compare in the crate.
//!
//! Versions are addressed by index into the `versions` slice. Pure: the GUI
//! dialog, the CLI `--merge` and the MCP `merge_tables` tool share it.

use std::collections::HashSet;

use crate::data::date_infer::{named_alike, on_one_clock};
use crate::data::{CellValue, ColumnInfo, DataTable, all_numbers, compare_text};
use crate::i18n::t as merge_t;

use super::row_key_encoding::append_field;

#[path = "merge_versions_impl.rs"]
mod merge_versions_impl;

/// Where a merged row stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowStatus {
    /// Every version agrees with the original (or, without one, each other).
    Unchanged,
    /// At least one version changed it, without contradicting another.
    Changed,
    /// New since the original; without an original, missing from some version.
    Added,
    /// Needs a decision.
    Conflict,
}

impl RowStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unchanged => "unchanged",
            Self::Changed => "changed",
            Self::Added => "added",
            Self::Conflict => "conflict",
        }
    }
}

/// One value a conflicting cell could take, and which versions hold it.
#[derive(Debug, Clone, PartialEq)]
pub struct CellOption {
    pub value: CellValue,
    pub from: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConflictKind {
    /// Versions changed one cell to different values. `values[v]` is what
    /// version `v` holds (`None`: it lacks the row or the column); `options`
    /// are the distinct values, the choice indexes into them.
    Cell {
        col: usize,
        original: Option<CellValue>,
        values: Vec<Option<CellValue>>,
        options: Vec<CellOption>,
    },
    /// Some versions deleted the row, others edited it. Choice 0 deletes it,
    /// 1 keeps the edited row.
    DeleteVsEdit {
        deleted_by: Vec<usize>,
        edited_by: Vec<usize>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Conflict {
    /// Row index in [`MergeResult::table`].
    pub row: usize,
    pub kind: ConflictKind,
    pub choice: Option<usize>,
}

impl Conflict {
    /// Settle in favour of version `v`: its value, or its keep/delete. A
    /// version with no value for this cell leaves the conflict open.
    pub fn prefer(&mut self, v: usize) {
        match &self.kind {
            ConflictKind::Cell { options, .. } => {
                if let Some(i) = options.iter().position(|o| o.from.contains(&v)) {
                    self.choice = Some(i);
                }
            }
            ConflictKind::DeleteVsEdit { deleted_by, .. } => {
                self.choice = Some(if deleted_by.contains(&v) { 0 } else { 1 });
            }
        }
    }
}

/// The merge before conflicts are settled. Conflicting cells hold their
/// first option until a choice is made.
#[derive(Debug, Clone)]
pub struct MergeResult {
    pub table: DataTable,
    pub status: Vec<RowStatus>,
    pub conflicts: Vec<Conflict>,
    /// How many versions were merged (the original not counted).
    pub versions: usize,
}

impl MergeResult {
    /// Conflicts that still need a decision. One about a cell of a row that
    /// is being deleted does not: there is no cell left to fill.
    pub fn unresolved(&self) -> usize {
        let deleted: HashSet<usize> = self
            .conflicts
            .iter()
            .filter(|c| matches!(c.kind, ConflictKind::DeleteVsEdit { .. }) && c.choice == Some(0))
            .map(|c| c.row)
            .collect();
        self.conflicts
            .iter()
            .filter(|c| c.choice.is_none() && !deleted.contains(&c.row))
            .count()
    }

    /// Settle every open conflict in favour of version `v`.
    pub fn prefer_all(&mut self, v: usize) {
        for c in self.conflicts.iter_mut().filter(|c| c.choice.is_none()) {
            c.prefer(v);
        }
    }

    /// Apply the choices. Errors while any conflict is still open.
    pub fn finish(&self) -> anyhow::Result<DataTable> {
        Ok(self.finish_with_status()?.0)
    }

    /// [`Self::finish`] plus each surviving row's status.
    pub fn finish_with_status(&self) -> anyhow::Result<(DataTable, Vec<RowStatus>)> {
        let open = self.unresolved();
        if open > 0 {
            anyhow::bail!("{open} conflict(s) still need a decision");
        }
        let mut table = self.table.clone();
        let mut drop = vec![false; table.row_count()];
        for c in &self.conflicts {
            // Open only where the row is deleted, see `unresolved`.
            let Some(choice) = c.choice else { continue };
            match &c.kind {
                ConflictKind::Cell { col, options, .. } => {
                    table.rows[c.row][*col] = options[choice].value.clone();
                }
                ConflictKind::DeleteVsEdit { .. } => drop[c.row] = choice == 0,
            }
        }
        let status = (0..table.row_count())
            .filter(|&i| !drop[i])
            .map(|i| self.status[i])
            .collect();
        let mut i = 0;
        table.rows.retain(|_| {
            i += 1;
            !drop[i - 1]
        });
        Ok((table, status))
    }
}

/// Merge `versions`, against `original` when there is one. Needs two
/// versions, or one plus an original. Errors if a key column is missing.
pub fn merge_versions(
    original: Option<&DataTable>,
    versions: &[&DataTable],
    keys: &[String],
) -> anyhow::Result<MergeResult> {
    // Versions on different clocks are compared, and merged, in UTC.
    let all: Vec<&DataTable> = original
        .into_iter()
        .chain(versions.iter().copied())
        .collect();
    let on_one = on_one_clock(&all, &named_alike(&all));
    let mut tables = on_one.iter().map(|t| &**t);
    let original = original.and_then(|_| tables.next());
    let versions: Vec<&DataTable> = tables.collect();
    // The columns `name` stands for, one per table that has it.
    let named = |name: &str| -> Vec<&ColumnInfo> {
        original
            .into_iter()
            .chain(versions.iter().copied())
            .filter_map(|t| t.columns.iter().find(|c| c.name == name))
            .collect()
    };
    let mut merged = merge_versions_impl::merge::<false>(original, &versions, keys, |name| {
        all_numbers(named(name))
    })?;
    // Each column takes the type that holds what every table wrote in it, as
    // Union tables types its columns: a version's 2.5 in a column the original
    // kept whole was merged into `Int64`, and a typed save left it empty.
    for column in &mut merged.table.columns {
        for other in named(&column.name) {
            column.data_type = crate::data::union::widen(&column.data_type, &other.data_type);
        }
    }
    // A text file merged from text files stays written the way the first is.
    if let Some(first) = versions.first() {
        merged.table.source_layout = first.source_layout;
        merged.table.source_charset = first.source_charset;
    }
    Ok(merged)
}

/// The column most likely to identify a row: the best
/// [`join_keys::suggest_keys`](crate::data::join_keys::suggest_keys) pairing
/// of a column with itself across the first two tables, present in all.
pub fn suggest_key(tables: &[&DataTable]) -> Option<String> {
    use crate::data::join_keys::{DEFAULT_SAMPLE_ROWS, suggest_keys};
    let (a, b) = (tables.first()?, tables.get(1)?);
    suggest_keys(&[a, b], DEFAULT_SAMPLE_ROWS)
        .into_iter()
        .filter(|k| k.left.0 == 0 && k.right.0 == 1)
        .map(|k| (&a.columns[k.left.1].name, &b.columns[k.right.1].name))
        .find(|(x, y)| {
            x == y
                && tables
                    .iter()
                    .all(|t| t.columns.iter().any(|c| &c.name == *x))
        })
        .map(|(x, _)| x.clone())
}

/// The open decisions as a table for the headless surfaces: `row` (1-based),
/// `column`, `original`, then one column per version with what it holds
/// (`(deleted)` for a row it removed).
pub fn conflict_table(result: &MergeResult) -> DataTable {
    let s = |v: String| CellValue::String(v);
    let shown = |v: &Option<CellValue>| v.as_ref().map(|v| v.to_string()).unwrap_or_default();
    let mut out = DataTable::empty();
    let mut names = vec!["row".to_string(), "column".into(), "original".into()];
    names.extend((1..=result.versions).map(|i| format!("version_{i}")));
    out.columns = names
        .into_iter()
        .map(|name| ColumnInfo {
            name,
            data_type: "Utf8".to_string(),
        })
        .collect();
    for c in result.conflicts.iter().filter(|c| c.choice.is_none()) {
        let mut row = vec![s((c.row + 1).to_string())];
        match &c.kind {
            ConflictKind::Cell {
                col,
                original,
                values,
                ..
            } => {
                row.push(s(result.table.columns[*col].name.clone()));
                row.push(s(shown(original)));
                row.extend(values.iter().map(|v| s(shown(v))));
            }
            ConflictKind::DeleteVsEdit {
                deleted_by,
                edited_by,
            } => {
                row.push(s(String::new()));
                row.push(s(String::new()));
                row.extend((0..result.versions).map(|v| {
                    s(if deleted_by.contains(&v) {
                        "(deleted)".into()
                    } else if edited_by.contains(&v) {
                        "(edited)".into()
                    } else {
                        String::new()
                    })
                }));
            }
        }
        out.rows.push(row);
    }
    out
}

#[cfg(test)]
#[path = "merge_versions_tests.rs"]
mod tests;
