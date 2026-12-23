//! Count complete equality joins without expanding the matching row pairs.

use std::sync::Arc;

use anyhow::{Context, Result, bail};

use super::{JoinCond, JoinOp, JoinType, compared_pair, operands};
use crate::data::DataTable;
use crate::sql::{JobQuery, SqlWorkspace, TableOrigin};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JoinCounts {
    pub left_unmatched: u128,
    pub right_unmatched: u128,
    pub left_duplicate_keys: u128,
    pub right_duplicate_keys: u128,
    pub many_to_many_keys: u128,
    pub result_rows: u128,
}

/// One grouped KEY relation per input, then a full join between those groups.
/// A repeated key contributes l.n * r.n rows without building those pairs.
/// Groups with any NULL key part never match and are not duplicate *keys*.
/// DuckDB comparison and TRY_CAST semantics are shared with the actual join.
fn build_query(left: &DataTable, right: &DataTable, conds: &[JoinCond]) -> Result<String> {
    let mut ls = Vec::with_capacity(conds.len());
    let mut rs = Vec::with_capacity(conds.len());
    let mut equals = Vec::with_capacity(conds.len());
    let mut lv = Vec::with_capacity(conds.len());
    let mut rv = Vec::with_capacity(conds.len());
    for (i, condition) in conds.iter().enumerate() {
        let (a, b) = operands("src_l", left, "src_r", right, condition)?;
        ls.push(format!("{a} AS k{i}"));
        rs.push(format!("{b} AS k{i}"));
        equals.push(format!("l.k{i} = r.k{i}"));
        lv.push(format!("l.k{i} IS NOT NULL"));
        rv.push(format!("r.k{i} IS NOT NULL"));
    }
    let l_valid = lv.join(" AND ");
    let r_valid = rv.join(" AND ");
    Ok(format!(
        "WITH l AS (SELECT {}, COUNT(*) AS n FROM src_l GROUP BY ALL),
              r AS (SELECT {}, COUNT(*) AS n FROM src_r GROUP BY ALL)
         SELECT
           COALESCE(SUM(l.n) FILTER (WHERE r.n IS NULL), 0)::VARCHAR AS left_unmatched,
           COALESCE(SUM(r.n) FILTER (WHERE l.n IS NULL), 0)::VARCHAR AS right_unmatched,
           COUNT(*) FILTER (WHERE l.n > 1 AND {l_valid})::VARCHAR AS left_duplicates,
           COUNT(*) FILTER (WHERE r.n > 1 AND {r_valid})::VARCHAR AS right_duplicates,
           COUNT(*) FILTER (WHERE l.n > 1 AND r.n > 1)::VARCHAR AS many_to_many,
           COALESCE(SUM(l.n::HUGEINT * r.n), 0)::VARCHAR AS matched_pairs,
           COALESCE(SUM(l.n) FILTER (WHERE r.n IS NOT NULL), 0)::VARCHAR AS matched_left
         FROM l FULL JOIN r ON {}",
        ls.join(", "),
        rs.join(", "),
        equals.join(" AND "),
    ))
}

/// Count a two-table equality join. The caller may project each table to its
/// referenced columns (including its current cell edits). No joined data is
/// materialised. The hook hands an interrupt to the dialog before the query.
pub fn preview_two(
    left: &DataTable,
    right: &DataTable,
    conds: &[JoinCond],
    how: JoinType,
    before_query: impl FnOnce(Arc<duckdb::InterruptHandle>) -> Result<()>,
) -> Result<JoinCounts> {
    if left.is_partial() || right.is_partial() {
        bail!("load both tables before checking join counts");
    }
    if conds.is_empty() || conds.iter().any(|c| c.op != JoinOp::Eq) || how == JoinType::AsOf {
        bail!("join counts require one or more equality conditions");
    }
    let on_one = compared_pair(left, right, conds);
    let (left, right) = (&*on_one[0], &*on_one[1]);
    let query = build_query(left, right, conds)?;
    let mut ws = SqlWorkspace::new()?;
    ws.execute("SET threads = 2")?;
    ws.add_table("src_l", left, TableOrigin::ActiveTab)?;
    ws.add_table("src_r", right, TableOrigin::ActiveTab)?;
    let (run, interrupt) = ws.run_job(
        None,
        None,
        Some(JobQuery {
            sql: query,
            page_rows: 1,
            slot: 0,
        }),
    )?;
    before_query(interrupt)?;
    let output = run()
        .query
        .context("join counts did not run")?
        .map_err(anyhow::Error::msg)?;
    let number = |col| -> Result<u128> {
        Ok(output
            .outcome
            .table
            .get(0, col)
            .context("missing join count")?
            .to_string()
            .parse()?)
    };
    let left_unmatched = number(0)?;
    let right_unmatched = number(1)?;
    let pairs = number(5)?;
    let result_rows = match how {
        JoinType::Inner => pairs,
        JoinType::Left => pairs + left_unmatched,
        JoinType::Right => pairs + right_unmatched,
        JoinType::Full => pairs + left_unmatched + right_unmatched,
        JoinType::Semi => number(6)?,
        JoinType::Anti => left_unmatched,
        JoinType::AsOf => unreachable!("not an equality join"),
    };
    Ok(JoinCounts {
        left_unmatched,
        right_unmatched,
        left_duplicate_keys: number(2)?,
        right_duplicate_keys: number(3)?,
        many_to_many_keys: number(4)?,
        result_rows,
    })
}
