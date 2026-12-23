//! Row-level data diff between two `DataTable`s.
//!
//! Pure function so the CLI (`--diff`) and the MCP `diff_tables` tool can both
//! call it without a GUI. As in the Compare view, row fields are formatted via
//! [`compare_text`] and kept apart by explicit boundaries. A Parquet row and a
//! CSV row with the same values therefore compare equal, dates and times in two
//! zones by the moment, and two number columns by the number (`10` is `10.0`).
//!
//! Columns are compared **positionally** (all columns, in order). The two
//! tables should share the same column order/names for the result to be
//! meaningful - the same caveat the GUI row-diff states.

use std::collections::HashSet;

use crate::data::date_infer::on_one_clock;
use crate::data::{DataTable, all_numbers, compare_text};

use super::row_key_encoding::append_field;

/// Outcome of [`diff_rows`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowDiff {
    /// Row indices in `a` whose key is absent from `b` (sorted ascending).
    pub only_in_a: Vec<usize>,
    /// Row indices in `b` whose key is absent from `a` (sorted ascending).
    pub only_in_b: Vec<usize>,
    /// Number of distinct row keys present in both tables.
    pub shared_keys: usize,
}

/// Build the whole-row key for `row`. `numbers` says which columns are number
/// columns on both sides.
fn row_key(table: &DataTable, row: usize, numbers: &[bool]) -> Vec<u8> {
    let mut key = Vec::new();
    for col in 0..table.col_count() {
        let number = numbers.get(col) == Some(&true);
        let text = table
            .get(row, col)
            .map_or_else(String::new, |v| compare_text(v, number));
        append_field(&text, |bytes| key.extend_from_slice(bytes));
    }
    key
}

/// Diff two tables by whole-row content. See module docs for the keying rules.
pub fn diff_rows(a: &DataTable, b: &DataTable) -> RowDiff {
    let pairs: Vec<_> = (0..a.col_count().min(b.col_count()))
        .map(|c| vec![(0, c), (1, c)])
        .collect();
    let on_one = on_one_clock(&[a, b], &pairs);
    let (a, b) = (&*on_one[0], &*on_one[1]);
    let numbers: Vec<bool> = a
        .columns
        .iter()
        .zip(&b.columns)
        .map(|(a, b)| all_numbers([a, b]))
        .collect();
    let keys = |t: &DataTable| -> Vec<Vec<u8>> {
        (0..t.row_count())
            .map(|r| row_key(t, r, &numbers))
            .collect()
    };
    let (a_keys, b_keys) = (keys(a), keys(b));

    // Distinct-key membership for the "present on the other side?" test.
    let a_set: HashSet<&[u8]> = a_keys.iter().map(Vec::as_slice).collect();
    let b_set: HashSet<&[u8]> = b_keys.iter().map(Vec::as_slice).collect();

    let only_in_a: Vec<usize> = a_keys
        .iter()
        .enumerate()
        .filter(|(_, k)| !b_set.contains(k.as_slice()))
        .map(|(i, _)| i)
        .collect();
    let only_in_b: Vec<usize> = b_keys
        .iter()
        .enumerate()
        .filter(|(_, k)| !a_set.contains(k.as_slice()))
        .map(|(i, _)| i)
        .collect();

    let shared_keys = a_set.intersection(&b_set).count();

    RowDiff {
        only_in_a,
        only_in_b,
        shared_keys,
    }
}

#[cfg(test)]
#[path = "diff_tests.rs"]
mod tests;
