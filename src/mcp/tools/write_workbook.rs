//! MCP tool: `write_workbook` - write several tables into one `.xlsx`, one
//! worksheet per entry.
//!
//! A **write** tool: it is in `WRITE_TOOL_NAMES`, removed under
//! `--mcp-read-only`, and bails on a read-only context. The writing is
//! `excel_reader::write_workbook`, shared with the GUI dialog and the CLI's
//! `--to-workbook`, so sheet naming cannot diverge between the three.
//! An optional `pivot` adds a native Excel pivot table over the first sheet
//! (`xlsx_pivot`, also behind the Pivot dialog and `--pivot-on`).

use std::path::Path;

use anyhow::Context;
use rmcp::ErrorData as McpError;
use rmcp::model::{CallToolResult, ContentBlock};
use serde::Deserialize;
use serde_json::{Value, json};

use dbmaster::data::DataTable;
use dbmaster::formats::excel_reader::{write_workbook, write_workbook_with_pivot};
use dbmaster::formats::write_options::XlsxOptions;
use dbmaster::formats::xlsx_pivot::ExcelPivot;

use crate::cli::workbook::marks::{self, MarkSpec, RowMark, RowRule};
use crate::mcp::OctaMcpServer;

use super::{ToolContext, source_from};

pub const DESCRIPTION: &str = "Write several tables into ONE .xlsx workbook, one worksheet \
per entry. Each sheet names a source: `path` (any readable file) or `open_tab` (in-GUI \
assistant only), plus an optional sheet `name` (default: the file stem or tab name). Sheet \
names are corrected to Excel's rules automatically - at most 31 characters, no forbidden \
punctuation, duplicates numbered - so a write cannot produce a workbook Excel refuses to \
open. Each sheet can use `marks` for exact text or `row_rules` for AND/OR groups. Marked \
reports require complete inputs and a new local .xlsx path. `dry_run` returns first-match \
counts for each rule and sheet without writing the workbook. Optional `pivot` adds a real Excel pivot table over the FIRST sheet, on a sheet of its own \
after the data: `on` (column whose values become the pivot's columns), `value` (column to \
aggregate), `agg` (sum, count, avg, min, max; default sum), `group` (row fields; default \
every other column). Excel builds the pivot's numbers when it opens the file; other programs \
may show it empty until refreshed. Use the `pivot` tool to compute the numbers instead.";

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PivotSpec {
    /// Column whose distinct values become the pivot's columns.
    pub on: String,
    /// Column the pivot aggregates.
    pub value: String,
    /// sum (default), count, avg, min or max.
    #[serde(default)]
    pub agg: Option<String>,
    /// Row fields. Default: every column except `on` and `value`.
    #[serde(default)]
    pub group: Vec<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SheetSpec {
    /// Source file for this sheet. Omit when using `open_tab`.
    #[serde(default)]
    pub path: std::path::PathBuf,
    /// Open tab name, `@active`, or a handle such as `#2`, instead of `path`.
    #[serde(default)]
    pub open_tab: Option<String>,
    /// Inner table/sheet name for a multi-table source file.
    #[serde(default)]
    pub table: Option<String>,
    /// Worksheet name. Default: the file stem or the tab name.
    #[serde(default)]
    pub name: Option<String>,
    /// Fill rows matching exact text, in first-match priority order.
    #[serde(default)]
    pub(crate) marks: Vec<RowMark>,
    /// Optional AND/OR rules, in first-match priority order. Not combined with marks on this sheet.
    pub(crate) row_rules: Option<Vec<RowRule>>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct Params {
    /// Destination `.xlsx` path.
    pub out_path: String,
    /// One entry per worksheet, in workbook order. At least one.
    pub sheets: Vec<SheetSpec>,
    /// Read full files instead of using the initial-load cap. Does not reload open tabs.
    #[serde(default)]
    pub unlimited: bool,
    /// Inspect the per-rule counts for marked sheets without writing the output.
    #[serde(default)]
    pub dry_run: bool,
    /// With marks or row_rules, put a `Summary` sheet first: per sheet its
    /// name, rows, matched rows and hits per rule. Names sheets only, never
    /// the source paths.
    #[serde(default)]
    pub summary: bool,

    /// A native Excel pivot table over the first sheet.
    #[serde(default)]
    pub pivot: Option<PivotSpec>,
}

pub fn run(ctx: &ToolContext, p: &Params) -> anyhow::Result<Value> {
    if ctx.read_only {
        anyhow::bail!("writes are disabled for this session (read-only server or profile)");
    }
    if p.sheets.is_empty() {
        anyhow::bail!("`sheets` needs at least one entry");
    }
    let pivot = match &p.pivot {
        None => None,
        Some(spec) => Some(ExcelPivot {
            on: spec.on.clone(),
            value: spec.value.clone(),
            agg: match spec.agg.as_deref() {
                None => dbmaster::data::pivot::PivotAgg::Sum,
                Some(a) => dbmaster::data::pivot::PivotAgg::parse(a).ok_or_else(|| {
                    anyhow::anyhow!("`pivot.agg` must be sum, count, avg, min or max")
                })?,
            },
            group: spec.group.clone(),
        }),
    };

    if pivot.is_some()
        && (p.summary
            || p.sheets
                .iter()
                .any(|s| !s.marks.is_empty() || s.row_rules.is_some()))
    {
        anyhow::bail!("Pivot and marks require separate workbooks");
    }
    let specs = p
        .sheets
        .iter()
        .map(|sheet| MarkSpec::new(&sheet.marks, sheet.row_rules.as_deref()))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let marked = specs.iter().any(|spec| spec.is_marked());
    let has_legacy = specs.iter().any(|spec| spec.is_exact());
    if p.dry_run && !marked {
        anyhow::bail!("dry_run requires marks or row_rules on at least one sheet");
    }
    if p.summary && !marked {
        anyhow::bail!("summary requires marks or row_rules on at least one sheet");
    }
    let out = Path::new(&p.out_path);
    if marked {
        marks::require_local_xlsx(out)?;
    }
    let _guard = p
        .unlimited
        .then(|| dbmaster::formats::InitialLoadRowsGuard::new(usize::MAX));

    let mut tables: Vec<DataTable> = Vec::with_capacity(p.sheets.len());
    let mut styles = Vec::with_capacity(p.sheets.len());
    let mut rows = Vec::with_capacity(p.sheets.len());
    let mut names: Vec<String> = Vec::with_capacity(p.sheets.len());
    let mut counts = Vec::with_capacity(p.sheets.len());
    let mut previews = Vec::new();
    let mut summaries = Vec::new();
    for (i, (sheet, spec)) in p.sheets.iter().zip(specs).enumerate() {
        let source = source_from(&sheet.open_tab, &sheet.path, &sheet.table);
        let mut table = ctx.resolve(&source)?;
        let plan = (|| {
            if marked {
                // Database snapshots can flag a page even when the numeric
                // total equals the loaded count. The resolver knows it.
                if ctx.take_loaded_rows_note().is_some() {
                    anyhow::bail!("cannot make a marked workbook from a database page; load the full result first");
                }
                marks::require_complete(&table)?;
            }
            spec.compile(&table)
        })().with_context(|| format!("marking sheet {} (use unlimited for capped file reads)", i + 1))?;
        rows.push(table.row_count());
        names.push(match &sheet.name {
            Some(n) if !n.trim().is_empty() => n.clone(),
            _ => sheet
                .open_tab
                .clone()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    sheet
                        .path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                })
                .unwrap_or_else(|| "Sheet".to_string()),
        });
        if p.dry_run {
            previews.push(plan.preview(&table));
        } else {
            if p.summary {
                summaries.push((table.row_count(), plan.preview(&table)));
            }
            let (style, count) = plan.apply(&mut table);
            styles.push(style);
            counts.push(count);
            tables.push(table);
        }
    }
    let mut taken: Vec<String> = Vec::new();
    // The Summary sheet takes its name first, as on the command line.
    if p.summary && !p.dry_run {
        let _ = dbmaster::formats::xlsx_style::sanitize_sheet_name("Summary", &mut taken);
    }
    let sheet_names: Vec<String> = names
        .iter()
        .map(|n| dbmaster::formats::xlsx_style::sanitize_sheet_name(n, &mut taken))
        .collect();
    if p.dry_run {
        return Ok(json!({
            "dry_run": true,
            "written": false,
            "path": p.out_path,
            "sheets": sheet_names,
            "rows": rows,
            "matched_rows": previews.iter().map(|p| p.matched_rows).collect::<Vec<_>>(),
            "rule_hits": previews.into_iter().map(|p| p.rule_hits).collect::<Vec<_>>(),
        }));
    }

    let summary_table;
    let mut sheets: Vec<_> = names
        .iter()
        .zip(&tables)
        .zip(&styles)
        .map(|((name, table), style)| (name.clone(), table, style.as_ref()))
        .collect();
    let mut sheet_names = sheet_names;
    if p.summary {
        summary_table = crate::cli::workbook::summary_sheet(&sheet_names, &summaries);
        sheets.insert(0, ("Summary".to_string(), &summary_table, None));
        sheet_names.insert(0, "Summary".to_string());
    }
    let written = if marked {
        let path = ctx.resolve_write_path(out)?;
        marks::write_new(&path, &sheets)?;
        path.display().to_string()
    } else {
        let dest = ctx.resolve_write_dest(out)?;
        match &pivot {
            Some(pv) => {
                write_workbook_with_pivot(dest.path(), &sheets, &XlsxOptions::default(), pv)?
            }
            None => write_workbook(dest.path(), &sheets)?,
        }
        dest.finish()?
    };
    if pivot.is_some() {
        sheet_names.push(dbmaster::formats::xlsx_style::sanitize_sheet_name(
            dbmaster::formats::xlsx_pivot::PIVOT_SHEET,
            &mut taken,
        ));
    }
    let mut report = json!({"path": written, "sheets": sheet_names, "rows": rows});
    if has_legacy {
        report["marked_rows"] = json!(counts);
    }
    Ok(report)
}

pub async fn handle(server: &OctaMcpServer, p: Params) -> Result<CallToolResult, McpError> {
    let ctx = server.tool_context();
    let payload = tokio::task::spawn_blocking(move || super::say_if_partial(|| run(&ctx, &p)))
        .await
        .map_err(|e| McpError::internal_error(format!("join error: {e:#}"), None))?
        .map_err(|e| McpError::invalid_params(format!("write_workbook failed: {e:#}"), None))?;
    Ok(CallToolResult::success(vec![ContentBlock::text(
        payload.to_string(),
    )]))
}

#[cfg(test)]
#[path = "write_workbook_tests.rs"]
mod tests;
