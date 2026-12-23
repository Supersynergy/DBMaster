use std::collections::{HashMap, HashSet};

use anyhow::{Result, bail, ensure};
use dbmaster::data::{CellValue, DataTable};

const MAX_PATHS: usize = 128;
const MAX_HOPS: usize = 8;
const MAX_VISITS: usize = 8_000_000;
const MAX_PROFILE_ROWS: usize = 100_000;
const MAX_PROFILE_CELLS: usize = 1_000_000;
const MAX_PROFILE_TEXT: usize = 16 * 1024 * 1024;

pub(super) struct Hop<'a> {
    pub(super) from: &'a DataTable,
    pub(super) to: &'a DataTable,
    pub(super) pairs: &'a [(usize, usize)],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Profile {
    Measured { kind: Cardinality, keys: usize },
    NoMatches,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Cardinality {
    OneToOne,
    OneToMany,
    ManyToOne,
    ManyToMany,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum IssueKind {
    NoMatch,
    Blank,
    Invalid,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct IssueRows {
    no_match: Vec<usize>,
    blank: Vec<usize>,
    invalid: Vec<usize>,
}

impl IssueRows {
    pub(super) fn rows(&self, kind: IssueKind) -> &[usize] {
        match kind {
            IssueKind::NoMatch => &self.no_match,
            IssueKind::Blank => &self.blank,
            IssueKind::Invalid => &self.invalid,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Report {
    pub(super) stages: Vec<Stage>,
    pub(super) capped: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Stage {
    pub(super) paths: Vec<Vec<usize>>,
    pub(super) matches: usize,
    pub(super) missing: usize,
    pub(super) blank: usize,
    pub(super) invalid: usize,
}

#[derive(PartialEq, Eq, Hash)]
enum KeyPart<'a> {
    Int(i64),
    Text(&'a str),
    Bool(bool),
}

enum KeyStatus {
    Valid,
    Blank,
    Invalid,
}

#[derive(Default)]
struct Witnesses {
    count: usize,
    rows: Vec<usize>,
}

/// Read the effective value, but an edit cannot repair a structurally absent cell.
fn read_key<'a>(
    table: &'a DataTable,
    row: usize,
    columns: impl Iterator<Item = usize>,
    key: &mut Vec<KeyPart<'a>>,
) -> KeyStatus {
    read_key_bounded(table, row, columns, key, None).expect("no text budget")
}

fn read_key_bounded<'a>(
    table: &'a DataTable,
    row: usize,
    columns: impl Iterator<Item = usize>,
    key: &mut Vec<KeyPart<'a>>,
    mut bytes_left: Option<&mut usize>,
) -> Option<KeyStatus> {
    key.clear();
    let mut blank = false;
    for column in columns {
        if table.rows[row].get(column).is_none() {
            return Some(KeyStatus::Invalid);
        }
        match table.get(row, column) {
            Some(CellValue::Int(value)) => key.push(KeyPart::Int(*value)),
            Some(CellValue::Bool(value)) => key.push(KeyPart::Bool(*value)),
            Some(CellValue::String(value)) => {
                if let Some(remaining) = bytes_left.as_deref_mut() {
                    *remaining = remaining.checked_sub(value.len())?;
                }
                if value.trim().is_empty() {
                    blank = true;
                } else {
                    key.push(KeyPart::Text(value));
                }
            }
            Some(CellValue::Null) => blank = true,
            _ => return Some(KeyStatus::Invalid),
        }
    }
    Some(if blank {
        KeyStatus::Blank
    } else {
        KeyStatus::Valid
    })
}

fn validate(start: usize, hops: &[Hop<'_>]) -> Result<()> {
    ensure!(
        hops.len() <= MAX_HOPS,
        "A table trail can have at most {MAX_HOPS} hops"
    );
    if let Some(first) = hops.first() {
        ensure!(
            start < first.from.row_count(),
            "Table trail start row is out of bounds"
        );
    }
    for (i, hop) in hops.iter().enumerate() {
        ensure!(
            [hop.from, hop.to]
                .iter()
                .all(|table| !table.is_partial() && table.row_offset == 0),
            "Table trail hop {} requires complete tables",
            i + 1
        );
        ensure!(
            i == 0 || std::ptr::eq(hops[i - 1].to, hop.from),
            "Table trail hop {} does not continue from the preceding table",
            i + 1
        );
        ensure!(
            !hop.pairs.is_empty(),
            "Table trail hop {} has no key columns",
            i + 1
        );
        let mut from = HashSet::new();
        let mut to = HashSet::new();
        for &(left, right) in hop.pairs {
            ensure!(
                left < hop.from.col_count() && right < hop.to.col_count(),
                "Table trail hop {} has an out-of-bounds key column",
                i + 1
            );
            ensure!(
                from.insert(left) && to.insert(right),
                "Table trail hop {} repeats a key column",
                i + 1
            );
        }
    }
    Ok(())
}

/// Measure the exact multiplicity of distinct, nonblank tuples present on both
/// sides. Duplicates of unmatched values do not count. The profile is either
/// complete or unavailable: nothing is inferred from sampling or bad keys.
/// Caps are per hop and cover both sides combined; the caller can share its
/// remaining cell budget across hops. Only attempted key cells are charged.
pub(super) fn profile(hop: &Hop<'_>, cells_left: &mut usize) -> Profile {
    if !can_scan(hop, *cells_left) {
        return Profile::Unavailable;
    }

    // Keep only left tuples, tracking whether each is repeated on the left
    // and whether it has already been matched on the right. Strings are borrowed.
    let mut counts = HashMap::<Vec<KeyPart<'_>>, (bool, bool)>::new();
    let mut key = Vec::new();
    let mut text_left = MAX_PROFILE_TEXT;
    for row in 0..hop.from.row_count() {
        let cols = hop
            .pairs
            .iter()
            .map(|&(i, _)| i)
            .inspect(|_| *cells_left -= 1);
        match read_key_bounded(hop.from, row, cols, &mut key, Some(&mut text_left)) {
            Some(KeyStatus::Valid) => {
                if let Some((repeated, _)) = counts.get_mut(key.as_slice()) {
                    *repeated = true;
                } else {
                    counts.insert(std::mem::take(&mut key), (false, false));
                }
            }
            Some(KeyStatus::Blank) => {}
            Some(KeyStatus::Invalid) | None => return Profile::Unavailable,
        }
    }

    let mut keys = 0;
    let mut left_many = false;
    let mut right_many = false;
    for row in 0..hop.to.row_count() {
        let cols = hop
            .pairs
            .iter()
            .map(|&(_, j)| j)
            .inspect(|_| *cells_left -= 1);
        match read_key_bounded(hop.to, row, cols, &mut key, Some(&mut text_left)) {
            Some(KeyStatus::Valid) => {
                if let Some((repeated, seen)) = counts.get_mut(key.as_slice()) {
                    left_many |= *repeated;
                    if *seen {
                        right_many = true;
                    } else {
                        keys += 1;
                        *seen = true;
                    }
                }
            }
            Some(KeyStatus::Blank) => {}
            Some(KeyStatus::Invalid) | None => return Profile::Unavailable,
        }
    }

    if keys == 0 {
        return Profile::NoMatches;
    }
    let kind = match (left_many, right_many) {
        (false, false) => Cardinality::OneToOne,
        (false, true) => Cardinality::OneToMany,
        (true, false) => Cardinality::ManyToOne,
        (true, true) => Cardinality::ManyToMany,
    };
    Profile::Measured { kind, keys }
}

fn can_scan(hop: &Hop<'_>, cells_left: usize) -> bool {
    let Some(rows) = hop.from.row_count().checked_add(hop.to.row_count()) else {
        return false;
    };
    let width = hop.pairs.len();
    if rows > MAX_PROFILE_ROWS
        || width > MAX_PROFILE_CELLS
        || rows.saturating_mul(width) > MAX_PROFILE_CELLS.min(cells_left)
        || [hop.from, hop.to]
            .iter()
            .any(|table| table.is_partial() || table.row_offset != 0)
    {
        return false;
    }

    let mut left = HashSet::new();
    let mut right = HashSet::new();
    width != 0
        && hop.pairs.iter().all(|&(i, j)| {
            i < hop.from.col_count() && j < hop.to.col_count() && left.insert(i) && right.insert(j)
        })
}

/// Report every invalid, blank or unmatched source row, in ascending source
/// order for each category. A budget failure aborts both sides, not just the
/// current row. A malformed row is invalid even if another key cell is blank.
pub(super) fn unassigned(hop: &Hop<'_>) -> Option<[IssueRows; 2]> {
    if !can_scan(hop, MAX_PROFILE_CELLS) {
        return None;
    }

    let [mut left, mut right] = [IssueRows::default(), IssueRows::default()];
    let mut keys = HashMap::<Vec<KeyPart<'_>>, usize>::new();
    let mut matched = Vec::new();
    let mut left_valid = Vec::new();
    let mut key = Vec::new();
    let mut text_left = MAX_PROFILE_TEXT;

    for row in 0..hop.from.row_count() {
        let cols = hop.pairs.iter().map(|&(i, _)| i);
        match read_key_bounded(hop.from, row, cols, &mut key, Some(&mut text_left))? {
            KeyStatus::Valid => {
                let index = if let Some(&known) = keys.get(key.as_slice()) {
                    known
                } else {
                    let index = matched.len();
                    matched.push(false);
                    keys.insert(std::mem::take(&mut key), index);
                    index
                };
                left_valid.push((row, index));
            }
            KeyStatus::Blank => left.blank.push(row),
            KeyStatus::Invalid => left.invalid.push(row),
        }
    }

    for row in 0..hop.to.row_count() {
        let cols = hop.pairs.iter().map(|&(_, j)| j);
        match read_key_bounded(hop.to, row, cols, &mut key, Some(&mut text_left))? {
            KeyStatus::Valid => {
                if let Some(&index) = keys.get(key.as_slice()) {
                    matched[index] = true;
                } else {
                    right.no_match.push(row);
                }
            }
            KeyStatus::Blank => right.blank.push(row),
            KeyStatus::Invalid => right.invalid.push(row),
        }
    }

    left.no_match = left_valid
        .into_iter()
        .filter_map(|(row, index)| (!matched[index]).then_some(row))
        .collect();
    Some([left, right])
}

pub(super) fn evaluate(start: usize, hops: &[Hop<'_>]) -> Result<Report> {
    validate(start, hops)?;
    let mut report = Report {
        stages: Vec::with_capacity(hops.len()),
        capped: false,
    };
    let initial = [vec![start]];
    let mut visits_left = MAX_VISITS;
    for (i, hop) in hops.iter().enumerate() {
        let frontier = report
            .stages
            .last()
            .map_or(initial.as_slice(), |stage| stage.paths.as_slice());
        let Some(remaining) = visits_left.checked_sub(frontier.len() + hop.to.row_count()) else {
            report.capped = true;
            break;
        };
        visits_left = remaining;
        let stage = evaluate_stage(hop, frontier, i + 1)?;
        report.capped = stage.matches > MAX_PATHS;
        report.stages.push(stage);
        if report.capped {
            break;
        }
    }
    Ok(report)
}

fn evaluate_stage(hop: &Hop<'_>, frontier: &[Vec<usize>], step: usize) -> Result<Stage> {
    let mut stage = Stage {
        paths: Vec::new(),
        matches: 0,
        missing: 0,
        blank: 0,
        invalid: 0,
    };
    let mut sought = HashMap::<Vec<KeyPart<'_>>, usize>::new();
    let mut witnesses = Vec::<Witnesses>::new();
    let mut input_keys = Vec::with_capacity(frontier.len());
    for path in frontier {
        let mut key = Vec::with_capacity(hop.pairs.len());
        let last = path[path.len() - 1];
        let index = match read_key(
            hop.from,
            last,
            hop.pairs.iter().map(|&(left, _)| left),
            &mut key,
        ) {
            KeyStatus::Valid => Some(*sought.entry(key).or_insert_with(|| {
                witnesses.push(Witnesses::default());
                witnesses.len() - 1
            })),
            KeyStatus::Blank => {
                stage.blank += 1;
                None
            }
            KeyStatus::Invalid => {
                stage.invalid += 1;
                None
            }
        };
        input_keys.push(index);
    }
    // Scan all selected target columns, including rows that cannot match:
    // an invalid target key precludes even an otherwise empty result.
    let mut key = Vec::with_capacity(hop.pairs.len());
    for row in 0..hop.to.row_count() {
        match read_key(
            hop.to,
            row,
            hop.pairs.iter().map(|&(_, right)| right),
            &mut key,
        ) {
            KeyStatus::Valid => {
                if let Some(&index) = sought.get(key.as_slice()) {
                    let found = &mut witnesses[index];
                    found.count += 1;
                    if found.rows.len() < MAX_PATHS {
                        found.rows.push(row);
                    }
                }
            }
            KeyStatus::Blank => {}
            KeyStatus::Invalid => bail!(
                "Table trail hop {step} has an unsupported or missing target key at row {}",
                row + 1
            ),
        }
    }
    for (path, index) in frontier.iter().zip(input_keys) {
        if let Some(index) = index {
            let found = &witnesses[index];
            stage.missing += usize::from(found.count == 0);
            stage.matches += found.count;
            for &row in found.rows.iter().take(MAX_PATHS - stage.paths.len()) {
                let mut next = path.clone();
                next.push(row);
                stage.paths.push(next);
            }
        }
    }
    Ok(stage)
}

#[cfg(test)]
#[path = "trail_eval_tests.rs"]
mod tests;
