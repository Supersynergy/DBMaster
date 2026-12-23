//! Safe, whole-cell contact actions. Contacts are never auto-opened or
//! rewritten. Phone-like digits are not enough without a field or scheme.
use super::CellValue;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Email,
    Phone,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Link {
    pub(crate) label: String,
    pub(crate) uri: String,
    kind: Kind,
}

impl Link {
    pub(crate) fn action_label(&self) -> String {
        let key = match self.kind {
            Kind::Email => "fake_kind.email",
            Kind::Phone => "fake_kind.phone",
        };
        format!("{}: {}", crate::i18n::t(key), self.label)
    }
}

#[derive(Default)]
pub(crate) struct Links {
    pub(crate) items: Vec<Link>,
    list: bool,
}

impl Links {
    pub(crate) fn direct(&self) -> Option<&Link> {
        (!self.list).then(|| self.items.first()).flatten()
    }
}

fn column_kind(column: &str) -> Option<Kind> {
    let lower = column.trim().to_ascii_lowercase();
    let mut words = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty());
    let known = |s| match s {
        "email" | "emails" | "mail" | "mailadresse" | "emailadresse" => Some(Kind::Email),
        "tel" | "telephone" | "telefon" | "telefonnummer" | "phone" | "phones" | "mobile"
        | "mobil" | "handy" | "rufnummer" => Some(Kind::Phone),
        _ => None,
    };
    let first = words.next()?;
    let first = if first == "e" && words.clone().next() == Some("mail") {
        words.next()?
    } else {
        first
    };
    if words.clone().any(|s| {
        matches!(
            s,
            "id" | "code" | "status" | "source" | "hash" | "count" | "anzahl"
        )
    }) {
        return None;
    }
    known(first).or_else(|| words.find_map(known))
}

fn strip_scheme<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len())
        .filter(|p| p.eq_ignore_ascii_case(prefix))?;
    s.get(prefix.len()..)
}

fn email(text: &str) -> Option<Link> {
    // Intentionally no headers, comments, multiple recipients or URI escapes.
    // The local part is ASCII dot-atom with common mailbox characters; the
    // domain can use punycode. Precise international mailbox support can be
    // added separately without widening the accepted URI scheme.
    let address = strip_scheme(text, "mailto:").unwrap_or(text);
    let (local, host) = address.split_once('@')?;
    if address.len() > 254
        || local.is_empty()
        || local.len() > 64
        || local.starts_with('.')
        || local.ends_with('.')
        || local.contains("..")
        || !local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-'".contains(&b))
        || !host
            .rsplit_once('.')
            .is_some_and(|(_, tld)| tld.len() >= 2 && tld.bytes().any(|b| b.is_ascii_alphabetic()))
        || !host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return None;
    }
    let local = local.replace('\'', "%27");
    Some(Link {
        label: address.to_owned(),
        uri: format!("mailto:{local}@{}", host.to_ascii_lowercase()),
        kind: Kind::Email,
    })
}

fn phone(text: &str, column: Option<Kind>) -> Option<Link> {
    let value = match strip_scheme(text, "tel:") {
        Some(number) => number,
        None if column == Some(Kind::Phone) => text,
        _ => return None,
    };
    if value.len() > 128 || value.chars().any(char::is_control) {
        return None;
    }
    let parts: Vec<_> = value.trim().split('-').collect();
    if let [year, month, day] = parts.as_slice()
        && year.len() == 4
        && month.len() == 2
        && day.len() == 2
        && parts.iter().all(|p| p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let mut number = String::new();
    let mut parenthesis = false;
    let mut group_digits = 0;
    let mut chars = value.trim().chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '+' if number.is_empty() => number.push('+'),
            '0'..='9' => {
                number.push(ch);
                if parenthesis {
                    group_digits += 1;
                }
            }
            '(' if !parenthesis => {
                // A German international number sometimes prints its optional
                // national trunk prefix. Do not apply this rule to other countries.
                if number == "+49" && chars.clone().take(2).eq(['0', ')']) {
                    chars.next();
                    chars.next();
                } else {
                    parenthesis = true;
                    group_digits = 0;
                }
            }
            ')' if parenthesis && group_digits > 0 => parenthesis = false,
            ' ' | '\u{a0}' | '\u{202f}' | '-' => {}
            _ => return None,
        }
    }
    let digits = number.strip_prefix('+').unwrap_or(&number);
    if parenthesis
        || !(5..=15).contains(&digits.len())
        || (number.starts_with('+') && digits.starts_with('0'))
    {
        return None;
    }
    Some(Link {
        label: value.trim().to_owned(),
        uri: format!("tel:{number}"),
        kind: Kind::Phone,
    })
}

fn parse(text: &str, column: Option<Kind>) -> Option<Link> {
    let text = text.trim();
    email(text).or_else(|| phone(text, column))
}

pub(crate) fn cell_links(cell: &CellValue, column: &str) -> Links {
    const MAX_BYTES: usize = 8192;
    let text = match cell {
        CellValue::String(text) | CellValue::Nested(text) => text,
        _ => return Links::default(),
    };
    if text.len() > MAX_BYTES {
        return Links::default();
    }
    let text = text.trim();
    let json = text.starts_with(['[', '"']);
    let is_tel = strip_scheme(text, "tel:").is_some();
    let looks_numeric = text.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '('));
    // Most cells are ordinary text. Keep the visible grid's fast path cheap.
    if !json && !is_tel && !looks_numeric && !text.contains('@') {
        return Links::default();
    }
    let column = column_kind(column);
    if column.is_some() && json {
        let mut items = Vec::new();
        let mut add = |value: &str| {
            if let Some(item) = parse(value, column)
                && !items.iter().any(|link: &Link| link.uri == item.uri)
            {
                items.push(item);
            }
        };
        match serde_json::from_str::<serde_json::Value>(text) {
            Ok(serde_json::Value::Array(values)) => {
                for value in values.iter().filter_map(serde_json::Value::as_str) {
                    add(value);
                }
                return Links { items, list: true };
            }
            Ok(serde_json::Value::String(value)) => add(&value),
            _ => {}
        }
        return Links { items, list: false };
    }
    Links {
        items: parse(text, column).into_iter().collect(),
        list: false,
    }
}

pub(crate) enum RowTarget {
    Contact(Link),
    Website(String),
}

impl RowTarget {
    pub(crate) fn uri(&self) -> &str {
        match self {
            Self::Contact(link) => &link.uri,
            Self::Website(url) => url,
        }
    }
}

pub(crate) struct RowLink<'a> {
    pub(crate) column: &'a str,
    pub(crate) target: RowTarget,
}

fn row_contact_field(name: &str) -> bool {
    // The row menu reaches across the whole sheet. An exploratory column
    // match here would turn phone_notes, email_source and similar fields
    // into actions without the user even selecting that cell.
    matches!(
        name.to_ascii_lowercase().replace(['-', ' '], "_").as_str(),
        "email"
            | "emails"
            | "e_mail"
            | "mail"
            | "mailadresse"
            | "emailadresse"
            | "email_address"
            | "email_addresses"
            | "emails_found"
            | "all_emails"
            | "contact_email"
            | "kontakt_email"
            | "tel"
            | "telephone"
            | "telefon"
            | "telefonnummer"
            | "rufnummer"
            | "phone"
            | "phones"
            | "phone_number"
            | "phone_numbers"
            | "phones_found"
            | "all_phones"
            | "contact_phone"
            | "kontakt_telefon"
            | "mobile"
            | "mobile_phone"
            | "mobil"
            | "handy"
    )
}

fn website_field(name: &str) -> bool {
    [
        "website",
        "webseite",
        "domain",
        "homepage",
        "url",
        "final_url",
        "linkedin_url",
        "maps_url",
    ]
    .iter()
    .any(|candidate| name.eq_ignore_ascii_case(candidate))
}

/// Collect actions for one source row from known lead fields, not from
/// arbitrary notes or ids. The first occurrence supplies the tooltip's
/// provenance; duplicates carry no extra action.
pub(crate) fn row_links(table: &super::DataTable, row: usize) -> Vec<RowLink<'_>> {
    let mut seen = std::collections::HashSet::new();
    let mut items = Vec::new();
    let mut add = |column, target: RowTarget| {
        if seen.insert(target.uri().to_owned()) {
            items.push(RowLink { column, target });
        }
    };
    for (index, column) in table.columns.iter().enumerate() {
        let column = column.name.trim();
        if row_contact_field(column) {
            if let Some(cell) = table.get(row, index) {
                for link in cell_links(cell, column).items {
                    add(column, RowTarget::Contact(link));
                }
            }
        } else if website_field(column)
            && let Some(CellValue::String(value)) = table.get(row, index)
            && value.len() <= 8192
            && !value.chars().any(char::is_control)
            && let Some(url) = super::links::cell_url(value, "url")
            && url.split_once("://").is_some_and(|(_, rest)| {
                let host = rest.split(['/', '?', '#']).next().unwrap_or("");
                !host.is_empty() && !host.contains(['@', '\\'])
            })
        {
            add(column, RowTarget::Website(url));
        }
    }
    items
}

#[cfg(test)]
#[path = "contact_links_tests.rs"]
mod tests;
