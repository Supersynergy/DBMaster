//! Portable row rules and static report fills shared by the GUI, CLI and MCP.

use std::io::{Read as _, Write as _};
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use dbmaster::data::conditional_format::{CondOp, CondRule, RowCondition, matches_row};
use dbmaster::data::{CellValue, DataTable, MarkColor, MarkKey};
use dbmaster::formats::excel_reader::write_workbook;
use dbmaster::formats::write_options::TableStyle;

#[derive(Clone, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RowMark {
    /// Exact source column name (case-sensitive).
    pub column: String,
    /// Exact text value (case-sensitive). Nulls and non-text cells do not match.
    pub equals: String,
    /// Palette colour, for example red, yellow or green (case-insensitive).
    pub colour: String,
}

/// Ordered rule group accepted by the JSON file and MCP, compiled once
/// against each sheet's columns. Operator semantics are those of the GUI.
#[derive(Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RowRule {
    /// Palette colour, for example red or yellow (case-insensitive).
    colour: String,
    /// AND requires every condition, OR requires at least one. Default: AND.
    #[serde(default)]
    combine: Combine,
    /// At least one condition on an exact source column name.
    conditions: Vec<Condition>,
}

#[derive(
    Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
enum Combine {
    #[default]
    And,
    Or,
}

#[derive(Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct Condition {
    column: String,
    op: Operator,
    /// Text operand. Use an ISO date or a decimal string when appropriate.
    /// Omit for empty/not_empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<String>,
    #[serde(default)]
    case_sensitive: bool,
}

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Operator {
    Eq,
    Ne,
    Contains,
    NotContains,
    Gt,
    Lt,
    Ge,
    Le,
    Empty,
    NotEmpty,
}

impl From<Operator> for CondOp {
    fn from(op: Operator) -> Self {
        match op {
            Operator::Eq => Self::Eq,
            Operator::Ne => Self::Ne,
            Operator::Contains => Self::Contains,
            Operator::NotContains => Self::NotContains,
            Operator::Gt => Self::Gt,
            Operator::Lt => Self::Lt,
            Operator::Ge => Self::Ge,
            Operator::Le => Self::Le,
            Operator::Empty => Self::Empty,
            Operator::NotEmpty => Self::NotEmpty,
        }
    }
}

impl From<CondOp> for Operator {
    fn from(op: CondOp) -> Self {
        match op {
            CondOp::Eq => Self::Eq,
            CondOp::Ne => Self::Ne,
            CondOp::Contains => Self::Contains,
            CondOp::NotContains => Self::NotContains,
            CondOp::Gt => Self::Gt,
            CondOp::Lt => Self::Lt,
            CondOp::Ge => Self::Ge,
            CondOp::Le => Self::Le,
            CondOp::Empty => Self::Empty,
            CondOp::NotEmpty => Self::NotEmpty,
        }
    }
}

const MAX_BYTES: u64 = 1024 * 1024;

pub(crate) fn read_rule_file(path: &Path) -> Result<Vec<RowRule>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .with_context(|| format!("opening mark rules {}", path.display()))?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("reading mark rules {}", path.display()))?;
    if bytes.len() as u64 > MAX_BYTES {
        bail!("mark rule file exceeds 1 MiB: {}", path.display());
    }
    serde_json::from_slice(&bytes).with_context(|| format!("parsing mark rules {}", path.display()))
}

#[derive(Clone, Copy)]
pub(crate) enum MarkSpec<'a> {
    Plain,
    Exact(&'a [RowMark]),
    Grouped(&'a [RowRule]),
}

impl<'a> MarkSpec<'a> {
    pub(crate) fn new(marks: &'a [RowMark], row_rules: Option<&'a [RowRule]>) -> Result<Self> {
        if let Some(groups) = row_rules {
            if !marks.is_empty() {
                bail!("use marks or row_rules on a sheet, not both");
            }
            if groups.is_empty() {
                bail!("row_rules requires at least one rule");
            }
            Ok(Self::Grouped(groups))
        } else if marks.is_empty() {
            Ok(Self::Plain)
        } else {
            Ok(Self::Exact(marks))
        }
    }

    pub(crate) fn is_marked(self) -> bool {
        !matches!(self, Self::Plain)
    }

    pub(crate) fn is_exact(self) -> bool {
        matches!(self, Self::Exact(_))
    }

    pub(crate) fn compile(self, table: &DataTable) -> Result<MarkPlan<'a>> {
        let plan = match self {
            Self::Plain => Compiled::Plain,
            Self::Exact(rules) => Compiled::Exact(
                rules
                    .iter()
                    .map(|rule| {
                        Ok(ExactRule {
                            col: column_index(table, &rule.column)?,
                            text: &rule.equals,
                            colour: palette_colour(&rule.colour)?,
                        })
                    })
                    .collect::<Result<Vec<_>>>()?,
            ),
            Self::Grouped(rules) => Compiled::Grouped(compile_row_rules(table, rules)?),
        };
        Ok(MarkPlan(plan))
    }
}

fn column_index(table: &DataTable, name: &str) -> Result<usize> {
    let mut columns = table
        .columns
        .iter()
        .enumerate()
        .filter(|(_, col)| col.name == name);
    let (col, _) = columns
        .next()
        .ok_or_else(|| anyhow!("mark column {name:?} was not found"))?;
    if columns.next().is_some() {
        bail!("mark column {name:?} is ambiguous");
    }
    Ok(col)
}

fn palette_colour(name: &str) -> Result<MarkColor> {
    MarkColor::ALL
        .iter()
        .copied()
        .find(|colour| colour.label().eq_ignore_ascii_case(name))
        .ok_or_else(|| anyhow!("unknown mark colour {name:?}"))
}

fn compile_condition(table: &DataTable, condition: &Condition) -> Result<RowCondition> {
    let col = column_index(table, &condition.column)?;
    let op = CondOp::from(condition.op);
    let value = match (op.uses_value(), condition.value.as_deref()) {
        (false, None) => String::new(),
        (false, Some(_)) => bail!("empty and not_empty do not take a value"),
        (true, Some(value)) if !value.is_empty() => value.to_owned(),
        _ => bail!("a non-empty value is required; use empty to test a blank cell"),
    };
    Ok(RowCondition {
        column: Some(col),
        op,
        value,
        case_sensitive: condition.case_sensitive,
    })
}

fn compile_group(table: &DataTable, rule: &RowRule) -> Result<CondRule> {
    let Some((first, tail)) = rule.conditions.split_first() else {
        bail!("at least one condition is required");
    };
    let first = compile_condition(table, first).context("condition 1")?;
    let additional_conditions = tail
        .iter()
        .enumerate()
        .map(|(i, condition)| {
            compile_condition(table, condition).with_context(|| format!("condition {}", i + 2))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(CondRule {
        column: first.column,
        op: first.op,
        value: first.value,
        color: palette_colour(&rule.colour)?,
        case_sensitive: first.case_sensitive,
        whole_row: true,
        additional_conditions,
        require_all: matches!(rule.combine, Combine::And),
    })
}

pub(crate) fn compile_row_rules(table: &DataTable, rules: &[RowRule]) -> Result<Vec<CondRule>> {
    if rules.is_empty() {
        bail!("row_rules requires at least one rule");
    }
    rules
        .iter()
        .enumerate()
        .map(|(i, rule)| compile_group(table, rule).with_context(|| format!("row rule {}", i + 1)))
        .collect()
}

fn named_condition(
    table: &DataTable,
    column: Option<usize>,
    op: CondOp,
    value: &str,
    case_sensitive: bool,
) -> Result<Condition> {
    let name = column
        .and_then(|col| table.columns.get(col))
        .context("choose a specific column")?
        .name
        .clone();
    column_index(table, &name)?;
    if op.uses_value() && value.is_empty() {
        bail!("a non-empty value is required; use is empty to test a blank cell");
    }
    Ok(Condition {
        column: name,
        op: op.into(),
        value: op.uses_value().then(|| value.to_owned()),
        case_sensitive,
    })
}

/// Copy the entire portable row-rule set, in the table's order. Inactive
/// conditions of cell-scoped rules are intentionally not saved.
pub(crate) fn encode_row_rules(table: &DataTable, rules: &[CondRule]) -> Result<Vec<u8>> {
    let named = rules
        .iter()
        .enumerate()
        .filter(|(_, rule)| rule.whole_row)
        .map(|(idx, rule)| {
            (|| -> Result<RowRule> {
                let mut conditions = Vec::with_capacity(rule.additional_conditions.len() + 1);
                conditions.push(
                    named_condition(
                        table,
                        rule.column,
                        rule.op,
                        &rule.value,
                        rule.case_sensitive,
                    )
                    .context("condition 1")?,
                );
                for (i, condition) in rule.additional_conditions.iter().enumerate() {
                    conditions.push(
                        named_condition(
                            table,
                            condition.column,
                            condition.op,
                            &condition.value,
                            condition.case_sensitive,
                        )
                        .with_context(|| format!("condition {}", i + 2))?,
                    );
                }
                Ok(RowRule {
                    colour: rule.color.label().to_lowercase(),
                    combine: if rule.require_all {
                        Combine::And
                    } else {
                        Combine::Or
                    },
                    conditions,
                })
            })()
            .with_context(|| format!("formatting rule {}", idx + 1))
        })
        .collect::<Result<Vec<_>>>()?;
    if named.is_empty() {
        bail!("there are no whole-row rules to save");
    }
    let mut bytes = serde_json::to_vec_pretty(&named)?;
    bytes.push(b'\n');
    if bytes.len() as u64 > MAX_BYTES {
        bail!("mark rule file exceeds 1 MiB");
    }
    Ok(bytes)
}

/// The picker only chooses a location. Creating a JSON must not replace a
/// source, template, or symlink, even if the name became occupied meanwhile.
pub(crate) fn write_new_rule_file(path: &Path, bytes: &[u8]) -> Result<()> {
    if !path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        bail!("row rules need a new local .json path");
    }
    if path.symlink_metadata().is_ok() {
        bail!("destination already exists: {}", path.display());
    }
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(dir)?;
    temporary.write_all(bytes)?;
    temporary
        .persist_noclobber(path)
        .with_context(|| format!("could not create rule file {}", path.display()))?;
    Ok(())
}

struct ExactRule<'a> {
    col: usize,
    text: &'a str,
    colour: MarkColor,
}

fn exact_match(table: &DataTable, row: usize, rules: &[ExactRule<'_>]) -> Option<usize> {
    rules.iter().position(|rule| {
        matches!(table.get(row, rule.col), Some(CellValue::String(text)) if text == rule.text)
    })
}

enum Compiled<'a> {
    Plain,
    Exact(Vec<ExactRule<'a>>),
    Grouped(Vec<CondRule>),
}

pub(crate) struct MarkPlan<'a>(Compiled<'a>);

#[derive(serde::Serialize)]
pub(crate) struct MarkPreview {
    pub matched_rows: usize,
    pub rule_hits: Vec<usize>,
}

impl MarkPlan<'_> {
    pub(crate) fn preview(&self, table: &DataTable) -> MarkPreview {
        let count = match &self.0 {
            Compiled::Plain => 0,
            Compiled::Exact(rules) => rules.len(),
            Compiled::Grouped(rules) => rules.len(),
        };
        let mut hits = vec![0; count];
        if count != 0 {
            for row in 0..table.row_count() {
                let first = match &self.0 {
                    Compiled::Plain => None,
                    Compiled::Exact(rules) => exact_match(table, row, rules),
                    Compiled::Grouped(rules) => {
                        rules.iter().position(|rule| matches_row(rule, table, row))
                    }
                };
                if let Some(index) = first {
                    hits[index] += 1;
                }
            }
        }
        MarkPreview {
            matched_rows: hits.iter().sum(),
            rule_hits: hits,
        }
    }

    /// The legacy exact form continues to set marks on a private snapshot.
    /// Grouped rules are presentation, not synthetic manual marks, so the
    /// writer keeps existing manual cell, row and column fills ahead of them.
    /// No preview pass on a normal grouped export.
    pub(crate) fn apply(self, table: &mut DataTable) -> (Option<TableStyle>, usize) {
        let formatting = |conditional| TableStyle {
            conditional,
            formatting: true,
            ..Default::default()
        };
        match self.0 {
            Compiled::Plain => (None, 0),
            Compiled::Exact(rules) => {
                let mut count = 0;
                for row in 0..table.row_count() {
                    if let Some(index) = exact_match(table, row, &rules) {
                        table.marks.insert(MarkKey::Row(row), rules[index].colour);
                        count += 1;
                    }
                }
                (Some(formatting(Vec::new())), count)
            }
            Compiled::Grouped(rules) => (Some(formatting(rules)), 0),
        }
    }
}

pub(crate) fn require_complete(table: &DataTable) -> Result<()> {
    if table.is_partial() {
        bail!("cannot make a marked workbook from a partial table; load all rows first");
    }
    Ok(())
}

pub(crate) fn require_local_xlsx(out: &Path) -> Result<()> {
    if out.to_string_lossy().contains("://")
        || !out
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("xlsx"))
    {
        bail!("marked workbooks need a new local .xlsx path");
    }
    Ok(())
}

/// Write to a private temporary sibling, then publish it only if the
/// destination does not exist. Even a failed write cannot replace a source,
/// an earlier report, or a differently named link to either.
pub(crate) fn write_new(
    out: &Path,
    sheets: &[(String, &DataTable, Option<&TableStyle>)],
) -> Result<()> {
    require_local_xlsx(out)?;
    if out.symlink_metadata().is_ok() {
        bail!("destination already exists: {}", out.display());
    }
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let tmp = tempfile::Builder::new()
        .prefix(".dbmaster-workbook-")
        .suffix(".xlsx")
        .tempfile_in(parent)?
        .into_temp_path();
    write_workbook(&tmp, sheets)?;
    tmp.persist_noclobber(out)
        .with_context(|| format!("could not create workbook {}", out.display()))?;
    Ok(())
}

#[cfg(test)]
#[path = "workbook_marks_tests.rs"]
mod tests;
