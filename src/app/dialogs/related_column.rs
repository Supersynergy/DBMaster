//! Exact, typed lookup and preview preimage for a related formula column.

use std::{collections::HashMap, collections::hash_map::Entry};

use anyhow::{Context, Result, ensure};
use dbmaster::data::{CellValue, DataTable};

#[path = "related_aggregate.rs"]
pub(super) mod aggregate;
pub(crate) use aggregate::sum_proven_cells;

#[path = "related_refresh.rs"]
pub(super) mod refresh;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Fields {
    pub(super) source_key: usize,
    pub(super) reference_key: usize,
    pub(super) reference_value: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Status {
    Value,
    NullValue,
    Missing,
    Ambiguous,
    BlankKey,
    InvalidKey,
}

impl Status {
    pub(super) fn code(self) -> &'static str {
        match self {
            Self::Value => "value",
            Self::NullValue => "null_value",
            Self::Missing => "missing",
            Self::Ambiguous => "ambiguous",
            Self::BlankKey => "blank_key",
            Self::InvalidKey => "invalid_key",
        }
    }

    fn is_anomaly(self) -> bool {
        !matches!(self, Self::Value | Self::NullValue)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Match {
    pub(super) status: Status,
    pub(super) reference_row: Option<usize>,
}

#[derive(Debug)]
pub(super) struct Report {
    pub(super) digest: [u8; 32],
    pub(super) lineage_digest: [u8; 32],
    // Number of distinct duplicate IDs, not number of rows carrying them.
    pub(super) duplicate_keys: usize,
    pub(super) blank_ref_keys: usize,
    pub(super) invalid_ref_keys: usize,
    pub(super) sample: Vec<(usize, Match)>,
    pub(super) rows: Option<Vec<Match>>,
    counts: [usize; 6],
}

impl Report {
    pub(super) fn count(&self, status: Status) -> usize {
        self.counts[status as usize]
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Key<'a> {
    Text(&'a str),
    Integer(i64),
}

impl<'a> Key<'a> {
    pub(super) fn parse(cell: &'a CellValue) -> Result<Self, Status> {
        match cell {
            CellValue::Null => Err(Status::BlankKey),
            CellValue::String(s) if s.trim().is_empty() => Err(Status::BlankKey),
            CellValue::String(s) => Ok(Self::Text(s)),
            CellValue::Int(value) => Ok(Self::Integer(*value)),
            _ => Err(Status::InvalidKey),
        }
    }
}

#[derive(Clone, Copy)]
enum Target {
    Unique { row: usize, kind: u16 },
    Duplicate,
}

const FIRST_ROWS: usize = 8;

const NULL_SAMPLE: u16 = 1;

/// Keep one example of a noteworthy value kind even when it first appears
/// outside the initial preview rows. Ordinary text and nonzero numbers do
/// not use this budget.
pub(super) fn example_kind(value: &CellValue, numeric_text: bool) -> u16 {
    match value {
        CellValue::Null => NULL_SAMPLE,
        CellValue::String(text) if text.is_empty() => 1 << 1,
        CellValue::String(text) if text.trim().is_empty() => 1 << 2,
        CellValue::Int(0) => 1 << 3,
        CellValue::Float(value) if *value == 0.0 => 1 << 3,
        CellValue::String(_)
            if numeric_text
                && dbmaster::data::decimal::Exact::of_cell(value)
                    .is_some_and(|number| number.raw_scaled(number.scale()) == Some(0)) =>
        {
            1 << 3
        }
        CellValue::Bool(_) => 1 << 4,
        CellValue::Date(_) => 1 << 5,
        CellValue::DateTime(_) => 1 << 6,
        CellValue::Time(_) => 1 << 7,
        CellValue::Duration(_) => 1 << 8,
        _ => 0,
    }
}

/// Scan both tables exactly once, using expected constant-time index access
/// per row. The index borrows key strings from the table; preview only keeps
/// the first rows and the first example of each error.
pub(super) fn evaluate(
    source: &DataTable,
    reference: &DataTable,
    fields: Fields,
    materialize: bool,
) -> Result<Report> {
    let mut digest = blake3::Hasher::new();
    let mut names = blake3::Hasher::new();
    digest.update(b"octa.related-column.v3");
    hash_table(&mut digest, &mut names, source, &[fields.source_key]).context("Source tab")?;
    hash_table(
        &mut digest,
        &mut names,
        reference,
        &[fields.reference_key, fields.reference_value],
    )
    .context("Reference tab")?;

    let mut report = Report {
        digest: [0; 32],
        lineage_digest: [0; 32],
        duplicate_keys: 0,
        blank_ref_keys: 0,
        invalid_ref_keys: 0,
        sample: Vec::new(),
        rows: materialize.then(|| Vec::with_capacity(source.row_count())),
        counts: [0; 6],
    };

    let numeric_text =
        dbmaster::data::decimal::decimal_parts(&reference.columns[fields.reference_value].data_type)
            .is_some();
    let mut index = HashMap::new();
    for row in 0..reference.row_count() {
        let key = selected(reference, row, fields.reference_key).context("Reference tab")?;
        let value = selected(reference, row, fields.reference_value).context("Reference tab")?;
        hash_cell(&mut digest, key);
        hash_cell(&mut digest, value);
        let key = match Key::parse(key) {
            Ok(key) => key,
            Err(Status::BlankKey) => {
                report.blank_ref_keys += 1;
                continue;
            }
            Err(_) => {
                report.invalid_ref_keys += 1;
                continue;
            }
        };
        match index.entry(key) {
            Entry::Vacant(slot) => {
                slot.insert(Target::Unique {
                    row,
                    kind: example_kind(value, numeric_text),
                });
            }
            Entry::Occupied(mut slot) => {
                if matches!(slot.get(), Target::Unique { .. }) {
                    report.duplicate_keys += 1;
                    slot.insert(Target::Duplicate);
                }
            }
        }
    }

    let mut seen_kinds = 0;
    for row in 0..source.row_count() {
        let cell = selected(source, row, fields.source_key).context("Source tab")?;
        hash_cell(&mut digest, cell);
        let (status, reference_row, kind) = match Key::parse(cell) {
            Ok(key) => match index.get(&key) {
                Some(Target::Unique { row, kind }) => {
                    let status = if *kind == NULL_SAMPLE {
                        Status::NullValue
                    } else {
                        Status::Value
                    };
                    (status, Some(*row), *kind)
                }
                Some(Target::Duplicate) => (Status::Ambiguous, None, 0),
                None => (Status::Missing, None, 0),
            },
            Err(status) => (status, None, 0),
        };
        let matched = Match {
            status,
            reference_row,
        };
        let count = &mut report.counts[status as usize];
        if row < FIRST_ROWS || (*count == 0 && status.is_anomaly()) || kind & !seen_kinds != 0 {
            report.sample.push((row, matched));
        }
        seen_kinds |= kind;
        *count += 1;
        if let Some(rows) = &mut report.rows {
            rows.push(matched);
        }
    }
    (report.digest, report.lineage_digest) = finish_digests(digest, names);
    Ok(report)
}

fn selected(table: &DataTable, row: usize, col: usize) -> Result<&CellValue> {
    table
        .get(row, col)
        .with_context(|| format!("Missing cell at row {}, column {}", row + 1, col + 1))
}

fn hash_table(
    digest: &mut blake3::Hasher,
    names: &mut blake3::Hasher,
    table: &DataTable,
    columns: &[usize],
) -> Result<()> {
    ensure!(
        !table.is_partial() && table.row_offset == 0,
        "Load all rows before using this tab"
    );
    hash_len(digest, table.row_count());
    for &index in columns {
        let column = table
            .columns
            .get(index)
            .context("Selected column no longer exists")?;
        // Preview the current labels without treating a proven label-only
        // change as a change to the typed contents of the original input.
        hash_bytes(names, column.name.as_bytes());
        hash_bytes(digest, column.data_type.as_bytes());
    }
    Ok(())
}

/// Use the content digest only together with the existing physical column
/// and producer proof. User-confirmed previews also bind the current labels.
fn finish_digests(digest: blake3::Hasher, mut names: blake3::Hasher) -> ([u8; 32], [u8; 32]) {
    let lineage = *digest.finalize().as_bytes();
    names.update(&lineage);
    (*names.finalize().as_bytes(), lineage)
}

fn hash_len(digest: &mut blake3::Hasher, len: usize) {
    digest.update(&(len as u64).to_le_bytes());
}

fn hash_bytes(digest: &mut blake3::Hasher, bytes: &[u8]) {
    hash_len(digest, bytes.len());
    digest.update(bytes);
}

// Type tags and length prefixes keep the byte stream unambiguous. Floating
// point values retain their exact bits, including signed zero and NaN payloads.
pub(crate) fn hash_cell(digest: &mut blake3::Hasher, cell: &CellValue) {
    let tag = match cell {
        CellValue::Null => 0,
        CellValue::Bool(_) => 1,
        CellValue::Int(_) => 2,
        CellValue::Float(_) => 3,
        CellValue::String(_) => 4,
        CellValue::Date(_) => 5,
        CellValue::DateTime(_) => 6,
        CellValue::Time(_) => 7,
        CellValue::Duration(_) => 8,
        CellValue::Binary(_) => 9,
        CellValue::Nested(_) => 10,
    };
    digest.update(&[tag]);
    match cell {
        CellValue::Null => {}
        CellValue::Bool(value) => {
            digest.update(&[u8::from(*value)]);
        }
        CellValue::Int(value) | CellValue::Time(value) | CellValue::Duration(value) => {
            digest.update(&value.to_le_bytes());
        }
        CellValue::Float(value) => {
            digest.update(&value.to_bits().to_le_bytes());
        }
        CellValue::String(value)
        | CellValue::Date(value)
        | CellValue::DateTime(value)
        | CellValue::Nested(value) => hash_bytes(digest, value.as_bytes()),
        CellValue::Binary(value) => hash_bytes(digest, value),
    }
}
