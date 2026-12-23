use super::*;
use crate::mcp::tools::{SnapshotDb, TableSnapshot};
use dbmaster::data::{CellValue, ColumnInfo};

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

fn marked_params(dry_run: bool) -> Params {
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
    let error = run(&ctx, &marked_params(false)).unwrap_err();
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
    let report = run(&ctx, &marked_params(true)).unwrap();
    assert_eq!(report["written"], json!(false));
    assert_eq!(report["rule_hits"], json!([[1]]));
    assert!(!ctx.export_dir.as_ref().unwrap().exists());
}

use crate::mcp::tools::ToolContext;

fn ctx() -> ToolContext {
    ToolContext::for_mcp(Some(1000), 65536, false, true, Vec::new(), false, 0)
}

fn params(dir: &std::path::Path, pivot: Option<PivotSpec>) -> Params {
    let csv = dir.join("sales.csv");
    std::fs::write(
        &csv,
        "region,month,sales\nNorth,Jan,10\nSouth,Jan,7\nNorth,Feb,12\n",
    )
    .unwrap();
    Params {
        out_path: dir.join("book.xlsx").display().to_string(),
        sheets: vec![SheetSpec {
            path: csv,
            open_tab: None,
            table: None,
            name: None,
            marks: vec![],
            row_rules: None,
        }],
        unlimited: false,
        dry_run: false,
        summary: false,
        pivot,
    }
}

#[test]
fn a_pivot_adds_its_sheet_after_the_data() {
    let dir = tempfile::tempdir().unwrap();
    let p = params(
        dir.path(),
        Some(PivotSpec {
            on: "month".into(),
            value: "sales".into(),
            agg: Some("max".into()),
            group: vec![],
        }),
    );
    let out = run(&ctx(), &p).unwrap();
    assert_eq!(out["sheets"], json!(["sales", "Pivot"]));
    use std::io::Read;
    let bytes = std::fs::read(dir.path().join("book.xlsx")).unwrap();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut xml = String::new();
    zip.by_name("xl/pivotTables/pivotTable1.xml")
        .unwrap()
        .read_to_string(&mut xml)
        .unwrap();
    assert!(xml.contains("subtotal=\"max\""), "{xml}");
}

#[test]
fn an_unknown_aggregate_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let p = params(
        dir.path(),
        Some(PivotSpec {
            on: "month".into(),
            value: "sales".into(),
            agg: Some("median".into()),
            group: vec![],
        }),
    );
    let e = run(&ctx(), &p).unwrap_err();
    assert!(format!("{e:#}").contains("pivot.agg"), "{e:#}");
}

#[test]
fn without_a_pivot_nothing_changes() {
    let dir = tempfile::tempdir().unwrap();
    let out = run(&ctx(), &params(dir.path(), None)).unwrap();
    assert_eq!(out["sheets"], json!(["sales"]));
}
