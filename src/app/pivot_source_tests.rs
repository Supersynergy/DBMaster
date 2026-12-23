use super::*;
use crate::app::state::OctaApp;
use dbmaster::data::pivot::{PivotAgg, pivot_sql};
use dbmaster::data::{CellValue, ColumnInfo, DataTable};
use dbmaster::ui::settings::AppSettings;

fn sales() -> DataTable {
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
            vec![s("South"), s("Jan"), s("R-2"), CellValue::Int(7)],
            vec![s("North"), s("Jan"), s("R-3"), CellValue::Int(25)],
        ],
        ..DataTable::empty()
    }
}

#[test]
fn a_pivot_value_opens_its_invoices_in_a_new_tab_and_labels_are_greyed() {
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        AppSettings::default().icon_variant,
    );
    app.tabs[0].table = sales();
    app.tabs[0].table_state.selected_cell = Some((0, 3));
    assert_eq!(
        app.selected_pivot_source().unwrap_err(),
        "greyed.pivot_only"
    );

    let group = vec!["Region".to_string()];
    let sql = pivot_sql(
        "Month",
        PivotAgg::Sum,
        "Amount",
        &group,
        &app.tabs[0].table.columns,
    );
    let drill = PivotDrill::new(
        app.tabs[0].table.clone(),
        "Month",
        PivotAgg::Sum,
        "Amount",
        &group,
    );
    let before = app.tabs.len();
    app.open_reshape_tab_local(&sql, "Pivot", "dialog.pv_failed", None, None);
    app.attach_pivot_drill(before, Some(drill));
    let pivot = app.active_tab;
    assert_eq!(pivot, 1);

    let result = &app.tabs[pivot].table;
    let north = (0..result.row_count())
        .find(|&r| result.get(r, 0) == Some(&CellValue::String("North".into())))
        .unwrap();
    let jan = result.columns.iter().position(|c| c.name == "Jan").unwrap();
    app.tabs[pivot].table_state.selected_cell = Some((north, 0));
    assert_eq!(
        app.selected_pivot_source().unwrap_err(),
        "greyed.pivot_row_label"
    );

    app.tabs[pivot].table_state.selected_cell = Some((north, jan));
    app.show_selected_pivot_source();
    assert_eq!(app.tabs.len(), 3);
    let opened = &app.tabs[app.active_tab];
    assert_eq!(opened.table.row_count(), 2);
    assert_eq!(
        opened.table.get(0, 2),
        Some(&CellValue::String("R-1".into()))
    );
    assert_eq!(
        opened.table.get(1, 2),
        Some(&CellValue::String("R-3".into()))
    );
    assert!(opened.pivot_drill.is_none(), "the source rows are no pivot");
    assert_eq!(
        app.tabs[0].table.row_count(),
        3,
        "the source tab is untouched"
    );
}

#[test]
fn every_pivot_total_matches_its_source_rows_after_the_source_filter_changes() {
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        AppSettings::default().icon_variant,
    );
    let s = |v: &str| CellValue::String(v.into());
    app.tabs[0].table = DataTable {
        columns: ["Region", "Month", "Amount"]
            .iter()
            .map(|&name| ColumnInfo {
                name: name.into(),
                data_type: if name == "Amount" { "Int64" } else { "Utf8" }.into(),
            })
            .collect(),
        rows: (0..60i64)
            .map(|i| {
                vec![
                    s(["North", "South", "East"][(i % 3) as usize]),
                    s(["Jan", "Feb", "Mar", "Apr"][(i % 4) as usize]),
                    CellValue::Int(i * 7 % 23),
                ]
            })
            .collect(),
        ..DataTable::empty()
    };
    let group = vec!["Region".to_string()];
    let sql = pivot_sql(
        "Month",
        PivotAgg::Sum,
        "Amount",
        &group,
        &app.tabs[0].table.columns,
    );
    let drill = PivotDrill::new(
        app.tabs[0].table.clone(),
        "Month",
        PivotAgg::Sum,
        "Amount",
        &group,
    );
    let before = app.tabs.len();
    app.open_reshape_tab_local(&sql, "Pivot", "dialog.pv_failed", None, None);
    app.attach_pivot_drill(before, Some(drill));
    let pivot = app.active_tab;

    // Change the source tab afterwards: filter it down and edit a cell.
    app.tabs[0].filtered_rows = vec![0, 1, 2];
    app.tabs[0].table.rows[0][2] = CellValue::Int(10_000);

    let result = app.tabs[pivot].table.clone();
    let drill = app.tabs[pivot].pivot_drill.clone().unwrap();
    let mut checked = 0;
    for row in 0..result.row_count() {
        for col in 1..result.col_count() {
            let rows = drill.source_rows(&result, row, col).unwrap();
            let sum: i64 = (0..rows.row_count())
                .map(|r| match rows.get(r, 2) {
                    Some(CellValue::Int(n)) => *n,
                    other => panic!("{other:?}"),
                })
                .sum();
            // DuckDB sums Int64 as HUGEINT, which arrives as exact digits.
            let cell: f64 = result
                .get(row, col)
                .map(|v| v.to_string())
                .unwrap_or_default()
                .parse()
                .unwrap_or_else(|e| panic!("row {row} col {col}: {e}"));
            assert_eq!(sum as f64, cell, "row {row} col {col}");
            checked += 1;
        }
    }
    // 3 regions x 4 months, every one reproduced from the rows it came from.
    assert_eq!(checked, 12);
}
