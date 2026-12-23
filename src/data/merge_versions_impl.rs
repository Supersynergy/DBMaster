//! Shared merge mechanics, with strict verification for the interactive workflow.

use std::collections::{HashMap, HashSet};

use super::{
    CellOption, CellValue, ColumnInfo, Conflict, ConflictKind, DataTable, MergeResult, RowStatus,
    append_field, compare_text, merge_t,
};

/// `numbers` says whether a column of that name holds numbers in every table
/// that has it: then `10` turned into `10.0` is no change, and one key. The
/// exact workflow never asks; there a value is only equal to itself.
pub(super) fn merge<const EXACT: bool>(
    original: Option<&DataTable>,
    versions: &[&DataTable],
    keys: &[String],
    numbers: impl Fn(&str) -> bool,
) -> anyhow::Result<MergeResult> {
    if versions.len() + usize::from(original.is_some()) < 2 {
        anyhow::bail!("merging needs at least two versions");
    }
    if EXACT {
        let mut unique = HashSet::new();
        if keys.is_empty() {
            anyhow::bail!("{}", merge_t("merge_priority.need_identity"));
        }
        for key in keys {
            if !unique.insert(key) {
                anyhow::bail!("{}: {key:?}", merge_t("merge_priority.invalid_identity"));
            }
        }
    }

    // Source 0 is the original when present; otherwise it is the first version.
    let sources: Vec<_> = original
        .into_iter()
        .chain(versions.iter().copied())
        .collect();
    let key_numbers: Vec<bool> = keys.iter().map(|k| !EXACT && numbers(k)).collect();
    let mut declared = HashMap::new();
    let mut headers = Vec::with_capacity(sources.len());
    let mut source_rows = Vec::with_capacity(sources.len());
    for (i, &table) in sources.iter().enumerate() {
        let mut by_name = HashMap::with_capacity(table.columns.len());
        let source = i + 1;
        if EXACT && (table.is_partial() || table.row_offset != 0) {
            anyhow::bail!("{} [{source}]", merge_t("merge_priority.incomplete"));
        }
        for (c, column) in table.columns.iter().enumerate() {
            let name = column.name.as_str();
            let index = by_name.entry(name).or_insert(c);
            if EXACT {
                let kind = declared_type(&column.data_type);
                if *index != c || *declared.entry(name).or_insert(kind) != kind {
                    anyhow::bail!(
                        "{} [{source}]: {name:?}",
                        merge_t("merge_priority.incompatible")
                    );
                }
            }
        }
        // Keep legacy error labels and version numbering for headless callers.
        let label = if EXACT {
            format!("[{source}]")
        } else if original.is_some() && i == 0 {
            "the original".into()
        } else {
            format!("version {}", source - usize::from(original.is_some()))
        };
        source_rows.push(keyed_rows::<EXACT>(
            table,
            &by_name,
            keys,
            &key_numbers,
            &label,
        )?);
        headers.push(by_name);
    }

    let columns = merged_columns(&sources, &headers, original.is_some());
    let column_indices: Vec<Vec<Option<usize>>> = headers
        .iter()
        .map(|by_name| {
            columns
                .iter()
                .map(|c| by_name.get(c.name.as_str()).copied())
                .collect()
        })
        .collect();
    let first_version = usize::from(original.is_some());
    let base_rows = original.map(|_| &source_rows[0]);
    let ver_rows = &source_rows[first_version..];

    // Output order: the original's rows, then new keys in version order.
    let mut order: Vec<&[u8]> = Vec::new();
    let mut seen = HashSet::new();
    for kr in &source_rows {
        for k in &kr.order {
            if seen.insert(k.as_slice()) {
                order.push(k.as_slice());
            }
        }
    }

    let mut out = DataTable::empty();
    out.columns = columns;
    let by_value: Vec<bool> = out
        .columns
        .iter()
        .map(|c| !EXACT && numbers(&c.name))
        .collect();
    let mut status = Vec::new();
    let mut conflicts = Vec::new();

    for key in order {
        let b = base_rows.and_then(|kr| kr.get(key));
        let present: Vec<Option<usize>> = ver_rows.iter().map(|kr| kr.get(key)).collect();
        if present.iter().all(Option::is_none) {
            continue; // every version deleted it
        }
        let missing: Vec<usize> = present
            .iter()
            .enumerate()
            .filter_map(|(v, r)| r.is_none().then_some(v))
            .collect();
        let row_idx = out.rows.len();

        let mut row = Vec::with_capacity(out.columns.len());
        let mut changed = false;
        let mut cell_conflicts = Vec::new();
        let mut values = Vec::with_capacity(versions.len());
        for col in 0..out.columns.len() {
            let base_v = b.map(|r| column_indices[0][col].and_then(|c| sources[0].get(r, c)));
            values.clear();
            values.extend(present.iter().enumerate().map(|(v, r)| {
                let source = v + first_version;
                column_indices[source][col].and_then(|c| sources[source].get((*r)?, c))
            }));
            match decide::<EXACT>(base_v, &values, by_value[col]) {
                Decision::Keep(v) => row.push(v),
                Decision::Take(v) => {
                    changed = true;
                    row.push(v);
                }
                Decision::Ask(options) => {
                    row.push(options[0].value.clone());
                    cell_conflicts.push(Conflict {
                        row: row_idx,
                        kind: ConflictKind::Cell {
                            col,
                            original: base_v.flatten().cloned(),
                            values: values.iter().map(|v| v.cloned()).collect(),
                            options,
                        },
                        choice: None,
                    });
                }
            }
        }
        let edited = changed || !cell_conflicts.is_empty();

        // Deleted by some versions: stands if nobody edited, asks otherwise.
        if b.is_some() && !missing.is_empty() {
            if !edited {
                continue;
            }
            let edited_by = present
                .iter()
                .enumerate()
                .filter_map(|(v, r)| r.is_some().then_some(v))
                .collect();
            conflicts.push(Conflict {
                row: row_idx,
                kind: ConflictKind::DeleteVsEdit {
                    deleted_by: missing.clone(),
                    edited_by,
                },
                choice: None,
            });
        }
        let has_conflict = !cell_conflicts.is_empty() || (b.is_some() && !missing.is_empty());
        conflicts.extend(cell_conflicts);
        out.rows.push(row);
        status.push(if has_conflict {
            RowStatus::Conflict
        } else if (original.is_some() && b.is_none()) || (original.is_none() && !missing.is_empty())
        {
            RowStatus::Added
        } else if edited {
            RowStatus::Changed
        } else {
            RowStatus::Unchanged
        });
    }

    Ok(MergeResult {
        table: out,
        status,
        conflicts,
        versions: versions.len(),
    })
}

enum Decision {
    /// Nobody changed it.
    Keep(CellValue),
    /// One change (possibly made by several versions alike).
    Take(CellValue),
    Ask(Vec<CellOption>),
}

/// One cell. `base`: `None` when the merge has no original row for it,
/// `Some(None)` when the original row lacks the column. `values[v]`: `None`
/// when version `v` has no say (no row, or no such column). `numbers`: the
/// column holds numbers everywhere, so `10` turned into `10.0` is no change.
fn decide<const EXACT: bool>(
    base: Option<Option<&CellValue>>,
    values: &[Option<&CellValue>],
    numbers: bool,
) -> Decision {
    let equal = |a: &CellValue, b: &CellValue| {
        if EXACT {
            match (a, b) {
                (CellValue::Float(a), CellValue::Float(b)) => a.to_bits() == b.to_bits(),
                _ => a == b,
            }
        } else {
            compare_text(a, numbers) == compare_text(b, numbers)
        }
    };

    // Common case: all versions that have a value agree. Don't build choices.
    let mut present = values.iter().flatten().copied();
    let Some(first) = present.next() else {
        return Decision::Keep(base.flatten().cloned().unwrap_or(CellValue::Null));
    };
    if present.all(|value| equal(first, value)) {
        return match base {
            Some(original) if !original.is_some_and(|v| equal(v, first)) => {
                Decision::Take(first.clone())
            }
            // Keep the original value even if the versions' display merely agrees.
            Some(Some(original)) => Decision::Keep(original.clone()),
            _ => Decision::Keep(first.clone()),
        };
    }

    // Distinct values among the versions that have one, in first-seen order.
    let mut options: Vec<CellOption> = Vec::new();
    for (v, val) in values.iter().enumerate() {
        let Some(val) = *val else { continue };
        match options.iter_mut().find(|o| equal(&o.value, val)) {
            Some(o) => o.from.push(v),
            None => options.push(CellOption {
                value: val.clone(),
                from: vec![v],
            }),
        }
    }
    if let Some(original) = base {
        let mut changes = options
            .iter()
            .filter(|o| !original.is_some_and(|v| equal(v, &o.value)));
        if let Some(change) = changes.next()
            && changes.next().is_none()
        {
            return Decision::Take(change.value.clone());
        }
    }
    Decision::Ask(options)
}

fn declared_type(kind: &str) -> &str {
    match kind {
        "String" | "Utf8" | "LargeUtf8" => "Utf8",
        _ => kind,
    }
}

/// Union of the column lists by name, original first. With an original, a
/// column it had and any version dropped is left out (deletion wins).
fn merged_columns(
    sources: &[&DataTable],
    headers: &[HashMap<&str, usize>],
    has_original: bool,
) -> Vec<ColumnInfo> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for source in sources {
        for column in &source.columns {
            let name = column.name.as_str();
            if seen.insert(name)
                && !(has_original
                    && headers[0].contains_key(name)
                    && headers[1..].iter().any(|h| !h.contains_key(name)))
            {
                out.push(column.clone());
            }
        }
    }
    out
}

/// A table's rows by key, remembering first-seen order.
struct KeyedRows {
    order: Vec<Vec<u8>>,
    index: HashMap<Vec<u8>, usize>,
}

impl KeyedRows {
    fn get(&self, key: &[u8]) -> Option<usize> {
        self.index.get(key).copied()
    }
}

/// `key_numbers`: for each of `keys`, whether it holds numbers in every table.
fn keyed_rows<const EXACT: bool>(
    table: &DataTable,
    headers: &HashMap<&str, usize>,
    keys: &[String],
    key_numbers: &[bool],
    label: &str,
) -> anyhow::Result<KeyedRows> {
    let key_cols: Vec<usize> = keys
        .iter()
        .map(|name| {
            headers.get(name.as_str()).copied().ok_or_else(|| {
                if EXACT {
                    anyhow::anyhow!(
                        "{} {label}: {name:?}",
                        merge_t("merge_priority.invalid_identity")
                    )
                } else {
                    anyhow::anyhow!("key column `{name}` not found in {label}")
                }
            })
        })
        .collect::<anyhow::Result<_>>()?;
    let mut seen: HashMap<Vec<u8>, usize> = HashMap::new();
    let mut order = Vec::with_capacity(table.row_count());
    let mut index = HashMap::with_capacity(table.row_count());
    for r in 0..table.row_count() {
        let mut key = Vec::new();
        if EXACT {
            for &col in &key_cols {
                let info = &table.columns[col];
                if table.rows[r].get(col).is_none()
                    || !append_exact_field(table.get(r, col), &info.data_type, &mut key)
                {
                    let row = r + 1;
                    let name = &info.name;
                    anyhow::bail!(
                        "{} {label}:{row}: {name:?}",
                        merge_t("merge_priority.invalid_identity")
                    );
                }
            }
        } else if key_cols.is_empty() {
            key.extend_from_slice(&r.to_le_bytes());
        } else {
            for (&col, &numbers) in key_cols.iter().zip(key_numbers) {
                let text = table
                    .get(r, col)
                    .map_or_else(String::new, |v| compare_text(v, numbers));
                append_field(&text, |bytes| key.extend_from_slice(bytes));
            }
            // Same-width occurrence suffix: equal keys still pair in their
            // original order, without inserting a delimiter into cell text.
            let nth = seen.entry(key.clone()).or_insert(0);
            key.extend_from_slice(&nth.to_le_bytes());
            *nth += 1;
        }
        if let Some(first) = index.insert(key.clone(), r)
            && EXACT
        {
            let (first, row) = (first + 1, r + 1);
            anyhow::bail!(
                "{} {label}:{first},{row}",
                merge_t("merge_priority.invalid_identity")
            );
        }
        order.push(key);
    }
    Ok(KeyedRows { order, index })
}

fn append_exact_field(cell: Option<&CellValue>, declared: &str, key: &mut Vec<u8>) -> bool {
    if declared == "UInt64" {
        // Readers may store values above i64::MAX as digits. Never accept
        // a negative (possibly wrapped), rounded or noncanonical value.
        let number = match cell {
            Some(CellValue::Int(value)) => u64::try_from(*value).ok(),
            Some(CellValue::String(text))
                if text.bytes().all(|b| b.is_ascii_digit())
                    && !(text.len() > 1 && text.starts_with('0')) =>
            {
                text.parse().ok()
            }
            _ => None,
        };
        let Some(number) = number else { return false };
        key.push(b'u');
        key.extend_from_slice(&number.to_le_bytes());
        return true;
    }

    match cell {
        Some(CellValue::String(text)) if !text.trim().is_empty() => {
            key.push(b's');
            append_field(text, |bytes| key.extend_from_slice(bytes));
        }
        Some(CellValue::Int(value)) => {
            key.push(b'i');
            key.extend_from_slice(&value.to_le_bytes());
        }
        Some(CellValue::Bool(value)) => {
            key.extend_from_slice(&[b'b', u8::from(*value)]);
        }
        _ => return false,
    }
    true
}
