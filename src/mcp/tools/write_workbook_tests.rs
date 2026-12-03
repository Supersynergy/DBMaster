use super::*;
use crate::mcp::tools::{SnapshotDb, TableSnapshot};
use octa::data::{CellValue, ColumnInfo};

fn snapshot() -> TableSnapshot {
    TableSnapshot {
        handle: "#1".into(),
        display_name: "Invoices".into(),
        source_path: None,
        table: DataTable {
            columns: vec![ColumnInfo {
                name: "Status".into(),
                data_type: "Utf8".into(),
            }],
            rows: vec![vec![CellValue::String("Open".into())]],
            ..DataTable::empty()
        },
        read_only: false,
        window: None,
        view_rows: None,
        db: None,
    }
}

fn params(dry_run: bool) -> Params {
    serde_json::from_value(json!({
        "out_path": "exceptions.xlsx",
        "dry_run": dry_run,
        "sheets": [{
            "open_tab": "#1",
            "row_rules": [{"colour": "red", "conditions": [
                {"column": "Status", "op": "eq", "value": "Open"}
            ]}],
        }],
    }))
    .unwrap()
}

#[test]
fn compound_report_refuses_a_database_page_even_if_total_equals_loaded() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ctx = ToolContext::for_mcp(None, 4096, false, false, vec![], false, 0);
    let mut snap = snapshot();
    snap.table.total_rows = Some(1);
    assert!(!snap.table.is_partial());
    snap.db = Some(SnapshotDb {
        table: "main.invoices".into(),
        connection: "fixture".into(),
        source: None,
        edited: false,
    });
    ctx.open_tabs.push(snap);
    ctx.restrict_filesystem = true;
    ctx.export_dir = Some(tmp.path().join("never-created"));
    let error = run(&ctx, &params(false)).unwrap_err();
    assert!(format!("{error:#}").contains("database page"));
    assert!(!ctx.export_dir.as_ref().unwrap().exists());
}

#[test]
fn compound_preview_does_not_resolve_or_create_the_chat_export_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let mut ctx = ToolContext::for_mcp(None, 4096, false, false, vec![], false, 0);
    ctx.restrict_filesystem = true;
    ctx.export_dir = Some(tmp.path().join("never-created"));
    ctx.open_tabs.push(snapshot());
    let report = run(&ctx, &params(true)).unwrap();
    assert_eq!(report["written"], json!(false));
    assert_eq!(report["rule_hits"], json!([[1]]));
    assert!(!ctx.export_dir.as_ref().unwrap().exists());
}
