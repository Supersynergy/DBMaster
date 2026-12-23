//! Exact comparison of two explicitly selected in-memory relationship states.

use std::{
    borrow::Cow,
    collections::{BinaryHeap, HashMap},
};

use dbmaster::data::{CellValue, ColumnInfo, DataTable, referential::MAX_LISTED};

pub(super) type Input<'a> = (&'a DataTable, usize);

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Finding {
    NewOrphan,
    StillOrphan,
    ParentRestored,
    ChildRemoved,
    OrphanNowAmbiguous,
    NewDuplicateParent,
    StillDuplicateParent,
    ResolvedDuplicateParent,
}

impl Finding {
    const ALL: [Self; 8] = [
        Self::NewOrphan,
        Self::StillOrphan,
        Self::ParentRestored,
        Self::ChildRemoved,
        Self::OrphanNowAmbiguous,
        Self::NewDuplicateParent,
        Self::StillDuplicateParent,
        Self::ResolvedDuplicateParent,
    ];
    fn code(self) -> &'static str {
        match self {
            Self::NewOrphan => "new_orphan",
            Self::StillOrphan => "still_orphan",
            Self::ParentRestored => "parent_restored",
            Self::ChildRemoved => "orphan_child_removed",
            Self::OrphanNowAmbiguous => "orphan_now_ambiguous",
            Self::NewDuplicateParent => "new_duplicate_parent",
            Self::StillDuplicateParent => "still_duplicate_parent",
            Self::ResolvedDuplicateParent => "resolved_duplicate_parent",
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum KeyType {
    Text,
    Integer,
    ExcelWholeNumber,
}

fn key_type(table: &DataTable, col: usize) -> Option<KeyType> {
    let name = &table.columns.get(col)?.data_type;
    let excel = table.format_name.as_deref() == Some("Excel");
    let name = name.trim().to_ascii_lowercase();
    let base = name.split('(').next()?.trim();
    match base {
        "text" | "utf8" | "largeutf8" | "utf8view" | "string" | "varchar" | "nvarchar"
        | "character varying" | "char" | "nchar" | "character" | "uuid" => Some(KeyType::Text),
        "int" | "integer" | "int8" | "int16" | "int32" | "int64" | "uint8" | "uint16"
        | "uint32" | "uint64" | "tinyint" | "smallint" | "bigint" | "utinyint" | "usmallint"
        | "uinteger" | "ubigint" => Some(KeyType::Integer),
        "float64" | "float32" if excel => Some(KeyType::ExcelWholeNumber),
        _ => None,
    }
}

pub(super) fn compatible_types(inputs: [Input<'_>; 4]) -> bool {
    // All supported keys share the existing exact, trimmed-text relationship
    // policy. In particular, Int(1) matches "1", never "001".
    inputs
        .iter()
        .all(|(table, col)| key_type(table, *col).is_some())
}

enum Key<'a> {
    Null,
    Blank,
    Value(Cow<'a, str>),
}

fn key(value: Option<&CellValue>, declared: KeyType, excel: bool) -> Result<Key<'_>, ()> {
    match value {
        Some(CellValue::Null) => Ok(Key::Null),
        Some(CellValue::String(raw)) => {
            let text = raw.trim();
            if text.is_empty() {
                return Ok(Key::Blank);
            }
            if declared == KeyType::Integer {
                let exact = text.parse::<i128>().map_err(|_| ())?;
                if !(i64::MIN as i128..=u64::MAX as i128).contains(&exact)
                    || exact.to_string() != text
                {
                    return Err(());
                }
            }
            Ok(Key::Value(Cow::Borrowed(text)))
        }
        Some(CellValue::Int(value)) => Ok(Key::Value(Cow::Owned(value.to_string()))),
        // The Excel reader exposes numeric cells as floats. A whole number
        // within Excel's 15 decimal digits can be used without rounding.
        Some(CellValue::Float(value))
            if excel && value.abs() <= 999_999_999_999_999.0 && value.fract() == 0.0 =>
        {
            Ok(Key::Value(Cow::Owned((*value as i64).to_string())))
        }
        // A missing physical cell is not an explicit NULL.
        _ => Err(()),
    }
}

pub(super) struct Report {
    pub(super) table: DataTable,
    pub(super) shown: usize,
    pub(super) total: usize,
}

/// Four inputs in order: before parent/child, after parent/child.
/// Every key contributes to totals before deterministic per-category sampling.
/// Only borrowed key text (or the decimal representation of an integer) is
/// retained in the counting index; source rows and edit maps are not cloned.
pub(super) fn compare(inputs: [Input<'_>; 4]) -> Result<Report, usize> {
    let mut keys = HashMap::<Cow<'_, str>, [usize; 4]>::new();
    let mut null = [0usize; 4];
    let mut blank = [0usize; 4];
    for (i, (table, col)) in inputs.into_iter().enumerate() {
        let declared = key_type(table, col).ok_or(i)?;
        let excel = table.format_name.as_deref() == Some("Excel");
        for row in 0..table.row_count() {
            match key(table.get(row, col), declared, excel).map_err(|()| i)? {
                Key::Value(key) => keys.entry(key).or_default()[i] += 1,
                Key::Null => null[i] += 1,
                Key::Blank => blank[i] += 1,
            }
        }
    }
    let mut categories = [0usize; Finding::ALL.len()];
    let mut affected = [[0usize; 4]; Finding::ALL.len()];
    let mut examples: [BinaryHeap<(&str, [usize; 4])>; Finding::ALL.len()] =
        std::array::from_fn(|_| BinaryHeap::new());
    let mut record = |finding: Finding, key, counts: [usize; 4]| {
        let i = finding as usize;
        categories[i] += 1;
        for (sum, rows) in affected[i].iter_mut().zip(counts) {
            *sum += rows;
        }
        let heap = &mut examples[i];
        if heap.len() < MAX_LISTED {
            heap.push((key, counts));
        } else if heap.peek().is_some_and(|(last, _)| key < *last) {
            *heap.peek_mut().expect("full example heap") = (key, counts);
        }
    };
    for (value, &counts @ [before_parent, before_child, after_parent, after_child]) in &keys {
        let value = value.as_ref();
        match (
            before_parent == 0 && before_child > 0,
            after_parent == 0 && after_child > 0,
        ) {
            (false, true) => record(Finding::NewOrphan, value, counts),
            (true, true) => record(Finding::StillOrphan, value, counts),
            (true, false) if after_child == 0 => record(Finding::ChildRemoved, value, counts),
            (true, false) if after_parent == 1 => record(Finding::ParentRestored, value, counts),
            (true, false) => record(Finding::OrphanNowAmbiguous, value, counts),
            _ => {}
        }
        match (before_parent > 1, after_parent > 1) {
            (false, true) => record(Finding::NewDuplicateParent, value, counts),
            (true, true) => record(Finding::StillDuplicateParent, value, counts),
            (true, false) => record(Finding::ResolvedDuplicateParent, value, counts),
            _ => {}
        }
    }
    let mut table = DataTable::empty();
    table.columns = [
        ("type", "Utf8"),
        ("finding", "Utf8"),
        ("key", "Utf8"),
        ("keys", "Int64"),
        ("before_parent_rows", "Int64"),
        ("before_child_rows", "Int64"),
        ("after_parent_rows", "Int64"),
        ("after_child_rows", "Int64"),
    ]
    .into_iter()
    .map(|(name, data_type)| ColumnInfo {
        name: name.into(),
        data_type: data_type.into(),
    })
    .collect();
    table
        .rows
        .push(report_row("summary", "blank_key_rows", None, None, blank));
    table
        .rows
        .push(report_row("summary", "null_key_rows", None, None, null));
    let total = categories.iter().sum();
    let shown = examples.iter().map(BinaryHeap::len).sum();
    for ((finding, count), counts) in Finding::ALL.into_iter().zip(categories).zip(affected) {
        table.rows.push(report_row(
            "summary",
            finding.code(),
            None,
            Some(count),
            counts,
        ));
    }
    for (finding, heap) in Finding::ALL.into_iter().zip(examples) {
        for (value, counts) in heap.into_sorted_vec() {
            table.rows.push(report_row(
                "example",
                finding.code(),
                Some(value),
                None,
                counts,
            ));
        }
    }
    Ok(Report {
        table,
        shown,
        total,
    })
}

fn report_row(
    kind: &str,
    finding: &str,
    key: Option<&str>,
    n: Option<usize>,
    counts: [usize; 4],
) -> Vec<CellValue> {
    let text = |value: &str| CellValue::String(value.to_owned());
    let int = |count: usize| CellValue::Int(count as i64);
    [
        text(kind),
        text(finding),
        key.map_or(CellValue::Null, text),
        n.map_or(CellValue::Null, int),
    ]
    .into_iter()
    .chain(counts.map(int))
    .collect()
}

#[cfg(test)]
#[path = "referential_compare_tests.rs"]
mod tests;
