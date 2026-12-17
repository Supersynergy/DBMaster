//! `.xlsx` styling on save. calamine (our reader) does not expose cell styles,
//! so the assertions are: the data is untouched, the workbook gained style
//! records, and a plain save is unchanged.

use dbmaster::data::conditional_format::{CondOp, CondRule};
use dbmaster::data::num_format::{NumberFormat, RoundingMode};
use dbmaster::data::{CellValue, ColumnInfo, DataTable, MarkColor, MarkKey};
use dbmaster::formats::FormatRegistry;
use dbmaster::formats::write_options::{TableStyle, WriteOptions, XlsxOptions};
use dbmaster::formats::xlsx_style::mark_rgb;

fn table() -> DataTable {
    let mut t = DataTable::empty();
    t.columns = vec![
        ColumnInfo {
            name: "name".into(),
            data_type: "Utf8".into(),
        },
        ColumnInfo {
            name: "amount".into(),
            data_type: "Float64".into(),
        },
    ];
    t.rows = vec![
        vec![CellValue::String("alpha".into()), CellValue::Float(1500.5)],
        vec![CellValue::String("beta".into()), CellValue::Float(12.25)],
    ];
    t
}

fn styled() -> TableStyle {
    let mut number_formats = std::collections::HashMap::new();
    number_formats.insert(
        1,
        NumberFormat {
            decimals: Some(2),
            rounding: RoundingMode::Normal,
        },
    );
    TableStyle {
        conditional: vec![CondRule {
            column: Some(1),
            op: CondOp::Gt,
            value: "1000".into(),
            color: MarkColor::Red,
            case_sensitive: false,
            ..CondRule::new()
        }],
        number_formats,
        frozen_cols: 1,
        ..TableStyle::default()
    }
}

fn write(table: &DataTable, opts: &WriteOptions) -> Vec<u8> {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("out.xlsx");
    let reg = FormatRegistry::new();
    let reader = reg.reader_for_path(&path).expect("xlsx reader");
    reader
        .write_file_with_options(&path, table, opts)
        .expect("write xlsx");
    std::fs::read(&path).expect("read back")
}

/// The point of the feature: styling must not disturb the values.
#[test]
fn styling_does_not_change_the_data() {
    let t = table();
    // Struct-update syntax, not field reassignment after `default()`:
    // clippy's `field_reassign_with_default` is an error under `-D warnings`.
    let opts = WriteOptions {
        xlsx: XlsxOptions {
            include_formatting: true,
            preserve_formulas: false,
            ..XlsxOptions::default()
        },
        style: Some(styled()),
        ..WriteOptions::default()
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("styled.xlsx");
    let reg = FormatRegistry::new();
    let reader = reg.reader_for_path(&path).expect("xlsx reader");
    reader
        .write_file_with_options(&path, &t, &opts)
        .expect("write");

    let back = reader.read_file(&path).expect("read back");
    assert_eq!(back.row_count(), 2);
    assert_eq!(back.columns.len(), 2);
    assert_eq!(back.columns[0].name, "name");
    assert_eq!(
        back.get(0, 0).map(|c| c.to_string()),
        Some("alpha".to_string())
    );
    // The number keeps full precision; only its *display* is two decimals.
    match back.get(0, 1) {
        Some(CellValue::Float(f)) => assert!((f - 1500.5).abs() < 1e-9, "got {f}"),
        other => panic!("expected a float, got {other:?}"),
    }
}

/// Off by default means the written sheet is unchanged by the feature.
///
/// The comparison is per zip entry, not whole-file: `DocProperties::new()`
/// stamps `dcterms:created` from `utc_now()`, so two workbooks written a
/// second apart differ in `docProps/core.xml` for reasons that have nothing
/// to do with this feature. Comparing the sheet and the style table is what
/// the claim actually means.
#[test]
fn plain_save_is_unchanged_by_the_feature() {
    let t = table();
    let a = write(&t, &WriteOptions::default());

    // Style present but the switch off: the writer must ignore it.
    let with_style_but_disabled = WriteOptions {
        style: Some(styled()),
        ..WriteOptions::default()
    };
    let b = write(&t, &with_style_but_disabled);

    for entry in ["xl/worksheets/sheet1.xml", "xl/styles.xml"] {
        assert_eq!(
            zip_entry(&a, entry),
            zip_entry(&b, entry),
            "an unenabled style changed {entry}"
        );
    }
}

/// A styled workbook must actually carry more style records than a plain one.
#[test]
fn styled_workbook_gains_style_records() {
    let t = table();
    let plain = write(&t, &WriteOptions::default());

    let opts = WriteOptions {
        xlsx: XlsxOptions {
            include_formatting: true,
            preserve_formulas: false,
            ..XlsxOptions::default()
        },
        style: Some(styled()),
        ..WriteOptions::default()
    };
    let fancy = write(&t, &opts);

    let plain_styles = zip_entry(&plain, "xl/styles.xml");
    let fancy_styles = zip_entry(&fancy, "xl/styles.xml");
    assert!(
        fancy_styles.len() > plain_styles.len(),
        "styled styles.xml ({} bytes) should exceed plain ({} bytes)",
        fancy_styles.len(),
        plain_styles.len()
    );

    let sheet = String::from_utf8_lossy(&zip_entry(&fancy, "xl/worksheets/sheet1.xml")).to_string();
    assert!(
        sheet.contains("<pane"),
        "frozen columns should emit a pane element"
    );
    assert!(
        sheet.contains("conditionalFormatting"),
        "a numeric rule should emit a live conditional format"
    );
}

/// Manual marks paint cells even where no rule applies.
#[test]
fn manual_marks_are_written() {
    let mut t = table();
    t.marks.insert(MarkKey::Cell(0, 0), MarkColor::Green);

    let opts = WriteOptions {
        xlsx: XlsxOptions {
            include_formatting: true,
            preserve_formulas: false,
            ..XlsxOptions::default()
        },
        style: Some(TableStyle::default()),
        ..WriteOptions::default()
    };

    let bytes = write(&t, &opts);
    let styles = String::from_utf8_lossy(&zip_entry(&bytes, "xl/styles.xml")).to_string();
    assert!(
        styles.to_lowercase().contains("22c55e"),
        "the green mark colour should appear in styles.xml"
    );
}

/// Off means off for manual marks too. `table.marks` lives on `DataTable`,
/// not `TableStyle`, so it is tempting for the writer to paint it regardless
/// of the switch; that would silently ignore the "Plain data" choice in the
/// save-time prompt for any tab carrying a mark.
#[test]
fn marks_are_not_painted_when_formatting_is_off() {
    let mut t = table();
    t.marks.insert(MarkKey::Cell(0, 0), MarkColor::Green);

    let bytes = write(&t, &WriteOptions::default());
    let styles = String::from_utf8_lossy(&zip_entry(&bytes, "xl/styles.xml")).to_string();
    assert!(
        !styles.to_lowercase().contains("22c55e"),
        "a manual mark leaked into styles.xml with formatting switched off"
    );
}

/// A case-sensitive `Eq` rule cannot be a live Excel rule (`map_rule` bakes
/// it, see `xlsx_style.rs`): it must be painted directly onto the matching
/// cell and never appear as a `conditionalFormatting` record.
#[test]
fn baked_rule_paints_cells_and_stays_out_of_live_conditional_formatting() {
    let t = table();
    let opts = WriteOptions {
        xlsx: XlsxOptions {
            include_formatting: true,
            preserve_formulas: false,
            ..XlsxOptions::default()
        },
        style: Some(TableStyle {
            conditional: vec![CondRule {
                column: Some(0),
                op: CondOp::Eq,
                value: "alpha".into(),
                color: MarkColor::Purple,
                case_sensitive: true,
                ..CondRule::new()
            }],
            ..TableStyle::default()
        }),
        ..WriteOptions::default()
    };

    let bytes = write(&t, &opts);
    let sheet = String::from_utf8_lossy(&zip_entry(&bytes, "xl/worksheets/sheet1.xml")).to_string();
    assert!(
        !sheet.contains("conditionalFormatting"),
        "a case-sensitive rule cannot be a live Excel rule and must not appear as one"
    );

    let styles = String::from_utf8_lossy(&zip_entry(&bytes, "xl/styles.xml")).to_string();
    assert!(
        hex_present(&styles, MarkColor::Purple),
        "the baked colour should be painted directly onto the matching cell"
    );
}

/// Finding 1's ordering case: a baked rule first, a live rule second, both
/// matching the same cells. Once a rule bakes, every rule after it must bake
/// too (see the partition comment on `write_excel_styled`), so the second
/// rule must not be emitted as a live Excel rule even though `map_rule` would
/// otherwise export it live on its own.
#[test]
fn a_rule_after_the_first_baked_rule_is_baked_too() {
    let t = table();
    let opts = WriteOptions {
        xlsx: XlsxOptions {
            include_formatting: true,
            preserve_formulas: false,
            ..XlsxOptions::default()
        },
        style: Some(TableStyle {
            conditional: vec![
                CondRule {
                    column: Some(0),
                    op: CondOp::Eq,
                    value: "alpha".into(),
                    color: MarkColor::Purple,
                    case_sensitive: true, // bakes; matches row 0 only
                    ..CondRule::new()
                },
                CondRule {
                    column: Some(0),
                    op: CondOp::Contains,
                    value: "a".into(),
                    color: MarkColor::Blue,
                    case_sensitive: false, // would export live on its own; matches both rows
                    ..CondRule::new()
                },
            ],
            ..TableStyle::default()
        }),
        ..WriteOptions::default()
    };

    let bytes = write(&t, &opts);
    let sheet = String::from_utf8_lossy(&zip_entry(&bytes, "xl/worksheets/sheet1.xml")).to_string();
    assert!(
        !sheet.contains("conditionalFormatting"),
        "a rule after the first bake must itself be baked, not exported live"
    );

    let styles = String::from_utf8_lossy(&zip_entry(&bytes, "xl/styles.xml")).to_string();
    assert!(
        hex_present(&styles, MarkColor::Purple),
        "row 0 matches both rules; the earlier one should still win, same as on screen"
    );
    assert!(
        hex_present(&styles, MarkColor::Blue),
        "row 1 only matches the second rule, which should still be painted once baked"
    );
}

/// Guard against over-baking: a rule list with no baked rule at all must
/// still export every rule as a live Excel rule, which is the common case.
#[test]
fn no_baked_rules_still_export_live_conditional_formatting() {
    let t = table();
    let opts = WriteOptions {
        xlsx: XlsxOptions {
            include_formatting: true,
            preserve_formulas: false,
            ..XlsxOptions::default()
        },
        style: Some(styled()), // a plain Gt rule, not case sensitive: stays live
        ..WriteOptions::default()
    };

    let bytes = write(&t, &opts);
    let sheet = String::from_utf8_lossy(&zip_entry(&bytes, "xl/worksheets/sheet1.xml")).to_string();
    assert!(
        sheet.contains("conditionalFormatting"),
        "a rule list with no baked rule must still export every rule live"
    );
}

/// `cell_fill` claims cell beats row beats column, the same precedence the
/// grid uses. Each mark below uses a colour no other mark uses, so with a
/// single data cell only the precedence winner's colour can ever appear in
/// the workbook.
#[test]
fn cell_mark_beats_row_mark_beats_column_mark() {
    let one_cell = || {
        let mut t = DataTable::empty();
        t.columns = vec![ColumnInfo {
            name: "v".into(),
            data_type: "Utf8".into(),
        }];
        t.rows = vec![vec![CellValue::String("x".into())]];
        t
    };

    // A single row and single column: the row mark and column mark both
    // target the only cell that exists, with no cell mark to short-circuit.
    let mut row_vs_col = one_cell();
    row_vs_col.marks.insert(MarkKey::Row(0), MarkColor::Blue);
    row_vs_col
        .marks
        .insert(MarkKey::Column(0), MarkColor::Yellow);
    let styles = styles_xml(&row_vs_col);
    assert!(
        hex_present(&styles, MarkColor::Blue),
        "row mark should win over column mark"
    );
    assert!(
        !hex_present(&styles, MarkColor::Yellow),
        "column mark should not win over row mark"
    );

    // All three marks on the same one-cell table: the cell mark should short
    // circuit before row or column are ever consulted.
    let mut cell_vs_all = one_cell();
    cell_vs_all
        .marks
        .insert(MarkKey::Cell(0, 0), MarkColor::Green);
    cell_vs_all.marks.insert(MarkKey::Row(0), MarkColor::Blue);
    cell_vs_all
        .marks
        .insert(MarkKey::Column(0), MarkColor::Yellow);
    let styles = styles_xml(&cell_vs_all);
    assert!(
        hex_present(&styles, MarkColor::Green),
        "cell mark should win over row and column marks"
    );
    assert!(
        !hex_present(&styles, MarkColor::Blue),
        "row mark should not win when a cell mark exists"
    );
    assert!(
        !hex_present(&styles, MarkColor::Yellow),
        "column mark should not win when a cell mark exists"
    );
}

/// An explicit mark beats a matching conditional rule, even a baked one.
/// The rule below only matches the marked cell, so if the mark did not win,
/// the rule's colour would be the only one painted.
#[test]
fn explicit_mark_beats_a_matching_conditional_rule() {
    let mut t = table();
    t.marks.insert(MarkKey::Cell(0, 0), MarkColor::Green);

    let opts = WriteOptions {
        xlsx: XlsxOptions {
            include_formatting: true,
            preserve_formulas: false,
            ..XlsxOptions::default()
        },
        style: Some(TableStyle {
            conditional: vec![CondRule {
                column: Some(0),
                op: CondOp::Eq,
                value: "alpha".into(),
                color: MarkColor::Purple,
                case_sensitive: true, // bakes; matches only the marked cell
                ..CondRule::new()
            }],
            ..TableStyle::default()
        }),
        ..WriteOptions::default()
    };

    let bytes = write(&t, &opts);
    let styles = String::from_utf8_lossy(&zip_entry(&bytes, "xl/styles.xml")).to_string();
    assert!(
        hex_present(&styles, MarkColor::Green),
        "the explicit mark should win over the matching conditional rule"
    );
    assert!(
        !hex_present(&styles, MarkColor::Purple),
        "the rule's colour should not be painted where a mark already wins"
    );
}

/// Write `t` with formatting on but no conditional/number-format style, and
/// return the workbook's `xl/styles.xml` as text.
fn styles_xml(t: &DataTable) -> String {
    let opts = WriteOptions {
        xlsx: XlsxOptions {
            include_formatting: true,
            preserve_formulas: false,
            ..XlsxOptions::default()
        },
        style: Some(TableStyle::default()),
        ..WriteOptions::default()
    };
    let bytes = write(t, &opts);
    String::from_utf8_lossy(&zip_entry(&bytes, "xl/styles.xml")).to_string()
}

/// Whether a mark colour's RGB hex appears anywhere in `styles`.
fn hex_present(styles: &str, color: MarkColor) -> bool {
    styles
        .to_lowercase()
        .contains(&format!("{:06x}", mark_rgb(color)))
}

fn zip_entry(bytes: &[u8], name: &str) -> Vec<u8> {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).expect("open xlsx zip");
    let mut file = zip
        .by_name(name)
        .unwrap_or_else(|_| panic!("no {name} in workbook"));
    let mut out = Vec::new();
    file.read_to_end(&mut out).expect("read zip entry");
    out
}

/// Read actual OOXML priorities, not the order of serialized range groups.
#[derive(Debug)]
struct SheetRule {
    ranges: String,
    kind: String,
    priority: u32,
    stop: bool,
    dxf: Option<String>,
    formula: String,
}

fn xml_attr(tag: &quick_xml::events::BytesStart<'_>, name: &str) -> Option<String> {
    tag.attributes()
        .map(Result::unwrap)
        .find(|attr| attr.key.as_ref() == name)
        .map(|attr| attr.value.into_owned())
}

fn sheet_rules(bytes: &[u8], sheet: usize) -> Vec<SheetRule> {
    use quick_xml::{Reader, events::Event};

    let xml = zip_entry(bytes, &format!("xl/worksheets/sheet{sheet}.xml"));
    let mut reader = Reader::from_reader(xml.as_slice());
    let mut ranges = String::new();
    let mut active: Option<SheetRule> = None;
    let mut rules = Vec::new();
    loop {
        match reader.read_event().unwrap() {
            Event::Start(tag) if tag.name().as_ref() == "conditionalFormatting" => {
                ranges = xml_attr(&tag, "sqref").unwrap();
            }
            Event::Start(tag) if tag.name().as_ref() == "cfRule" => {
                active = Some(SheetRule {
                    ranges: ranges.clone(),
                    kind: xml_attr(&tag, "type").unwrap(),
                    priority: xml_attr(&tag, "priority").unwrap().parse().unwrap(),
                    stop: xml_attr(&tag, "stopIfTrue").as_deref() == Some("1"),
                    dxf: xml_attr(&tag, "dxfId"),
                    formula: String::new(),
                });
            }
            Event::Start(tag) if tag.name().as_ref() == "formula" && active.is_some() => {
                active.as_mut().unwrap().formula = reader
                    .read_text(tag.name())
                    .unwrap()
                    .xml_content(quick_xml::XmlVersion::Implicit1_0)
                    .into_owned();
            }
            Event::End(tag) if tag.name().as_ref() == "cfRule" => {
                rules.push(active.take().unwrap());
            }
            Event::Eof => break,
            _ => (),
        }
    }
    rules.sort_by_key(|rule| rule.priority);
    rules
}

fn covers(rule: &SheetRule, row: usize, col: usize) -> bool {
    fn address(s: &str) -> (usize, usize) {
        let (name, row) = s.split_at(s.find(|ch: char| ch.is_ascii_digit()).unwrap());
        let col = name
            .bytes()
            .fold(0usize, |col, c| col * 26 + usize::from(c - b'A' + 1));
        (row.parse().unwrap(), col - 1)
    }
    rule.ranges.split_whitespace().any(|range| {
        let (from, to) = range.split_once(':').unwrap_or((range, range));
        let ((r1, c1), (r2, c2)) = (address(from), address(to));
        (r1..=r2).contains(&row) && (c1..=c2).contains(&col)
    })
}

fn fixed_fills(bytes: &[u8]) -> std::collections::HashMap<String, String> {
    use quick_xml::{Reader, events::Event};
    let style = zip_entry(bytes, "xl/styles.xml");
    let mut reader = Reader::from_reader(style.as_slice());
    let mut in_fills = false;
    let mut in_cell_xfs = false;
    let mut fills = Vec::new();
    let mut xfs = Vec::new();
    loop {
        match reader.read_event().unwrap() {
            Event::Start(tag) if tag.name().as_ref() == "fills" => in_fills = true,
            Event::End(tag) if tag.name().as_ref() == "fills" => in_fills = false,
            Event::Start(tag) if in_fills && tag.name().as_ref() == "fill" => fills.push(None),
            Event::Empty(tag) if in_fills && tag.name().as_ref() == "fgColor" => {
                *fills.last_mut().unwrap() = xml_attr(&tag, "rgb");
            }
            Event::Start(tag) if tag.name().as_ref() == "cellXfs" => in_cell_xfs = true,
            Event::End(tag) if tag.name().as_ref() == "cellXfs" => in_cell_xfs = false,
            Event::Empty(tag) | Event::Start(tag) if in_cell_xfs && tag.name().as_ref() == "xf" => {
                xfs.push(xml_attr(&tag, "fillId").unwrap().parse::<usize>().unwrap());
            }
            Event::Eof => break,
            _ => (),
        }
    }
    let sheet = zip_entry(bytes, "xl/worksheets/sheet1.xml");
    let mut reader = Reader::from_reader(sheet.as_slice());
    let mut painted = std::collections::HashMap::new();
    loop {
        match reader.read_event().unwrap() {
            Event::Start(tag) | Event::Empty(tag) if tag.name().as_ref() == "c" => {
                let style = xml_attr(&tag, "s").map_or(0, |v| v.parse::<usize>().unwrap());
                if let Some(rgb) = fills[xfs[style]].as_ref() {
                    painted.insert(xml_attr(&tag, "r").unwrap(), rgb[2..].to_ascii_lowercase());
                }
            }
            Event::Eof => break,
            _ => (),
        }
    }
    painted
}

fn live_number_rule(column: Option<usize>) -> CondRule {
    CondRule {
        column,
        op: CondOp::Gt,
        value: "10".into(),
        color: MarkColor::Red,
        case_sensitive: false,
        ..CondRule::new()
    }
}

fn with_formatting(conditional: Vec<CondRule>) -> WriteOptions {
    WriteOptions {
        xlsx: XlsxOptions {
            include_formatting: true,
            ..XlsxOptions::default()
        },
        style: Some(TableStyle {
            conditional,
            ..TableStyle::default()
        }),
        ..WriteOptions::default()
    }
}

#[test]
fn live_excel_rules_skip_manual_cell_row_and_column_colours() {
    let mut t = table();
    t.columns = (0..4)
        .map(|i| ColumnInfo {
            name: format!("Amount {i}"),
            data_type: "Int64".into(),
        })
        .collect();
    t.rows = (0..4)
        .map(|r| (0..4).map(|c| CellValue::Int(20 + 4 * r + c)).collect())
        .collect();
    t.marks.insert(MarkKey::Cell(0, 0), MarkColor::Green);
    t.marks.insert(MarkKey::Row(1), MarkColor::Blue);
    t.marks.insert(MarkKey::Column(2), MarkColor::Yellow);
    t.marks.insert(MarkKey::Cell(1, 2), MarkColor::Purple);
    t.marks.insert(MarkKey::Row(99), MarkColor::Red);
    t.marks.insert(MarkKey::Column(50), MarkColor::Red);
    t.marks.insert(MarkKey::Cell(1, 30), MarkColor::Red);

    let bytes = write(&t, &with_formatting(vec![live_number_rule(None)]));
    let rules = sheet_rules(&bytes, 1);
    assert_eq!(rules.len(), 2, "{rules:?}");
    let (guard, live) = (&rules[0], &rules[1]);
    assert_eq!(guard.kind, "expression");
    assert_eq!(guard.formula, "TRUE()");
    assert!(guard.stop && guard.dxf.is_none());
    assert!(guard.priority < live.priority);
    assert_eq!(live.kind, "cellIs");
    assert!(live.dxf.is_some());
    assert_eq!(live.formula, "10");
    assert_eq!(live.ranges, "A2:D5");
    for row in 1..=5 {
        for col in 0..4 {
            // Check every position including the header and unmarked cells.
            assert_eq!(
                covers(guard, row, col),
                (row, col) == (2, 0) || row == 3 || (row > 1 && col == 2),
                "row {row} col {col}"
            );
        }
    }

    let fills = fixed_fills(&bytes);
    for (address, color) in [
        ("A2", MarkColor::Green),
        ("B3", MarkColor::Blue),
        ("C2", MarkColor::Yellow),
        ("C3", MarkColor::Purple),
        ("C5", MarkColor::Yellow),
    ] {
        assert_eq!(
            fills[address],
            format!("{:06x}", mark_rgb(color)),
            "{address}"
        );
    }
    assert!(
        !fills.contains_key("B2"),
        "unmarked cells keep the live rule"
    );
    assert!(!fills.contains_key("A1"), "header is not marked");

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("marked.xlsx");
    std::fs::write(&path, bytes).unwrap();
    let reopened = FormatRegistry::new()
        .reader_for_path(&path)
        .unwrap()
        .read_file(&path)
        .unwrap();
    assert_eq!((reopened.row_count(), reopened.col_count()), (4, 4));
    let final_value = match reopened.get(3, 3) {
        Some(CellValue::Int(value)) => *value as f64,
        Some(CellValue::Float(value)) => *value,
        other => panic!("expected a numeric cell, got {other:?}"),
    };
    assert_eq!(final_value, 35.0);
    assert!(matches!(
        reopened.get(0, 0),
        Some(CellValue::Float(_) | CellValue::Int(_))
    ));
}

#[test]
fn manual_excel_guard_has_precedence_when_user_rule_has_the_same_range() {
    let mut t = table();
    t.marks.insert(MarkKey::Column(1), MarkColor::Blue);
    let mut baked = live_number_rule(Some(0));
    baked.op = CondOp::Eq;
    baked.value = "beta".into();
    baked.color = MarkColor::Purple;
    baked.case_sensitive = true;
    let bytes = write(&t, &with_formatting(vec![live_number_rule(Some(1)), baked]));
    let rules = sheet_rules(&bytes, 1);
    assert_eq!(rules.len(), 2, "{rules:?}");
    assert_eq!(
        (rules[0].kind.as_str(), rules[0].ranges.as_str()),
        ("expression", "B2:B3")
    );
    assert_eq!(
        (rules[1].kind.as_str(), rules[1].ranges.as_str()),
        ("cellIs", "B2:B3")
    );
    assert!(rules[0].stop && rules[0].priority < rules[1].priority);
    let fills = fixed_fills(&bytes);
    assert_eq!(fills["B2"], format!("{:06x}", mark_rgb(MarkColor::Blue)));
    assert_eq!(fills["A3"], format!("{:06x}", mark_rgb(MarkColor::Purple)));
}

#[test]
fn excel_guard_does_not_spill_to_unrelated_rules_sheets_or_plain_writes() {
    use dbmaster::formats::excel_reader::write_workbook;

    let mut protected = table();
    protected
        .marks
        .insert(MarkKey::Cell(0, 1), MarkColor::Green);
    let mut unrelated = table();
    unrelated.marks.insert(MarkKey::Cell(0, 0), MarkColor::Blue);
    let mut style = styled();
    style.formatting = true;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("two-sheets.xlsx");
    write_workbook(
        &path,
        &[
            ("Protected".into(), &protected, Some(&style)),
            ("Unrelated".into(), &unrelated, Some(&style)),
        ],
    )
    .unwrap();
    let bytes = std::fs::read(path).unwrap();
    let rules = sheet_rules(&bytes, 1);
    assert_eq!(rules.len(), 2);
    assert_eq!(rules[0].ranges, "B2");
    assert_eq!(rules[0].formula, "TRUE()");
    let rules = sheet_rules(&bytes, 2);
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].kind, "cellIs");
    style.formatting = false;
    let plain = write(
        &protected,
        &WriteOptions {
            style: Some(style),
            ..WriteOptions::default()
        },
    );
    assert!(sheet_rules(&plain, 1).is_empty());
    assert!(fixed_fills(&plain).is_empty());
}

#[test]
fn dense_excel_marks_are_bounded_and_fall_back_to_matching_static_fills() {
    let mut t = table();
    t.rows = (0..17_001)
        .map(|_| vec![CellValue::String("plan".into()), CellValue::Int(20)])
        .collect();
    for row in 0..17_000 {
        t.marks.insert(MarkKey::Cell(row, 1), MarkColor::Green);
    }
    let bytes = write(&t, &with_formatting(vec![live_number_rule(Some(1))]));
    assert!(
        sheet_rules(&bytes, 1).is_empty(),
        "large exception sets must not inflate the rule list"
    );
    let fills = fixed_fills(&bytes);
    assert_eq!(fills["B2"], format!("{:06x}", mark_rgb(MarkColor::Green)));
    assert_eq!(
        fills["B17001"],
        format!("{:06x}", mark_rgb(MarkColor::Green))
    );
    assert_eq!(fills["B17002"], format!("{:06x}", mark_rgb(MarkColor::Red)));
}
#[test]
fn excel_manual_guard_batches_cover_each_mark_without_covering_neighbours() {
    let mut t = table();
    t.rows = (0..520)
        .map(|_| vec![CellValue::String("plan".into()), CellValue::Int(20)])
        .collect();
    for row in (0..t.row_count()).step_by(2) {
        t.marks.insert(MarkKey::Cell(row, 1), MarkColor::Green);
    }
    let bytes = write(&t, &with_formatting(vec![live_number_rule(Some(1))]));
    let rules = sheet_rules(&bytes, 1);
    let (live, guards) = rules.split_last().unwrap();
    assert_eq!(live.kind, "cellIs");
    assert_eq!(guards.len(), 3);
    assert!(guards.iter().all(|g| {
        g.priority < live.priority
            && g.stop
            && g.dxf.is_none()
            && g.formula == "TRUE()"
            && g.ranges.split_whitespace().count() <= 128
    }));
    for row in 1..=521 {
        assert_eq!(
            guards.iter().filter(|rule| covers(rule, row, 1)).count(),
            usize::from(row > 1 && row % 2 == 0)
        );
    }
}

#[test]
fn whole_row_conditions_export_as_static_fills_with_the_same_priority() {
    let mut t = table();
    t.columns = ["Reference", "Status", "Amount"]
        .into_iter()
        .map(|name| ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        })
        .collect();
    t.rows = vec![
        vec![
            CellValue::String("pin".into()),
            CellValue::String("Overdue".into()),
            CellValue::Null,
        ],
        vec![
            CellValue::String("other".into()),
            CellValue::String("Overdue".into()),
            CellValue::Int(8),
        ],
        vec![
            CellValue::String("other".into()),
            CellValue::String("Paid".into()),
            CellValue::Int(9),
        ],
    ];
    t.set_mark(MarkKey::Cell(1, 2), MarkColor::Green);

    let opts = with_formatting(vec![
        CondRule {
            column: Some(0),
            value: "pin".into(),
            color: MarkColor::Blue,
            case_sensitive: true,
            ..CondRule::new()
        },
        CondRule {
            column: Some(1),
            value: "Overdue".into(),
            color: MarkColor::Red,
            whole_row: true,
            ..CondRule::new()
        },
        CondRule {
            column: Some(1),
            value: "Paid".into(),
            color: MarkColor::Purple,
            ..CondRule::new()
        },
    ]);
    let bytes = write(&t, &opts);
    assert!(sheet_rules(&bytes, 1).is_empty());
    let fills = fixed_fills(&bytes);
    assert_eq!(fills.len(), 7);
    use calamine::Reader as _;
    let mut book: calamine::Xlsx<_> =
        calamine::open_workbook_from_rs(std::io::Cursor::new(&bytes)).unwrap();
    let cells = book.worksheet_range("Sheet1").unwrap();
    assert_eq!(cells.get((1, 2)), Some(&calamine::Data::Empty));
    for (cell, colour) in [
        ("A2", MarkColor::Blue),
        ("B2", MarkColor::Red),
        ("C2", MarkColor::Red),
        ("A3", MarkColor::Red),
        ("B3", MarkColor::Red),
        ("C3", MarkColor::Green),
        ("B4", MarkColor::Purple),
    ] {
        assert_eq!(fills[cell], format!("{:06x}", mark_rgb(colour)), "{cell}");
    }
    let mut plain = opts;
    plain.xlsx.include_formatting = false;
    plain.style.as_mut().unwrap().formatting = false;
    let bytes = write(&t, &plain);
    assert!(fixed_fills(&bytes).is_empty());
    assert!(sheet_rules(&bytes, 1).is_empty());
}

#[test]
fn compound_row_colours_survive_xlsx_and_pdf_without_painting_partial_matches() {
    use dbmaster::data::conditional_format::RowCondition;
    use dbmaster::data::pdf_export::{PdfOptions, PdfTable, page_svgs};

    let mut t = table();
    t.columns = ["Status", "Due date", "Amount"]
        .into_iter()
        .map(|name| ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        })
        .collect();
    let invoice = |state: &str, date: &str| {
        vec![
            CellValue::String(state.into()),
            CellValue::Date(date.into()),
            CellValue::Int(250),
        ]
    };
    t.rows = vec![
        invoice("Open", "2026-11-20"),
        invoice("Open", "2026-12-03"),
        invoice("Paid", "2026-11-20"),
    ];
    t.set_mark(MarkKey::Cell(0, 2), MarkColor::Green);
    let rule = CondRule {
        column: Some(0),
        value: "Open".into(),
        color: MarkColor::Red,
        whole_row: true,
        additional_conditions: vec![RowCondition {
            column: Some(1),
            op: CondOp::Lt,
            value: "2026-11-27".into(),
            ..Default::default()
        }],
        ..CondRule::new()
    };
    let bytes = write(&t, &with_formatting(vec![rule.clone()]));
    let fills = fixed_fills(&bytes);
    assert_eq!(fills.len(), 3);
    assert_eq!(fills["A2"], "dc2626");
    assert_eq!(fills["B2"], "dc2626");
    assert_eq!(fills["C2"], "22c55e");
    assert!(sheet_rules(&bytes, 1).is_empty());

    let view = PdfTable {
        table: &t,
        rows: &[0, 1, 2],
        cols: &[0, 2],
        frozen: 0,
        rules: &[rule],
    };
    let pages = page_svgs(&view, &PdfOptions::default());
    assert_eq!(pages.len(), 1);
    let svg = &pages[0];
    assert!(
        !svg.contains("Due date"),
        "the second criterion's column is not printed"
    );
    assert_eq!(svg.matches("#dc2626").count(), 1);
    assert_eq!(svg.matches("#22c55e").count(), 1);
}
