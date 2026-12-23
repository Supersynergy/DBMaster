//! Weighted preflight for the shared-key join used by CLI and MCP.
//! Use the same input casts and SQL USING joins on groups of key tuples
//! instead of materialising the result's row pairs or its payload columns.

use std::collections::HashSet;

use anyhow::{Context, Result, bail};
use serde::Serialize;

use super::{JoinType, compared, join_source, key_columns, keyword, text_keys};
use crate::data::{CellValue, DataTable};
use crate::sql::{SqlWorkspace, TableOrigin, quote_ident};

#[derive(Debug, Serialize)]
pub struct SourceCounts {
    pub rows: String,
    pub null_key_rows: String,
    pub repeated_keys: String,
}

#[derive(Debug, Serialize)]
pub struct StepCounts {
    pub right_input: usize,
    pub left_rows: String,
    pub right_rows: String,
    pub left_unmatched: String,
    pub right_unmatched: String,
    pub result_rows: String,
}

#[derive(Debug, Serialize)]
pub struct JoinPreflight {
    pub dry_run: bool,
    pub how: &'static str,
    pub keys: Vec<String>,
    pub inputs: Vec<SourceCounts>,
    pub steps: Vec<StepCounts>,
    pub result_rows: String,
}

fn projection(table: &DataTable, keys: &[String]) -> Result<DataTable> {
    let mut names = HashSet::with_capacity(table.col_count());
    for c in &table.columns {
        if !names.insert(c.name.to_ascii_lowercase()) {
            bail!("ambiguous join column {:?}", c.name);
        }
    }
    let cols = keys
        .iter()
        .map(|key| {
            table
                .columns
                .iter()
                .position(|c| c.name.eq_ignore_ascii_case(key))
                .with_context(|| format!("join key {key:?} was not found"))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(DataTable {
        columns: cols.iter().map(|&c| table.columns[c].clone()).collect(),
        rows: (0..table.row_count())
            .map(|row| {
                cols.iter()
                    .map(|&col| table.get(row, col).cloned().unwrap_or(CellValue::Null))
                    .collect()
            })
            .collect(),
        ..DataTable::empty()
    })
}

fn total(relation: &str, weight: &str) -> String {
    format!("(SELECT COALESCE(SUM({weight}), 0)::VARCHAR FROM {relation})")
}

fn unmatched(left: &str, right: &str, keys: &str, weight: &str) -> String {
    format!(
        "(SELECT COALESCE(SUM(l.{weight}), 0)::VARCHAR FROM {left} l
          ANTI JOIN {right} r USING ({keys}))"
    )
}

fn sql(count: usize, keys: &[String], how: JoinType, as_text: &[&String]) -> String {
    let quoted: Vec<_> = keys.iter().map(|key| quote_ident(key)).collect();
    let key_list = quoted.join(", ");
    let has_null = quoted
        .iter()
        .map(|key| format!("{key} IS NULL"))
        .collect::<Vec<_>>()
        .join(" OR ");
    let weight = (0..)
        .map(|i| format!("__octa_weight_{i}"))
        .find(|w| keys.iter().all(|k| !k.eq_ignore_ascii_case(w)))
        .expect("finite list of join keys");

    let mut ctes = Vec::with_capacity(2 * count - 1);
    let mut inputs = Vec::with_capacity(count);
    let mut steps = Vec::with_capacity(count - 1);
    for i in 0..count {
        let input = i + 1;
        let g = format!("g{i}");
        let source = join_source(&format!("src{i}"), as_text);
        ctes.push(format!(
            "{g} AS MATERIALIZED (
                SELECT {key_list}, COUNT(*)::HUGEINT AS {weight}
                FROM {source} GROUP BY {key_list}
            )"
        ));
        inputs.push(format!(
            "{} AS input{input}_rows,
              (SELECT COALESCE(SUM({weight}) FILTER (WHERE {has_null}), 0)::VARCHAR FROM {g}) AS input{input}_null,
              (SELECT COUNT(*) FILTER (WHERE {weight} > 1 AND NOT ({has_null}))::VARCHAR FROM {g}) AS input{input}_repeated",
            total(&g, &weight),
        ));
        if i == 0 {
            continue;
        }

        // Preserve DuckDB's USING output key, including which side supplies
        // it in an outer join. Re-group after the step to merge coerced keys
        // and carry their weight without building any repeated payload rows.
        let left = if i == 1 {
            "g0".to_string()
        } else {
            format!("carry{}", i - 1)
        };
        let next = format!("carry{i}");
        let product = if matches!(how, JoinType::Semi | JoinType::Anti) {
            format!("l.{weight}")
        } else {
            format!("COALESCE(l.{weight}, 1) * COALESCE(r.{weight}, 1)")
        };
        ctes.push(format!(
            "{next} AS MATERIALIZED (
                SELECT {key_list}, SUM({product}) AS {weight}
                FROM {left} l {} {g} r USING ({key_list})
                GROUP BY {key_list}
            )",
            keyword(how),
        ));
        steps.push(format!(
            "{} AS step{input}_left, {} AS step{input}_right,
             {} AS step{input}_left_unmatched, {} AS step{input}_right_unmatched,
             {} AS step{input}_rows",
            total(&left, &weight),
            total(&g, &weight),
            unmatched(&left, &g, &key_list, &weight),
            unmatched(&g, &left, &key_list, &weight),
            total(&next, &weight),
        ));
    }
    // A single row of scalar counts never hits the source row cap or
    // needs a process-wide change to what concurrent readers can load.
    inputs.extend(steps);
    format!("WITH {} SELECT {}", ctes.join(", "), inputs.join(", "))
}

fn read_report(
    table: &DataTable,
    n: usize,
    keys: &[String],
    how: JoinType,
) -> Result<JoinPreflight> {
    if table.row_count() != 1 || table.col_count() != 3 * n + 5 * (n - 1) {
        bail!("join preflight did not return all input and step counts");
    }
    let count = |col| -> Result<String> {
        match table.get(0, col).context("missing join preflight count")? {
            CellValue::String(value)
                if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) =>
            {
                Ok(value.clone())
            }
            _ => bail!("invalid join preflight count"),
        }
    };
    let mut inputs = Vec::with_capacity(n);
    let mut steps = Vec::with_capacity(n - 1);
    for i in 0..n {
        let col = i * 3;
        inputs.push(SourceCounts {
            rows: count(col)?,
            null_key_rows: count(col + 1)?,
            repeated_keys: count(col + 2)?,
        });
    }
    for i in 0..(n - 1) {
        let col = 3 * n + i * 5;
        steps.push(StepCounts {
            right_input: i + 2,
            left_rows: count(col)?,
            right_rows: count(col + 1)?,
            left_unmatched: count(col + 2)?,
            right_unmatched: count(col + 3)?,
            result_rows: count(col + 4)?,
        });
    }
    let result_rows = steps
        .last()
        .context("missing join preflight step")?
        .result_rows
        .clone();
    Ok(JoinPreflight {
        dry_run: true,
        how: how.id(),
        keys: keys.to_vec(),
        inputs,
        steps,
        result_rows,
    })
}

/// Counts the same left-to-right equality JOIN as join_tables. All counts
/// are decimal strings to preserve precision in JSON clients. The grouped
/// query scans only keys, and a result larger than HUGEINT fails explicitly.
pub fn preflight_join_tables(
    tables: &[(&str, &DataTable)],
    keys: &[String],
    how: JoinType,
) -> Result<JoinPreflight> {
    if tables.len() < 2 || keys.is_empty() {
        bail!("join preview needs at least two tables and one key");
    }
    if how == JoinType::AsOf {
        bail!("join preview supports equality joins, not asof");
    }
    let mut unique = HashSet::with_capacity(keys.len());
    if !keys.iter().all(|k| unique.insert(k.to_ascii_lowercase())) {
        bail!("declare each join key only once");
    }
    for (i, (_, table)) in tables.iter().enumerate() {
        if table.is_partial() {
            bail!(
                "input {} is partial; load all rows before the join preview",
                i + 1
            );
        }
    }
    let projected = tables
        .iter()
        .enumerate()
        .map(|(i, (_, table))| projection(table, keys).with_context(|| format!("input {}", i + 1)))
        .collect::<Result<Vec<_>>>()?;
    // On the clocks the join itself compares by, or the counts are not its own.
    let plain: Vec<&DataTable> = projected.iter().collect();
    let on_one = compared(&plain, &key_columns(&plain, keys));
    let tables: Vec<(&str, &DataTable)> = tables
        .iter()
        .zip(&on_one)
        .map(|((name, _), table)| (*name, &**table))
        .collect();
    let as_text = text_keys(&tables, keys);
    let mut ws = SqlWorkspace::new()?;
    ws.execute("SET threads = 2")?;
    for (i, (_, table)) in tables.iter().enumerate() {
        ws.add_table(&format!("src{i}"), table, TableOrigin::ActiveTab)?;
    }
    let out = ws
        .execute(&sql(tables.len(), keys, how, &as_text))
        .context("counting join groups with exact integers")?;
    read_report(&out.table, tables.len(), keys, how)
}
