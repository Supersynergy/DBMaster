//! Shared precision check for scalar XLSX export and original-workbook edits.

/// Excel must be able to keep the whole integer, both in its 15-significant-
/// digit number model and in the binary double that stores the value.
pub(super) fn exact_number(integer: i64) -> Option<f64> {
    const MAX_SIGNIFICAND: u64 = 999_999_999_999_999;
    let value = integer as f64;
    let mut significant = integer.unsigned_abs();
    if significant > MAX_SIGNIFICAND {
        while significant > MAX_SIGNIFICAND && significant.is_multiple_of(10) {
            significant /= 10;
        }
        // A cast back to i64 would saturate at i64::MAX and could make an
        // already rounded number appear to match the input.
        if significant > MAX_SIGNIFICAND || value as i128 != i128::from(integer) {
            return None;
        }
    }
    Some(value)
}

#[cfg(test)]
#[path = "xlsx_integer_tests.rs"]
mod tests;
