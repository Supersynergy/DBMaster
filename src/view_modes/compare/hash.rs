//! Row hashing for the Compare view's RowHashDiff mode.
//!
//! Stable across runs (BLAKE3 has no per-process state) so two Octa sessions
//! comparing the same files always produce the same digests. The hash sees
//! only the *string representation* of cells via `dbmaster::data::compare_text`, so
//! comparison is cross-format: a CSV row and a Parquet row containing the
//! same logical values hash identically.

use dbmaster::data::{CellValue, DataTable};

// Only the field boundaries: what a cell compares as is `compare_text`.
#[allow(dead_code)]
#[path = "../../data/row_key_encoding.rs"]
mod row_key_encoding;
use row_key_encoding::append_field;

/// Hash the selected columns of one row into a 32-byte BLAKE3 digest.
/// `cols.is_empty()` means "hash every column" - the typical default until
/// the user picks specific columns in the UI.
///
/// Column ordering matters: hashing `(a=1, b=2)` produces a different digest
/// from `(b=2, a=1)`. Callers that need order-insensitive comparison should
/// pre-sort `cols` consistently between left and right. `numbers` says, in
/// the order hashed, which columns are number columns on both sides.
pub fn hash_row(table: &DataTable, row_idx: usize, cols: &[usize], numbers: &[bool]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    // Each field carries its own length, so two different column splits never
    // join to the same byte sequence.
    let mut append = |at: usize, col: usize| {
        let number = numbers.get(at) == Some(&true);
        let text = table
            .get(row_idx, col)
            .map_or_else(String::new, |v| dbmaster::data::compare_text(v, number));
        append_field(&text, |chunk| {
            hasher.update(chunk);
        });
    };
    if cols.is_empty() {
        (0..table.col_count()).for_each(|col| append(col, col));
    } else {
        for (at, &col) in cols.iter().enumerate() {
            append(at, col);
        }
    }
    *hasher.finalize().as_bytes()
}

/// Format a 32-byte digest as a short hex preview (first 8 bytes = 16 hex
/// chars). Used in the diff result UI so users can spot identical hashes at
/// a glance without scrolling through 64 characters.
pub fn short_hex(digest: &[u8; 32]) -> String {
    let mut s = String::with_capacity(16);
    for b in &digest[..8] {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

#[cfg(test)]
#[path = "hash_tests.rs"]
mod tests;
