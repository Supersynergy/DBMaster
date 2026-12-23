use super::*;
use std::io::Write as _;
use zip::{ZipWriter, write::SimpleFileOptions};

const ROOT: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;
const WORKBOOK: &str = r#"<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Leads" sheetId="1" r:id="rId1"/><sheet name="Hidden" sheetId="2" state="hidden" r:id="rId2"/><sheet name="Chart" sheetId="3" r:id="rId3"/></sheets></workbook>"#;
const RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chartsheet" Target="chartsheets/sheet1.xml"/></Relationships>"#;

fn zip(path: &Path, entries: &[(&str, &str)]) {
    let mut zip = ZipWriter::new(File::create(path).unwrap());
    for (name, body) in entries {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
}

fn fixture(path: &Path, rows: &str, rels: &str) {
    let sheet = format!(
        r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>{rows}</sheetData></worksheet>"#
    );
    zip(
        path,
        &[
            ("_rels/.rels", ROOT),
            ("xl/workbook.xml", WORKBOOK),
            ("xl/_rels/workbook.xml.rels", rels),
            ("xl/worksheets/sheet1.xml", &sheet),
            (
                "xl/worksheets/sheet2.xml",
                "<worksheet><sheetData/></worksheet>",
            ),
            ("xl/chartsheets/sheet1.xml", "<chartsheet/>"),
            ("xl/vbaProject.bin", "not read as VBA"),
        ],
    );
}

const INPUT: &str = r#"
<row r="3"><c r="C3" t="inlineStr"><is><t>ID</t></is></c><c r="D3"><v>99</v></c><c r="E3" t="b"><v>1</v></c></row>
<row r="8"><c r="B8"><v>7.0</v></c><c r="C8" t="inlineStr"><is><t>0007</t></is></c><c r="D8"><f>0+9</f><v>7</v></c><c r="E8" t="e"><v>#REF!</v></c></row>
<row r="10"><c r="C10"/></row>
<row r="98"><c r="C98"><f>4+3</f></c><c r="D98" t="str"><f>11</f><v/></c></row>
<row r="1001"><c r="C1001"><v>999999999999999</v></c><c r="D1001"><v>1000000000000000</v></c><c r="E1001"><v>1.5</v></c></row>
"#;

#[test]
fn headers_match_regular_excel_and_sparse_rows_preserve_physical_coordinates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.xlsx");
    fixture(&path, INPUT, RELS);
    let mut regular = dbmaster::formats::excel_reader::OpenExcelWorkbook::open(&path).unwrap();
    let ordinary = regular.read_sheet("Leads").unwrap();
    let expected_headers = ordinary
        .columns
        .iter()
        .map(|col| col.name.clone())
        .collect::<Vec<_>>();
    let control = Control::default();
    Binding::capture(&path)
        .unwrap()
        .read(&control, |reader| {
            assert_eq!(reader.sheet_names(), &["Leads", "Hidden"]);
            let sheet = reader.layout("Leads", &control)?.unwrap();
            assert_eq!(sheet.columns, expected_headers);
            assert_eq!(sheet.columns, ["Column1", "ID", "99", "true"]);
            assert!(reader.layout("Hidden", &control)?.is_none());
            assert!(reader.layout("Chart", &control).is_err());
            let mut rows = Vec::new();
            assert_eq!(
                reader.visit(&sheet, &[1, 0, 3, 2], &control, |row, cells| {
                    rows.push((row, cells.to_vec()));
                    Ok(())
                })?,
                3
            );
            assert_eq!(
                rows,
                vec![
                    (
                        7,
                        vec![
                            Cell::Text("0007".into()),
                            Cell::Integer(7),
                            Cell::Unavailable,
                            Cell::Integer(7)
                        ]
                    ),
                    (
                        97,
                        vec![
                            Cell::Unavailable,
                            Cell::Other,
                            Cell::Other,
                            Cell::Unavailable
                        ]
                    ),
                    (
                        1000,
                        vec![
                            Cell::Integer(999_999_999_999_999),
                            Cell::Other,
                            Cell::Other,
                            Cell::Other
                        ]
                    ),
                ]
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn cancellation_during_visit_is_not_reported_as_completion() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.XLSM");
    fixture(&path, INPUT, RELS);
    assert!(candidate(&path));
    let control = Control::default();
    let err = Binding::capture(&path)
        .unwrap()
        .read(&control, |reader| {
            let sheet = reader.layout("Leads", &control)?.unwrap();
            reader.visit(&sheet, &[1], &control, |row, _| {
                assert_eq!(row, 7);
                control.stop();
                Ok(())
            })
        })
        .unwrap_err();
    assert_eq!(err.to_string(), CANCELLED);
}

#[test]
fn rejects_broken_order_and_never_emits_from_that_layout() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.xlsx");
    fixture(
        &path,
        r#"<row r="3"><c r="C3"><v>1</v></c><c r="B3"><v>2</v></c></row>"#,
        RELS,
    );
    let control = Control::default();
    let err = Binding::capture(&path)
        .unwrap()
        .read(&control, |reader| reader.layout("Leads", &control))
        .unwrap_err();
    assert_eq!(err.to_string(), INVALID);
}

#[test]
fn refuses_external_relationships_and_oversized_archives() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.xlsx");
    fixture(
        &path,
        INPUT,
        &RELS.replace("Target=", "TargetMode=\"External\" Target="),
    );
    let control = Control::default();
    let err = Binding::capture(&path)
        .unwrap()
        .read(&control, |_| -> Result<()> {
            panic!("external source opened")
        })
        .unwrap_err();
    assert_eq!(err.to_string(), EXTERNAL);
    File::create(&path)
        .unwrap()
        .set_len(MAX_ARCHIVE + 1)
        .unwrap();
    assert_eq!(Binding::capture(&path).unwrap_err().to_string(), LIMIT);
    File::create(&path)
        .unwrap()
        .write_all(b"not a zip")
        .unwrap();
    let err = Binding::capture(&path)
        .unwrap()
        .read(&control, |_| -> Result<()> {
            panic!("invalid source opened")
        })
        .unwrap_err();
    assert_eq!(err.to_string(), INVALID);
}

#[test]
fn read_detects_replacement_without_reopening_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.xlsx");
    let replacement = dir.path().join("replacement.xlsx");
    fixture(&path, INPUT, RELS);
    fixture(&replacement, INPUT, RELS);
    let control = Control::default();
    let binding = Binding::capture(&path).unwrap();
    let err = binding
        .read(&control, |_| {
            std::fs::rename(&replacement, &path)?;
            Ok(())
        })
        .unwrap_err();
    assert_eq!(err.to_string(), CHANGED);
    assert!(!binding.unchanged());
}

#[cfg(unix)]
#[test]
fn read_detects_alias_retargeting() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.xlsx");
    let replacement = dir.path().join("replacement.xlsx");
    let alias = dir.path().join("alias.xlsx");
    fixture(&path, INPUT, RELS);
    fixture(&replacement, INPUT, RELS);
    std::os::unix::fs::symlink(&path, &alias).unwrap();
    let binding = Binding::capture(&alias).unwrap();
    let control = Control::default();
    let err = binding
        .read(&control, |_| {
            std::fs::remove_file(&alias)?;
            std::os::unix::fs::symlink(&replacement, &alias)?;
            Ok(())
        })
        .unwrap_err();
    assert_eq!(err.to_string(), CHANGED);
}

#[test]
fn accepts_inert_worksheet_hyperlinks_without_opening_them() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("links.xlsx");
    let mut book = rust_xlsxwriter::Workbook::new();
    let sheet = book.add_worksheet();
    sheet.write_string(0, 0, "id").unwrap();
    sheet.write_string(0, 1, "website").unwrap();
    sheet.write_string(1, 0, "0007").unwrap();
    sheet
        .write_url(1, 1, "https://example.invalid/not-a-fetch")
        .unwrap();
    book.save(&path).unwrap();

    let control = Control::default();
    Binding::capture(&path)
        .unwrap()
        .read(&control, |book| {
            let sheet = book.layout("Sheet1", &control)?.unwrap();
            let rows = book.visit(&sheet, &[0], &control, |row, cells| {
                assert_eq!(row, 1);
                assert_eq!(cells, &[Cell::Text("0007".into())]);
                Ok(())
            })?;
            assert_eq!(rows, 1);
            Ok(())
        })
        .unwrap();
}

#[test]
fn projected_formula_kinds_track_exact_cells_and_reset_on_sparse_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("formula.xlsx");
    fixture(&path, INPUT, RELS);
    let control = Control::default();
    let binding = Binding::capture(&path).unwrap();
    binding
        .read(&control, |reader| {
            let sheet = reader.layout("Leads", &control)?.unwrap();
            let mut rows = Vec::new();
            reader.visit_with_kinds(&sheet, &[1, 2, 0, 3, 2], &control, |row, _, formula| {
                rows.push((row, formula.to_vec()));
                Ok(())
            })?;
            assert_eq!(
                rows,
                [
                    (7, vec![false, true, false, false, true]),
                    (97, vec![true, true, false, false, true]),
                    (1000, vec![false, false, false, false, false]),
                ]
            );
            Ok(())
        })
        .unwrap();
}

#[cfg(unix)]
#[test]
fn workbook_cell_digest_keeps_text_integer_and_cached_formula_witnesses_distinct() {
    let text = Cell::Text("0007".into());
    let integer = Cell::Integer(7);
    assert_ne!(digest(&text, false), digest(&Cell::Text("7".into()), false));
    assert_ne!(
        digest(&integer, false),
        digest(&Cell::Text("7".into()), false)
    );
    assert_ne!(digest(&text, false), digest(&text, true));
    assert_ne!(digest(&integer, false), digest(&integer, true));
    assert_eq!(digest(&Cell::Unavailable, true), None);
    assert_eq!(digest(&Cell::Other, false), None);
}

#[cfg(unix)]
#[test]
fn original_sparse_excel_row_preserves_numbered_and_named_layouts_and_formula_cache() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("formula.XLSM");
    fixture(&path, INPUT, RELS);
    let control = Control::default();
    let binding = Binding::capture(&path).unwrap();
    let (numbered, named) = binding
        .read(&control, |reader| {
            Ok((
                reader.layout("Leads", &control)?.unwrap(),
                reader.layout_named("Leads", &control)?.unwrap(),
            ))
        })
        .unwrap();
    let before = std::fs::read(&path).unwrap();
    let raw = binding.read_record(&control, &numbered, 7, 1).unwrap();
    assert_eq!(raw.column, 1);
    assert_eq!(raw.table.columns[0].name, "Column1");
    assert_eq!(
        raw.table.rows,
        [vec![
            CellValue::Int(7),
            CellValue::String("0007".into()),
            CellValue::Int(7)
        ]]
    );
    assert_eq!(
        raw.witness,
        digest(&Cell::Text("0007".into()), false).unwrap()
    );
    assert_eq!(raw.omitted, 1);
    assert!(!raw.cached_formula);
    assert!(raw.table.source_path.is_none() && raw.table.db_meta.is_none());

    let cached = binding.read_record(&control, &named, 7, 1).unwrap();
    assert_eq!(cached.column, 1);
    assert_eq!(cached.table.columns[0].name, "ID");
    assert_eq!(cached.witness, digest(&Cell::Integer(7), true).unwrap());
    assert!(cached.cached_formula);
    assert_eq!(
        binding
            .read_record(&control, &numbered, 1000, 1)
            .unwrap()
            .witness,
        digest(&Cell::Integer(999999999999999), false).unwrap()
    );
    for row in [2, 9, 97, 999, 1001] {
        assert!(
            binding.read_record(&control, &numbered, row, 1).is_err(),
            "{row}"
        );
    }
    let mut wrong_layout = numbered.clone();
    wrong_layout.columns[1] = "Different header".into();
    assert!(binding.read_record(&control, &wrong_layout, 7, 1).is_err());
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn original_excel_row_only_parses_the_selected_sheet_and_rejects_replaced_sources() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("two.xlsx");
    let rows = r#"<worksheet><sheetData>
        <row r="2"><c r="A2" t="inlineStr"><is><t>ID</t></is></c></row>
        <row r="45"><c r="A45" t="inlineStr"><is><t>0045</t></is></c></row>
        </sheetData></worksheet>"#;
    // The other worksheet is an intact ZIP member but has invalid coordinate
    // order. Accessing it would fail; opening the selected record must not.
    let malformed = r#"<worksheet><sheetData>
        <row r="3"><c r="B3"><v>999</v></c><c r="A3"><v>77</v></c></row>
        </sheetData></worksheet>"#;
    zip(
        &path,
        &[
            ("_rels/.rels", ROOT),
            ("xl/workbook.xml", WORKBOOK),
            ("xl/_rels/workbook.xml.rels", RELS),
            ("xl/worksheets/sheet1.xml", malformed),
            ("xl/worksheets/sheet2.xml", rows),
            ("xl/chartsheets/sheet1.xml", "<chartsheet/>"),
        ],
    );

    let control = Control::default();
    let binding = Binding::capture(&path).unwrap();
    let selected = binding
        .read(&control, |reader| {
            assert!(reader.layout("Leads", &control).is_err());
            Ok(reader.layout_named("Hidden", &control)?.unwrap())
        })
        .unwrap();
    assert!(binding.same_version(&Binding::capture(&path).unwrap()));
    assert_eq!(
        binding
            .read_record(&control, &selected, 44, 0)
            .unwrap()
            .table
            .rows,
        [vec![CellValue::String("0045".into())]]
    );

    let stopped = Control::default();
    stopped.stop();
    assert_eq!(
        binding
            .read_record(&stopped, &selected, 44, 0)
            .unwrap_err()
            .to_string(),
        CANCELLED
    );
    let replacement = dir.path().join("replace.xlsx");
    fixture(&replacement, INPUT, RELS);
    std::fs::rename(replacement, &path).unwrap();
    assert!(!binding.same_version(&Binding::capture(&path).unwrap()));
    assert_eq!(
        binding
            .read_record(&control, &selected, 44, 0)
            .unwrap_err()
            .to_string(),
        CHANGED
    );
}

#[cfg(unix)]
#[test]
fn original_excel_preview_omits_oversized_auxiliary_text_but_not_its_witness() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("preview.xlsx");
    let rows = format!(
        r#"<row r="1"><c r="A1" t="inlineStr"><is><t>Other</t></is></c><c r="B1" t="inlineStr"><is><t>ID</t></is></c></row>
        <row r="3"><c r="A3" t="inlineStr"><is><t>{}</t></is></c><c r="B3" t="inlineStr"><is><t>003</t></is></c></row>"#,
        "x".repeat(MAX_CELL_TEXT + 1),
    );
    fixture(&path, &rows, RELS);
    let source = Binding::capture(&path).unwrap();
    let control = Control::default();
    let sheet = source
        .read(&control, |reader| {
            Ok(reader.layout_named("Leads", &control)?.unwrap())
        })
        .unwrap();
    let record = source.read_record(&control, &sheet, 2, 1).unwrap();
    assert_eq!(record.omitted, 1);
    assert_eq!(record.column, 0);
    assert_eq!(record.table.rows, [vec![CellValue::String("003".into())]]);
    assert!(source.read_record(&control, &sheet, 2, 0).is_err());
}

#[test]
#[cfg(unix)]
fn orphan_shared_formula_keeps_the_sheet_from_proving_literal_addresses() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("orphan.xlsx");
    fixture(
        &path,
        r#"<row r="1"><c r="B1" t="inlineStr"><is><t>email</t></is></c></row>
<row r="2"><c r="B2" t="str"><f t="shared" si="17"/><v>cached@example.org</v></c></row>
<row r="3"><c r="B3" t="inlineStr"><is><t>possible@example.org</t></is></c></row>"#,
        RELS,
    );
    let control = Control::default();
    let source = Binding::capture(&path).unwrap();
    let sheet = source
        .read(&control, |reader| {
            Ok(reader.layout_named("Leads", &control)?.unwrap())
        })
        .unwrap();
    assert!(
        !source.literal_coordinate(&sheet, 2, 0),
        "a masterless shared formula cannot establish a literal outside its visible child"
    );
    let record = source.read_record(&control, &sheet, 2, 0).unwrap();
    assert_eq!(
        record.table.get(0, record.column).unwrap().to_string(),
        "possible@example.org"
    );
}

#[test]
#[cfg(unix)]
fn formula_marker_fast_path_checks_prefixes_and_attribute_boundaries_across_chunks() {
    fn suspected(bytes: &[u8], size: usize) -> bool {
        let mut probe = FormulaProbe::default();
        bytes.chunks(size).any(|chunk| probe.feed(chunk))
    }

    let clean = r#"<worksheet><c label="cm = 3"><is><r><rPr><family val="2"/><x:font/></rPr><t>München, Breite 50 cm netto, 2 cm = 20 mm, icm-test, vm-firma und x:foo</t></r></is></c></worksheet>"#;
    for split in 1..=15 {
        assert!(!suspected(clean.as_bytes(), split));
        for risky in [
            b"<f t=\"array\">".as_slice(),
            b"<xl:f t=\"shared\"/>",
            b"<f/>",
            b"<xl:f>",
            b"<c\tcm =\"1\"/>",
            b"<c\nvm=\"2\"/>",
            b"<c x:cm=\"1\"/>",
            b"<c vm     \t   =\"1\"/>",
            b"<c label=\"> benign\" cm=\"1\"/>",
            b"<worksheet><prefix:f t=\"array\"/>",
            b"<\0f\0 >",
        ] {
            assert!(
                suspected(risky, split),
                "marker not found with chunk size {split}"
            );
        }
    }
}
