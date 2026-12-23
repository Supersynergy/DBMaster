//! Shared fixture and independent OOXML oracle for the CLI and MCP smoke tests.

use std::io::Read as _;
use std::path::Path;

use serde_json::{Value, json};

pub const INVOICES: &str = "Status,Due date,Amount,Reference\n\
open,2026-11-20,2000,9223372036854775807\n\
Open,2026-12-03,250,2\n\
Paid,2026-11-20,500,3\n\
Review,,10,4\n\
Open,,250,5\n\
Open,2026-11-20,0,6\n";

pub fn groups() -> Value {
    json!([
        { "colour": "red", "conditions": [
            { "column": "Status", "op": "eq", "value": "Open" },
            { "column": "Due date", "op": "not_empty" },
            { "column": "Due date", "op": "lt", "value": "2026-11-27" },
            { "column": "Amount", "op": "gt", "value": "0" }
        ] },
        { "colour": "Yellow", "combine": "or", "conditions": [
            { "column": "Status", "op": "eq", "value": "Review" },
            { "column": "Amount", "op": "gt", "value": "1000" }
        ] }
    ])
}

pub fn assert_invoice_fills(path: &Path, sheet: usize) {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let mut part = |name| {
        let mut text = String::new();
        zip.by_name(name)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        text
    };
    let styles = part("xl/styles.xml");
    let filename = format!("xl/worksheets/sheet{sheet}.xml");
    let sheet = part(&filename);
    assert!(!sheet.contains("conditionalFormatting"));
    let fills = styles
        .split_once("<fills ")
        .unwrap()
        .1
        .split_once("</fills>")
        .unwrap()
        .0;
    let xfs = styles
        .split_once("<cellXfs ")
        .unwrap()
        .1
        .split_once("</cellXfs>")
        .unwrap()
        .0;

    for (row, rgb) in [
        (2, Some("dc2626")),
        (3, None),
        (4, None),
        (5, Some("facc15")),
        (6, None),
        (7, None),
    ] {
        for column in ['A', 'B', 'C', 'D'] {
            let addr = format!("{column}{row}");
            let cell = sheet
                .split_once(&format!("<c r=\"{addr}\""))
                .map(|(_, rest)| rest.split('>').next().unwrap());
            let style = cell
                .and_then(|c| c.split_once(" s=\""))
                .map_or(0, |(_, n)| {
                    n.split('"').next().unwrap().parse::<usize>().unwrap()
                });
            let xf = xfs.split("<xf ").nth(style + 1).unwrap();
            let fill_id = xf
                .split_once("fillId=\"")
                .unwrap()
                .1
                .split('"')
                .next()
                .unwrap()
                .parse::<usize>()
                .unwrap();
            let fill = fills
                .split("<fill>")
                .nth(fill_id + 1)
                .unwrap()
                .to_ascii_lowercase();
            if let Some(rgb) = rgb {
                assert!(
                    cell.is_some(),
                    "a filled blank still needs a cell record at {addr}"
                );
                assert!(fill.contains(rgb), "wrong fill at {addr}: {fill}");
            } else {
                assert!(
                    !fill.contains("fgcolor"),
                    "unexpected fill at {addr}: {fill}"
                );
            }
        }
    }
}
