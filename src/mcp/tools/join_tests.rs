use super::*;
use crate::mcp::tools::{SnapshotDb, TableSnapshot};
use dbmaster::data::{CellValue, ColumnInfo, DataTable};
use serde_json::json;

#[test]
fn preflight_refuses_a_database_snapshot_even_with_equal_loaded_and_numeric_total() {
    let mut ctx = ToolContext::for_mcp(None, 4096, false, false, vec![], true, 0);
    let table = DataTable {
        columns: vec![ColumnInfo {
            name: "sku".into(),
            data_type: "Utf8".into(),
        }],
        rows: vec![vec![CellValue::String("A".into())]],
        total_rows: Some(1),
        ..DataTable::empty()
    };
    assert!(!table.is_partial());
    for (idx, db) in [
        (1, None),
        (
            2,
            Some(SnapshotDb {
                table: "main.stock".into(),
                connection: "fixture".into(),
                source: None,
                edited: false,
            }),
        ),
    ] {
        ctx.open_tabs.push(TableSnapshot {
            handle: format!("#{idx}"),
            display_name: format!("Source {idx}"),
            source_path: None,
            table: table.clone(),
            read_only: true,
            window: None,
            view_rows: None,
            db,
        });
    }
    let params = serde_json::from_value(json!({
        "sources": [{"open_tab":"#1"}, {"open_tab":"#2"}],
        "on":["sku"],
        "dry_run":true
    }))
    .unwrap();
    let error = run(&ctx, &params).unwrap_err();
    assert!(format!("{error:#}").contains("input 2 is a database page"));
}
