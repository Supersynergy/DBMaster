//! An exact domain is an organisational filter, not an email identity proof.

pub(super) fn valid(value: &str) -> bool {
    if value.len() > 253 || !value.contains('.') {
        return false;
    }
    value.split('.').all(|label| {
        let bytes = label.as_bytes();
        (1..=63).contains(&bytes.len())
            && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
            && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
            && bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
    })
}

/// A necessary prefilter only. The SQL matcher still rejects a malformed or
/// multiple-address cell, and rechecks the domain in binary collation.
pub(super) fn maybe_matches(raw: &str, domain: &str) -> bool {
    raw.trim_matches(super::loaded::email_space)
        .rsplit_once('@')
        .is_some_and(|(_, suffix)| suffix.eq_ignore_ascii_case(domain))
}

pub(super) fn sql_predicate(value: &str) -> String {
    // One unquoted mailbox. Dot-separated atoms cannot be empty; retain
    // Unicode letters, marks and digits, but not invisible separators.
    format!(
        r#"CASE WHEN ends_with(lower(trim({value})) COLLATE "binary", '@' || lower($1))
        THEN regexp_full_match(trim({value}), '[\p{{L}}\p{{M}}\p{{N}}!#$%&''*+/=?^_`{{|}}~-]+(\.[\p{{L}}\p{{M}}\p{{N}}!#$%&''*+/=?^_`{{|}}~-]+)*@[A-Za-z0-9.-]+')
        ELSE FALSE END"#
    )
}

#[cfg(test)]
#[path = "email_domain_tests.rs"]
mod tests;
