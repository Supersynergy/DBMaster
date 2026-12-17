//! The DBMaster marks must survive the 0.23 workbook patch route.
use dbmaster::data::{CellValue, MarkColor, MarkKey, sheet_origin};
use dbmaster::formats::{FormatReader, excel_reader::ExcelReader, xlsx_patch};
use rust_xlsxwriter::{Color, Format, Workbook};

#[test]
fn dbmaster_patch_preserves_offset_fill_formula_and_other_sheet() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("colour.xlsx");
    let mut book = Workbook::new();
    let sheet = book.add_worksheet().set_name("Input").unwrap();
    sheet.write_string(2, 1, "Label").unwrap();
    sheet.write_string(2, 2, "Total").unwrap();
    let green = Format::new().set_background_color(Color::RGB(0xCBF2E1));
    sheet
        .write_string_with_format(3, 1, "Before", &green)
        .unwrap();
    sheet.write_formula(3, 2, "=1+1").unwrap();
    book.add_worksheet()
        .set_name("Keep")
        .unwrap()
        .write_string(0, 0, "ID")
        .unwrap()
        .write_string(1, 0, "007")
        .unwrap();
    book.save(&path).unwrap();
    let mut table = ExcelReader.read_table(&path, "Input").unwrap();
    let expected = MarkKey::Cell(0, 0);
    assert_eq!(table.marks.get(&expected), Some(&MarkColor::Green));
    table.snapshot_sheet_origin();
    table.set(0, 0, CellValue::String("After".into()));
    let edit = sheet_origin::plan(&table).unwrap().unwrap();
    assert_eq!(edit.cells.len(), 1);
    xlsx_patch::apply(&path, &edit).unwrap();
    let saved = ExcelReader.read_table(&path, "Input").unwrap();
    assert_eq!(saved.get(0, 0), Some(&CellValue::String("After".into())));
    assert_eq!(saved.marks.get(&expected), Some(&MarkColor::Green));
    assert_eq!(
        saved.formulas.get(&(0, 1)).map(String::as_str),
        Some("=1+1")
    );
    let other = ExcelReader.read_table(&path, "Keep").unwrap();
    assert_eq!(other.get(0, 0), Some(&CellValue::String("007".into())));
}
