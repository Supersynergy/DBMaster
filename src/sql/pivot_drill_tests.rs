use super::*;
use crate::data::pivot::pivot_sql;

fn invoices() -> DataTable {
    let s = |v: &str| CellValue::String(v.into());
    DataTable {
        columns: ["Region", "Month", "Invoice", "Amount"]
            .iter()
            .map(|&name| ColumnInfo {
                name: name.into(),
                data_type: if name == "Amount" { "Int64" } else { "Utf8" }.into(),
            })
            .collect(),
        rows: vec![
            vec![s("North"), s("Jan"), s("R-1"), CellValue::Int(100)],
            vec![s("North"), s("Feb"), s("R-2"), CellValue::Int(40)],
            vec![s("South"), s("Jan"), s("R-3"), CellValue::Int(7)],
            vec![s("North"), s("Jan"), s("R-4"), CellValue::Int(25)],
            vec![s("South"), CellValue::Null, s("R-5"), CellValue::Int(3)],
        ],
        ..DataTable::empty()
    }
}

fn pivot(source: &DataTable, group: &[String]) -> DataTable {
    let sql = pivot_sql("Month", PivotAgg::Sum, "Amount", group, &source.columns);
    crate::sql::run_query(source, &sql).unwrap().table
}

fn find(result: &DataTable, label: &str, column: &str) -> (usize, usize) {
    let col = result
        .columns
        .iter()
        .position(|c| c.name == column)
        .unwrap();
    let row = (0..result.row_count())
        .find(|&r| result.get(r, 0).map(|v| v.to_string()) == Some(label.into()))
        .unwrap();
    (row, col)
}

fn ids(table: &DataTable) -> Vec<String> {
    let col = table
        .columns
        .iter()
        .position(|c| c.name == "Invoice")
        .unwrap();
    (0..table.row_count())
        .map(|r| table.get(r, col).unwrap().to_string())
        .collect()
}

#[test]
fn a_pivot_value_opens_exactly_the_rows_it_sums() {
    let source = invoices();
    let group = vec!["Region".to_string()];
    let result = pivot(&source, &group);
    let drill = PivotDrill::new(source.clone(), "Month", PivotAgg::Sum, "Amount", &group);

    let (row, col) = find(&result, "North", "Jan");
    let rows = drill.source_rows(&result, row, col).unwrap();
    assert_eq!(
        ids(&rows),
        ["R-1", "R-4"],
        "source order, filtered by both labels"
    );
    assert_eq!(
        rows.columns, source.columns,
        "every source column, original types"
    );

    // A row without a month is in no pivot column, so it is in no drill.
    assert!(!result.columns.iter().any(|c| c.name == "NULL"));
    let (row, col) = find(&result, "South", "Jan");
    assert_eq!(ids(&drill.source_rows(&result, row, col).unwrap()), ["R-3"]);

    // No February sale in the south: nothing to open.
    let (row, col) = find(&result, "South", "Feb");
    assert_eq!(
        drill.source_rows(&result, row, col).err(),
        Some(DrillRefusal::NoRows)
    );
    // The row label itself is not a value.
    assert_eq!(
        drill.source_rows(&result, row, 0).err(),
        Some(DrillRefusal::RowLabel)
    );
}

#[test]
fn rows_that_no_longer_give_the_value_back_are_refused() {
    let source = invoices();
    let group = vec!["Region".to_string()];
    let mut result = pivot(&source, &group);
    let drill = PivotDrill::new(source, "Month", PivotAgg::Sum, "Amount", &group);
    let (row, col) = find(&result, "North", "Jan");
    result.rows[row][col] = CellValue::Int(999);
    assert_eq!(
        drill.source_rows(&result, row, col).err(),
        Some(DrillRefusal::Mismatch)
    );
}

#[test]
fn without_row_labels_the_inferred_grouping_is_used() {
    let mut source = invoices();
    // Drop Invoice so the inferred group (every other column) is just Region.
    source.columns.remove(2);
    for r in &mut source.rows {
        r.remove(2);
    }
    let result = pivot(&source, &[]);
    let drill = PivotDrill::new(source, "Month", PivotAgg::Sum, "Amount", &[]);
    assert_eq!(drill.group, ["Region"]);
    let (row, col) = find(&result, "North", "Jan");
    let rows = drill.source_rows(&result, row, col).unwrap();
    assert_eq!(rows.row_count(), 2);
}
