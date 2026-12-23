//! `dbmaster --to-workbook OUT.xlsx FILE...` - write several inputs into one
//! Excel workbook, one worksheet per input.
//!
//! With `--pivot-on COL --pivot-value COL` a native Excel pivot table over the
//! first input's sheet is added on a sheet of its own (`xlsx_pivot`), and one
//! input is enough.
//!
//! The GUI's File > Export workbook does the same for open tabs; both call
//! `excel_reader::write_workbook`, so the sheet-naming rules cannot differ.
//! Sheet names come from the file stems and are corrected by
//! `sanitize_sheet_name` (31 characters, no forbidden punctuation, duplicates
//! numbered), which is what makes two inputs called `2024/q1.csv` and
//! `2024-q1.csv` land as distinct sheets rather than failing the write.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use dbmaster::data::DataTable;
use dbmaster::formats::excel_reader::{write_workbook, write_workbook_with_pivot};
use dbmaster::formats::write_options::XlsxOptions;
use dbmaster::formats::xlsx_pivot::ExcelPivot;
use serde_json::json;

#[path = "workbook_marks.rs"]
pub(crate) mod marks;

/// One row per sheet: its name, rows, matched rows and the hits of every
/// rule, in rule order. Sheet names only, so the summary can be passed on
/// without revealing where the inputs live.
pub(crate) fn summary_sheet(
    names: &[String],
    previews: &[(usize, marks::MarkPreview)],
) -> DataTable {
    use dbmaster::data::{CellValue, ColumnInfo};
    let rules = previews
        .iter()
        .map(|(_, p)| p.rule_hits.len())
        .max()
        .unwrap_or(0);
    let col = |name: String, data_type: &str| ColumnInfo {
        name,
        data_type: data_type.into(),
    };
    let mut columns = vec![
        col("sheet".into(), "Utf8"),
        col("rows".into(), "Int64"),
        col("matched_rows".into(), "Int64"),
    ];
    columns.extend((1..=rules).map(|i| col(format!("rule_{i}"), "Int64")));
    let rows = names
        .iter()
        .zip(previews)
        .map(|(name, (rows, p))| {
            let mut row = vec![
                CellValue::String(name.clone()),
                CellValue::Int(*rows as i64),
                CellValue::Int(p.matched_rows as i64),
            ];
            row.extend(
                (0..rules).map(|i| CellValue::Int(p.rule_hits.get(i).copied().unwrap_or(0) as i64)),
            );
            row
        })
        .collect();
    DataTable {
        columns,
        rows,
        ..DataTable::empty()
    }
}

fn sheet_stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Sheet".into())
}

pub(crate) fn run(
    out: PathBuf,
    inputs: Vec<PathBuf>,
    exact: &[marks::RowMark],
    rule_file: Option<&Path>,
    dry_run: bool,
    summary: bool,
    pivot: Option<ExcelPivot>,
) -> Result<()> {
    let groups = rule_file.map(marks::read_rule_file).transpose()?;
    let spec = marks::MarkSpec::new(exact, groups.as_deref())?;
    let marked = spec.is_marked();
    if dry_run && !marked {
        bail!("mark preview requires a marked workbook");
    }
    if inputs.is_empty() {
        bail!("--to-workbook needs at least one input file");
    }
    if marked && pivot.is_some() {
        bail!("Pivot and row marks require separate workbooks");
    }
    if inputs.len() < 2 && !marked && pivot.is_none() {
        bail!(
            "--to-workbook needs at least two input files (one sheet each), or one \
             with --pivot-on and --pivot-value; for a single file use --convert"
        );
    }
    if marked {
        marks::require_local_xlsx(&out)?;
    } else if out.extension().and_then(|e| e.to_str()).unwrap_or_default() != "xlsx" {
        bail!("--to-workbook writes .xlsx; got {}", out.display());
    }

    // Validate every sheet before writing. A preview does not need to retain
    // any of the tables, only the per-sheet numbers.
    let mut tables: Vec<DataTable> = Vec::with_capacity(inputs.len());
    let mut styles = Vec::with_capacity(inputs.len());
    let mut reports = Vec::new();
    let mut previews = Vec::new();
    let mut taken = Vec::new();
    for path in &inputs {
        let mut table = super::read_table(path)?;
        let plan = (|| {
            if marked {
                marks::require_complete(&table)?;
            }
            spec.compile(&table)
        })()
        .with_context(|| {
            format!(
                "marking {} (use --rows all for capped reads)",
                path.display()
            )
        })?;
        if dry_run {
            let name =
                dbmaster::formats::xlsx_style::sanitize_sheet_name(&sheet_stem(path), &mut taken);
            let summary = plan.preview(&table);
            reports.push(json!({
                "input": path.display().to_string(),
                "sheet": name,
                "rows": table.row_count(),
                "matched_rows": summary.matched_rows,
                "rule_hits": summary.rule_hits,
            }));
        } else {
            if summary {
                previews.push((table.row_count(), plan.preview(&table)));
            }
            styles.push(plan.apply(&mut table).0);
            tables.push(table);
        }
    }
    if dry_run {
        println!(
            "{}",
            json!({"dry_run": true, "written": false, "path": out.display().to_string(), "sheets": reports})
        );
        return Ok(());
    }

    let names: Vec<_> = inputs.iter().map(|path| sheet_stem(path)).collect();

    let sheets: Vec<_> = names
        .iter()
        .zip(&tables)
        .zip(&styles)
        .map(|((n, t), style)| (n.clone(), t, style.as_ref()))
        .collect();

    // The Summary sheet goes first and takes its name before the inputs do,
    // so its rows name each sheet as the workbook will show it.
    let summary_table;
    let mut sheets = sheets;
    let mut taken: Vec<String> = Vec::new();
    if summary {
        let _ = dbmaster::formats::xlsx_style::sanitize_sheet_name("Summary", &mut taken);
        let shown: Vec<String> = names
            .iter()
            .map(|n| dbmaster::formats::xlsx_style::sanitize_sheet_name(n, &mut taken))
            .collect();
        summary_table = summary_sheet(&shown, &previews);
        sheets.insert(0, ("Summary".to_string(), &summary_table, None));
    }
    if marked {
        marks::write_new(&out, &sheets)?;
    } else {
        match &pivot {
            Some(p) => write_workbook_with_pivot(&out, &sheets, &XlsxOptions::default(), p)?,
            None => write_workbook(&out, &sheets)?,
        }
    }

    // Headerless `input\tsheet\trows`, matching --partition-by's listing: a
    // plain record of what was written, not a data table.
    let mut taken: Vec<String> = Vec::new();
    if summary {
        let _ = dbmaster::formats::xlsx_style::sanitize_sheet_name("Summary", &mut taken);
    }
    for ((path, name), table) in inputs.iter().zip(names.iter()).zip(tables.iter()) {
        let sheet = dbmaster::formats::xlsx_style::sanitize_sheet_name(name, &mut taken);
        println!("{}\t{}\t{}", path.display(), sheet, table.row_count());
    }
    if pivot.is_some() {
        let sheet = dbmaster::formats::xlsx_style::sanitize_sheet_name(
            dbmaster::formats::xlsx_pivot::PIVOT_SHEET,
            &mut taken,
        );
        println!("pivot\t{sheet}\t");
    }
    Ok(())
}
