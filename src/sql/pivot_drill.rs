//! Drill from one pivot value back to the source rows behind it, like
//! double-clicking a pivot cell in a spreadsheet. The rows are selected by
//! DuckDB with the same grouping the pivot used, and the pivot's aggregate is
//! recomputed over them: rows that do not reproduce the value are refused
//! rather than shown as its explanation.

use anyhow::Result;

use crate::data::pivot::PivotAgg;
use crate::data::{CellValue, ColumnInfo, DataTable};
use crate::sql::{SqlWorkspace, TableOrigin, quote_ident};

/// What a local pivot was computed from. `source` is the snapshot the pivot
/// ran on (edits applied), so the drill-down sees the same rows.
#[derive(Debug, Clone)]
pub struct PivotDrill {
    pub source: DataTable,
    pub on: String,
    pub agg: PivotAgg,
    pub value: String,
    /// The row-label columns. When the pivot had none, DuckDB grouped by every
    /// column except `on` and `value`, so that list is stored instead.
    pub group: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DrillRefusal {
    /// The clicked column is a row label, not a pivot value.
    RowLabel,
    /// No source row belongs to this cell (the combination does not occur).
    NoRows,
    /// The selected rows do not give the cell's value back.
    Mismatch,
    Failed(String),
}

impl PivotDrill {
    pub fn new(source: DataTable, on: &str, agg: PivotAgg, value: &str, group: &[String]) -> Self {
        let group = if group.is_empty() {
            source
                .columns
                .iter()
                .map(|c| c.name.clone())
                .filter(|n| n != on && n != value)
                .collect()
        } else {
            group.to_vec()
        };
        Self {
            source,
            on: on.to_string(),
            agg,
            value: value.to_string(),
            group,
        }
    }

    pub fn is_row_label(&self, column: &str) -> bool {
        self.group.iter().any(|g| g == column)
    }

    /// The source rows behind `result[row][col]`, in source order.
    pub fn source_rows(
        &self,
        result: &DataTable,
        row: usize,
        col: usize,
    ) -> Result<DataTable, DrillRefusal> {
        let header = result
            .columns
            .get(col)
            .ok_or(DrillRefusal::NoRows)?
            .name
            .clone();
        if self.is_row_label(&header) {
            return Err(DrillRefusal::RowLabel);
        }
        let cell = result.get(row, col).cloned().unwrap_or(CellValue::Null);
        if cell == CellValue::Null && self.agg != PivotAgg::Count {
            return Err(DrillRefusal::NoRows);
        }
        let rows = self
            .query(result, row, &header)
            .map_err(|e| DrillRefusal::Failed(format!("{e:#}")))?;
        if rows.0.row_count() == 0 {
            return Err(DrillRefusal::NoRows);
        }
        if !same_value(&cell, &rows.1) {
            return Err(DrillRefusal::Mismatch);
        }
        Ok(rows.0)
    }

    fn query(
        &self,
        result: &DataTable,
        row: usize,
        header: &str,
    ) -> Result<(DataTable, CellValue)> {
        let row_id = unique_name("__octa_row", &self.source.columns);
        let mut source = self.source.clone();
        source.apply_edits();
        source.columns.push(ColumnInfo {
            name: row_id.clone(),
            data_type: "Int64".into(),
        });
        for (i, cells) in source.rows.iter_mut().enumerate() {
            cells.resize(source.columns.len() - 1, CellValue::Null);
            cells.push(CellValue::Int(i as i64));
        }
        // One row holding this result row's labels, typed as the pivot
        // returned them, so the comparison is DuckDB's and not text.
        let mut keys = DataTable::empty();
        let mut key_row = Vec::new();
        for name in &self.group {
            let idx = result
                .columns
                .iter()
                .position(|c| &c.name == name)
                .ok_or_else(|| anyhow::anyhow!("column {name} is missing from the pivot result"))?;
            keys.columns.push(result.columns[idx].clone());
            key_row.push(result.get(row, idx).cloned().unwrap_or(CellValue::Null));
        }
        keys.rows.push(key_row);

        let mut ws = SqlWorkspace::new()?;
        ws.set_active_table_summing(&source)?;
        ws.add_table("keys", &keys, TableOrigin::TabClone("pivot".into()))?;
        let mut on_pred = format!(
            // DuckDB names a pivot column after the value's text and leaves
            // NULL out of the columns, so a NULL row never belongs to a cell.
            "CAST(d.{} AS VARCHAR) = '{}'",
            quote_ident(&self.on),
            header.replace('\'', "''")
        );
        for name in &self.group {
            on_pred.push_str(&format!(
                " AND d.{0} IS NOT DISTINCT FROM k.{0}",
                quote_ident(name)
            ));
        }
        let matched = format!(
            "SELECT d.* FROM data d, keys k WHERE {on_pred} ORDER BY d.{}",
            quote_ident(&row_id)
        );
        let mut table = ws
            .execute(&format!(
                "SELECT * EXCLUDE ({}) FROM ({matched})",
                quote_ident(&row_id)
            ))?
            .table;
        if table.columns.len() == self.source.columns.len() {
            table.columns = self.source.columns.clone();
        }
        let aggregate = crate::data::times::sql_aggregate(
            self.agg.sql_fn(),
            &quote_ident(&self.value),
            crate::data::times::kind_of(&self.source.columns, &self.value),
            None,
        );
        let check = ws
            .execute(&format!("SELECT {aggregate} FROM ({matched})"))?
            .table;
        let value = check.get(0, 0).cloned().unwrap_or(CellValue::Null);
        Ok((table, value))
    }
}

fn unique_name(base: &str, columns: &[ColumnInfo]) -> String {
    let mut name = base.to_string();
    while columns.iter().any(|c| c.name == name) {
        name.push('_');
    }
    name
}

/// The pivot's cell and the recomputed aggregate. Floats may differ in the
/// last bits because DuckDB adds them in another order.
fn same_value(a: &CellValue, b: &CellValue) -> bool {
    if a == b {
        return true;
    }
    if let (Some(x), Some(y)) = (number(a), number(b)) {
        return (x - y).abs() <= 1e-9 * x.abs().max(y.abs()).max(1.0);
    }
    a.to_string() == b.to_string()
}

fn number(cell: &CellValue) -> Option<f64> {
    match cell {
        CellValue::Int(i) => Some(*i as f64),
        CellValue::Float(f) => Some(*f),
        CellValue::String(s) => s.parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
#[path = "pivot_drill_tests.rs"]
mod tests;
