//! Read-only comparison against the last values written by a related formula.

use anyhow::{Context, Result, ensure};
use dbmaster::data::{CellValue, DataTable};

use super::{hash_bytes, hash_cell, hash_len, selected};

const SAMPLES_PER_KIND: usize = 4;
type Digest = [u8; 32];

#[derive(Debug, Clone)]
pub(crate) struct Baseline {
    keys: Digest,
    pairs: Vec<Digest>,
}

#[derive(Debug)]
pub(crate) struct Diff {
    pub(crate) before: Digest,
    pub(crate) changed: usize,
    pub(crate) protected: usize,
    pub(crate) unchanged: usize,
    pub(crate) samples: Vec<Sample>,
    pub(crate) rows: Option<Vec<usize>>,
}

#[derive(Debug)]
pub(crate) struct Sample {
    pub(crate) row: usize,
    pub(crate) old_value: CellValue,
    pub(crate) old_status: CellValue,
    pub(crate) new_value: CellValue,
    pub(crate) new_status: String,
    pub(crate) protected: bool,
}

impl Baseline {
    pub(crate) fn capture(
        table: &DataTable,
        key: usize,
        answers: &[(CellValue, &str)],
    ) -> Result<Self> {
        Ok(Self {
            keys: key_digest(table, key, answers.len())?,
            pairs: answers
                .iter()
                .map(|(value, status)| pair_digest(value, Ok(status)))
                .collect(),
        })
    }

    pub(crate) fn len(&self) -> usize {
        self.pairs.len()
    }

    pub(crate) fn matches_keys(&self, table: &DataTable, key: usize) -> Result<bool> {
        Ok(self.keys == key_digest(table, key, self.len())?)
    }

    /// Did this exact output/status pair survive since the checked write?
    pub(crate) fn confirms_row(&self, table: &DataTable, output: [usize; 2], row: usize) -> bool {
        let Some(old) = self.pairs.get(row) else {
            return false;
        };
        let (Some(value), Some(CellValue::String(status))) =
            (table.get(row, output[0]), table.get(row, output[1]))
        else {
            return false;
        };
        pair_digest(value, Ok(status)) == *old
    }

    pub(crate) fn compare(
        &self,
        table: &DataTable,
        key: usize,
        output: [usize; 2],
        answers: &[(CellValue, &str)],
        materialize: bool,
    ) -> Result<Diff> {
        ensure!(self.len() == answers.len(), "Source row count changed");
        ensure!(
            self.keys == key_digest(table, key, answers.len())?,
            "Source key column or row order changed"
        );
        let [value_col, status_col] = output;
        ensure!(
            key != value_col && key != status_col && value_col != status_col,
            "Source key, output value and status columns must be distinct"
        );

        let mut before = blake3::Hasher::new();
        before.update(b"octa.related-refresh.before.v1");
        hash_len(&mut before, self.len());
        for index in output {
            hash_len(&mut before, index);
            hash_column(&mut before, table, index)?;
        }

        let mut diff = Diff {
            before: [0; 32],
            changed: 0,
            protected: 0,
            unchanged: 0,
            samples: Vec::new(),
            rows: materialize.then(Vec::new),
        };
        for (row, ((new_value, new_status), baseline)) in
            answers.iter().zip(&self.pairs).enumerate()
        {
            let old_value = selected(table, row, value_col)?;
            let old_status = selected(table, row, status_col)?;
            let current = pair_digest(
                old_value,
                match old_status {
                    CellValue::String(status) => Ok(status),
                    other => Err(other),
                },
            );
            before.update(&current);

            let protected = current != *baseline;
            let count = if protected {
                &mut diff.protected
            } else if current == pair_digest(new_value, Ok(new_status)) {
                diff.unchanged += 1;
                continue;
            } else {
                if let Some(rows) = &mut diff.rows {
                    rows.push(row);
                }
                &mut diff.changed
            };
            if *count < SAMPLES_PER_KIND {
                diff.samples.push(Sample {
                    row,
                    old_value: old_value.clone(),
                    old_status: old_status.clone(),
                    new_value: new_value.clone(),
                    new_status: (*new_status).to_owned(),
                    protected,
                });
            }
            *count += 1;
        }
        diff.before = *before.finalize().as_bytes();
        Ok(diff)
    }

    /// Advance only rows actually written. Use the rows from the confirmed
    /// materialized comparison and the same full, table-ordered answer slice.
    pub(crate) fn accept(&mut self, rows: &[usize], answers: &[(CellValue, &str)]) {
        for &row in rows {
            let (value, status) = &answers[row];
            self.pairs[row] = pair_digest(value, Ok(status));
        }
    }
}

fn key_digest(table: &DataTable, key: usize, len: usize) -> Result<Digest> {
    ensure!(
        !table.is_partial() && table.row_offset == 0,
        "Load all rows before using this tab"
    );
    ensure!(table.row_count() == len, "Source row count changed");
    let mut digest = blake3::Hasher::new();
    digest.update(b"octa.related-refresh.keys.v2");
    hash_len(&mut digest, len);
    // The relationship's column proof establishes the original key, even
    // after a move or rename. Verify its typed, ordered values separately.
    // The full apply preview still binds the current column labels.
    let key_type = &table
        .columns
        .get(key)
        .context("Selected column no longer exists")?
        .data_type;
    hash_bytes(&mut digest, key_type.as_bytes());
    for row in 0..len {
        hash_cell(&mut digest, selected(table, row, key)?);
    }
    Ok(*digest.finalize().as_bytes())
}

fn hash_column(digest: &mut blake3::Hasher, table: &DataTable, index: usize) -> Result<()> {
    let column = table
        .columns
        .get(index)
        .context("Selected column no longer exists")?;
    hash_bytes(digest, column.name.as_bytes());
    hash_bytes(digest, column.data_type.as_bytes());
    Ok(())
}

pub(crate) fn same_answer(expected: (&CellValue, &str), observed: (&CellValue, &str)) -> bool {
    pair_digest(expected.0, Ok(expected.1)) == pair_digest(observed.0, Ok(observed.1))
}

fn pair_digest(value: &CellValue, status: Result<&str, &CellValue>) -> Digest {
    let mut digest = blake3::Hasher::new();
    hash_cell(&mut digest, value);
    match status {
        Ok(status) => {
            digest.update(&[0]);
            hash_bytes(&mut digest, status.as_bytes());
        }
        Err(other) => {
            digest.update(&[1]);
            hash_cell(&mut digest, other);
        }
    }
    *digest.finalize().as_bytes()
}
