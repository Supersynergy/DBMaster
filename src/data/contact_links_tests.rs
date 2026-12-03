use super::*;

fn one(text: &str, col: &str) -> Option<String> {
    cell_links(&CellValue::String(text.into()), col)
        .direct()
        .map(|a| a.uri.clone())
}

#[test]
fn lead_contacts_distinguish_addresses_phones_and_identifiers() {
    assert_eq!(
        one("sales+de@example.org", "email").as_deref(),
        Some("mailto:sales+de@example.org")
    );
    assert_eq!(
        one("MAILTO:o'neil@example.org", "contact").as_deref(),
        Some("mailto:o%27neil@example.org")
    );
    assert_eq!(
        one("+49 89 307493-0", "Telefon").as_deref(),
        Some("tel:+49893074930")
    );
    assert_eq!(
        one("+49 (0)89 12345", "Kontakt Telefon").as_deref(),
        Some("tel:+498912345")
    );
    assert_eq!(
        one("089 309 07 70", "phone").as_deref(),
        Some("tel:0893090770")
    );
    assert_eq!(
        one("TeL:+49123456789", "any").as_deref(),
        Some("tel:+49123456789")
    );
    assert_eq!(one("49123456789", "lead_id"), None);
    assert_eq!(one("49123456789", "phone_id"), None);
    assert!(
        cell_links(&CellValue::Int(49123456789), "telefon")
            .items
            .is_empty()
    );
}

#[test]
fn lead_contact_uris_reject_headers_and_ambiguous_numbers() {
    for text in [
        "mailto:a@b.de?bcc=c@d.de",
        "a%0A@b.de",
        "a@b.de,c@d.de",
        "A <a@b.de>",
        "a@b.de\nb@b.de",
        "\ta@b.de\nignore",
        "a&x@b.de",
        "javascript:hi",
        "file:///tmp/a",
    ] {
        assert!(one(text, "email").is_none(), "{text}");
    }
    for text in [
        "+49\n12345678",
        "tel:+49123456789;ext=42",
        "tel:123456,789",
        "089 / 123456",
        "2026-11-30",
        "phone:+4912345",
        "+49 (1234",
        "++4912345",
    ] {
        assert!(one(text, "telefon").is_none(), "{text}");
    }
}

#[test]
fn lead_contact_arrays_offer_specific_targets_without_selecting_one() {
    let value = CellValue::Nested(r#"["+49 89 12345","089 56349","08956349",50,null]"#.into());
    let choices = cell_links(&value, "phones_found");
    assert_eq!(
        choices
            .items
            .iter()
            .map(|i| i.uri.as_str())
            .collect::<Vec<_>>(),
        ["tel:+498912345", "tel:08956349"]
    );
    assert_eq!(choices.direct(), None);
    assert!(cell_links(&value, "invoice_id").items.is_empty());
    let email = cell_links(
        &CellValue::String(r#"["a@example.org","invalid"]"#.into()),
        "all_emails",
    );
    assert_eq!(email.items.len(), 1);
    assert!(email.direct().is_none());
    for value in [
        CellValue::Nested(r#""+49 89 12345""#.into()),
        CellValue::String(r#""+49 89 12345""#.into()),
    ] {
        let scalar = cell_links(&value, "phone");
        assert_eq!(scalar.direct().unwrap().uri, "tel:+498912345");
    }
}

#[test]
fn lead_row_links_deduplicate_known_channels_without_reading_other_rows_or_notes() {
    use crate::data::{ColumnInfo, DataTable};
    let cols = [
        "lead_id",
        "email",
        "emails_found",
        "Telefon",
        "phones_found",
        "website",
        "final_url",
        "notes",
        "phone_notes",
        "email_notes",
        "maps_url",
    ];
    let table = DataTable {
        columns: cols
            .into_iter()
            .map(|name| ColumnInfo {
                name: name.into(),
                data_type: "Utf8".into(),
            })
            .collect(),
        rows: vec![
            vec![CellValue::String("other@example.org".into()); cols.len()],
            [
                "004989666666",
                "hello@example.org",
                "[\"hello@EXAMPLE.ORG\",\"sales@example.org\"]",
                "089 123456",
                "[\"089123456\"]",
                "example.org",
                "https://example.org",
                "never-use@example.org",
                "123456",
                "never-use@example.org",
                "https://name:secret@example.org/path",
            ]
            .into_iter()
            .map(|s| CellValue::String(s.into()))
            .collect(),
        ],
        ..DataTable::empty()
    };
    let links = row_links(&table, 1);
    assert_eq!(
        links
            .iter()
            .map(|e| (e.column, e.target.uri()))
            .collect::<Vec<_>>(),
        [
            ("email", "mailto:hello@example.org"),
            ("emails_found", "mailto:sales@example.org"),
            ("Telefon", "tel:089123456"),
            ("website", "https://example.org"),
        ]
    );
    assert!(row_links(&table, 2).is_empty());
}
