//! Exact evidence inside a delimited address cell. A list is not a contact
//! address or an identity; its whole, unchanged cell remains the witness.
use super::{MAX_QUERY_CHARS, loaded::MAX_CELL_BYTES};

pub(super) fn looks_like_list(value: &str) -> bool {
    value.contains([',', ';'])
}

fn delimiters_sql(value: &str) -> String {
    format!("(contains({value}, ',') OR contains({value}, ';'))")
}

pub(super) fn over_limit(value: &str) -> bool {
    value.len() > MAX_CELL_BYTES && looks_like_list(value)
}

// Bound the raw cell so every projected reader can retain its original proof.
// Keep the full eligible list in a hit so a clipped prefix can never be
// confused with a standalone contact address.
pub(super) fn candidate_sql(value: &str) -> String {
    let delimiters = delimiters_sql(value);
    format!("CASE WHEN {delimiters} THEN strlen({value}) <= {MAX_CELL_BYTES} ELSE FALSE END")
}

pub(super) fn over_limit_sql(value: &str) -> String {
    let delimiters = delimiters_sql(value);
    format!("CASE WHEN strlen({value}) > {MAX_CELL_BYTES} THEN {delimiters} ELSE FALSE END")
}

pub(super) fn visible_sql(value: &str) -> String {
    let list = candidate_sql(value);
    format!("CASE WHEN {list} THEN trim({value}) ELSE left(trim({value}), {MAX_QUERY_CHARS}) END")
}

pub(super) fn keys_sql(value: &str) -> String {
    // All members must be bare addresses. Don't extract substrings from notes
    // or interpret display names, quoted addresses, headers or URLs as lists.
    const ATOM: &str = r"[\p{L}\p{M}\p{N}!#$%&''*+/=?^_`{|}~-]+";
    const DNS_LABEL: &str = r"[\p{L}\p{N}]([\p{L}\p{M}\p{N}-]{0,61}[\p{L}\p{M}\p{N}])?";
    let bare = format!(r"{ATOM}(\.{ATOM})*@{DNS_LABEL}(\.{DNS_LABEL})+");
    // Match the whole list with one constant pattern. A regular expression
    // inside list_transform was compiled repeatedly on the full scan, even
    // with very few list cells. Zs is the set DuckDB trim removes.
    let spaces = r"\p{Zs}*";
    let whole = format!("{spaces}{bare}{spaces}([,;]{spaces}{bare}{spaces})+");
    let items = format!("string_split(replace({value}, ';', ','), ',')");
    let possible = candidate_sql(value);
    format!(
        "CASE WHEN {possible} THEN
           CASE WHEN regexp_full_match({value}, '{whole}') THEN
             CASE WHEN list_bool_and(list_transform({items}, lambda part: strlen(trim(part)) <= 254))
               THEN list_distinct(list_transform({items}, lambda part: encode(lower(trim(part)))))
               ELSE []::BLOB[] END
             ELSE []::BLOB[] END
         ELSE []::BLOB[] END"
    )
}
