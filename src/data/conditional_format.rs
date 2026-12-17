//! Conditional formatting: rule-based cell colouring. A list of [`CondRule`]s
//! is evaluated against each visible cell; the first matching rule decides the
//! cell's background colour (reusing the [`MarkColor`] palette so the renderer
//! treats a conditional colour exactly like a manual mark).
//!
//! The logic is pure and lives here so it stays testable and could be reused
//! (e.g. from the CLI/MCP later). The session-scoped rule list lives on the
//! GUI's `TabState`; the dialog in `src/app/dialogs/conditional_format.rs`
//! edits it.

use std::borrow::Cow;

use crate::data::times::read_time_text;
use crate::data::{CellValue, DataTable, MarkColor};

/// Comparison operator for a conditional-formatting rule. Numeric operators
/// (`Gt`/`Lt`/`Ge`/`Le`) compare numerically when both the cell and the rule
/// value parse as numbers, otherwise they fall back to a string comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CondOp {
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

impl CondOp {
    pub const ALL: &'static [CondOp] = &[
        CondOp::Eq,
        CondOp::Ne,
        CondOp::Contains,
        CondOp::NotContains,
        CondOp::Gt,
        CondOp::Lt,
        CondOp::Ge,
        CondOp::Le,
        CondOp::Empty,
        CondOp::NotEmpty,
    ];

    /// The six operators that compare two values, in menu order. Used by the
    /// two-column validation rule, which has no use for contains or empty.
    pub const COMPARISONS: &'static [CondOp] = &[
        CondOp::Eq,
        CondOp::Ne,
        CondOp::Lt,
        CondOp::Le,
        CondOp::Gt,
        CondOp::Ge,
    ];

    /// Stable English label (the dialog shows `label_t` for localisation).
    pub fn label(self) -> &'static str {
        match self {
            CondOp::Eq => "equals",
            CondOp::Ne => "does not equal",
            CondOp::Contains => "contains",
            CondOp::NotContains => "does not contain",
            CondOp::Gt => "greater than",
            CondOp::Lt => "less than",
            CondOp::Ge => "greater or equal",
            CondOp::Le => "less or equal",
            CondOp::Empty => "is empty",
            CondOp::NotEmpty => "is not empty",
        }
    }

    pub fn label_t(self) -> String {
        crate::i18n::t(match self {
            CondOp::Eq => "cond_op.eq",
            CondOp::Ne => "cond_op.ne",
            CondOp::Contains => "cond_op.contains",
            CondOp::NotContains => "cond_op.not_contains",
            CondOp::Gt => "cond_op.gt",
            CondOp::Lt => "cond_op.lt",
            CondOp::Ge => "cond_op.ge",
            CondOp::Le => "cond_op.le",
            CondOp::Empty => "cond_op.empty",
            CondOp::NotEmpty => "cond_op.not_empty",
        })
    }

    /// Whether this operator uses the rule's `value` field. `Empty`/`NotEmpty`
    /// ignore it, so the dialog can grey out the value box.
    pub fn uses_value(self) -> bool {
        !matches!(self, CondOp::Empty | CondOp::NotEmpty)
    }
}

/// An additional test on a specific column of a row-colour rule.
/// A new or incomplete test pauses the whole rule until it is configured.
#[derive(Debug, Clone, PartialEq)]
pub struct RowCondition {
    pub column: Option<usize>,
    pub op: CondOp,
    pub value: String,
    pub case_sensitive: bool,
}

impl Default for RowCondition {
    fn default() -> Self {
        Self {
            column: None,
            op: CondOp::Eq,
            value: String::new(),
            case_sensitive: false,
        }
    }
}

impl RowCondition {
    pub fn is_ready(&self, col_count: usize) -> bool {
        self.column.is_some_and(|col| col < col_count)
            && (!self.op.uses_value() || !self.value.is_empty())
    }

    fn matches(&self, table: &DataTable, row: usize) -> bool {
        self.column
            .and_then(|col| table.get(row, col))
            .is_some_and(|cell| {
                value_matches(self.op, &self.value, self.case_sensitive, &cell_text(cell))
            })
    }
}

/// One conditional-formatting rule.
#[derive(Debug, Clone, PartialEq)]
pub struct CondRule {
    /// Column this rule applies to, or `None` to apply to every column.
    pub column: Option<usize>,
    pub op: CondOp,
    /// Comparison operand (ignored for `Empty`/`NotEmpty`).
    pub value: String,
    /// Background colour painted on matching cells.
    pub color: MarkColor,
    /// Case-sensitive text comparison when `true` (default `false`).
    pub case_sensitive: bool,
    /// Colour the entire row if the rule's specific column matches.
    /// Without a column this scope never matches.
    pub whole_row: bool,
    /// Further predicates for a whole-row rule. Kept but inactive in cell scope.
    pub additional_conditions: Vec<RowCondition>,
    /// True means AND, false means OR, including the primary predicate.
    pub require_all: bool,
}

impl CondRule {
    pub fn new() -> Self {
        Self {
            column: None,
            op: CondOp::Eq,
            value: String::new(),
            color: MarkColor::Yellow,
            case_sensitive: false,
            whole_row: false,
            additional_conditions: Vec::new(),
            require_all: true,
        }
    }
}

impl Default for CondRule {
    fn default() -> Self {
        Self::new()
    }
}

/// Does `cell` satisfy `rule`? `cell` is the cell's textual value.
pub fn rule_matches(rule: &CondRule, cell: &str) -> bool {
    value_matches(rule.op, &rule.value, rule.case_sensitive, cell)
}

pub(crate) fn value_matches(op: CondOp, operand: &str, case_sensitive: bool, cell: &str) -> bool {
    match op {
        CondOp::Empty => cell.is_empty(),
        CondOp::NotEmpty => !cell.is_empty(),
        CondOp::Gt | CondOp::Lt | CondOp::Ge | CondOp::Le => {
            // Numeric comparison when both sides parse as f64, else string.
            match (cell.trim().parse::<f64>(), operand.trim().parse::<f64>()) {
                (Ok(a), Ok(b)) => match op {
                    CondOp::Gt => a > b,
                    CondOp::Lt => a < b,
                    CondOp::Ge => a >= b,
                    CondOp::Le => a <= b,
                    _ => unreachable!(),
                },
                // Then as amounts of time (`> 08:30`), then as text.
                _ => {
                    let ord = match (read_time_text(cell), read_time_text(operand)) {
                        (Some(a), Some(b)) => a.cmp(&b),
                        _ => {
                            let (a, b) = norm(cell, operand, case_sensitive);
                            a.cmp(&b)
                        }
                    };
                    match op {
                        CondOp::Gt => ord.is_gt(),
                        CondOp::Lt => ord.is_lt(),
                        CondOp::Ge => ord.is_ge(),
                        CondOp::Le => ord.is_le(),
                        _ => unreachable!(),
                    }
                }
            }
        }
        // `08:30` equals `08:30:00`: the same amount of time.
        CondOp::Eq | CondOp::Ne
            if let (Some(a), Some(b)) = (read_time_text(cell), read_time_text(operand)) =>
        {
            (a == b) == (op == CondOp::Eq)
        }
        CondOp::Eq | CondOp::Ne | CondOp::Contains | CondOp::NotContains => {
            let (a, b) = norm(cell, operand, case_sensitive);
            match op {
                CondOp::Eq => a == b,
                CondOp::Ne => a != b,
                CondOp::Contains => a.contains(b.as_ref()),
                CondOp::NotContains => !a.contains(b.as_ref()),
                _ => unreachable!(),
            }
        }
    }
}

/// Lowercase both operands unless the rule is case-sensitive.
fn norm<'a>(cell: &'a str, value: &'a str, case_sensitive: bool) -> (Cow<'a, str>, Cow<'a, str>) {
    if case_sensitive {
        (Cow::Borrowed(cell), Cow::Borrowed(value))
    } else {
        (
            Cow::Owned(cell.to_lowercase()),
            Cow::Owned(value.to_lowercase()),
        )
    }
}

fn cell_text(cell: &CellValue) -> Cow<'_, str> {
    match cell {
        CellValue::String(text)
        | CellValue::Date(text)
        | CellValue::DateTime(text)
        | CellValue::Nested(text) => Cow::Borrowed(text),
        CellValue::Null => Cow::Borrowed(""),
        other => Cow::Owned(other.to_string()),
    }
}

fn cell_rules(rules: &[CondRule], col: usize) -> impl Iterator<Item = &CondRule> {
    rules
        .iter()
        .filter(move |rule| !rule.whole_row && rule.column.is_none_or(|c| c == col))
}

/// First matching cell-scoped rule. To honour whole-row rules use
/// [`FormatRow`], which can read the rule's source column.
pub fn match_color(rules: &[CondRule], col: usize, cell: &str) -> Option<MarkColor> {
    cell_rules(rules, col)
        .find(|rule| rule_matches(rule, cell))
        .map(|rule| rule.color)
}

/// Check whether the row condition editor has enough input to match rows.
pub fn row_rule_ready(rule: &CondRule, col_count: usize) -> bool {
    rule.column.is_some_and(|col| col < col_count)
        // Keep the established empty-string behaviour for a single
        // predicate. In a compound group, every required operand is a
        // live field: clearing the first one must pause OR rules as well.
        && (rule.additional_conditions.is_empty() || !rule.op.uses_value() || !rule.value.is_empty())
        && rule
            .additional_conditions
            .iter()
            .all(|condition| condition.is_ready(col_count))
}

/// Test the rule on its source columns, even if some are hidden. An unfinished
/// condition pauses the entire group, including OR groups, rather than
/// silently ignoring the new filter and colouring more rows.
pub fn matches_row(rule: &CondRule, table: &DataTable, row: usize) -> bool {
    if !rule.whole_row || !row_rule_ready(rule, table.col_count()) {
        return false;
    }
    let first = rule
        .column
        .and_then(|column| table.get(row, column))
        .is_some_and(|cell| rule_matches(rule, &cell_text(cell)));
    let extra = &rule.additional_conditions;
    if rule.require_all {
        first && extra.iter().all(|condition| condition.matches(table, row))
    } else {
        first || extra.iter().any(|condition| condition.matches(table, row))
    }
}

/// How one rule fared over a set of rows: in how many it decides the colour
/// of at least one cell, and in how many it matches but an earlier rule
/// decides every cell it matches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RuleOutcome {
    pub decides: usize,
    pub hidden: usize,
}

/// Per-rule outcome over `rows`, using the same first-match order as
/// [`FormatRow`]. Manual marks are not counted: they sit above every rule.
pub fn rule_outcomes(rules: &[CondRule], table: &DataTable, rows: &[usize]) -> Vec<RuleOutcome> {
    let mut out = vec![RuleOutcome::default(); rules.len()];
    for &row in rows {
        let row_matches: Vec<bool> = rules.iter().map(|r| matches_row(r, table, row)).collect();
        let first_row = row_matches.iter().position(|&m| m);
        let mut matched = row_matches;
        let mut won = vec![false; rules.len()];
        for col in 0..table.col_count() {
            let text = table.get(row, col).map_or(Cow::Borrowed(""), cell_text);
            let mut winner = None;
            for (i, rule) in rules.iter().enumerate() {
                if rule.whole_row || !rule.column.is_none_or(|c| c == col) {
                    continue;
                }
                if rule_matches(rule, &text) {
                    matched[i] = true;
                    // A cell rule below the first matching row rule never wins.
                    if winner.is_none() && first_row.is_none_or(|f| i < f) {
                        winner = Some(i);
                    }
                }
            }
            if let Some(w) = winner.or(first_row) {
                won[w] = true;
            }
        }
        for (i, outcome) in out.iter_mut().enumerate() {
            if won[i] {
                outcome.decides += 1;
            } else if matched[i] {
                outcome.hidden += 1;
            }
        }
    }
    out
}

/// Resolve whole-row rules once per rendered row. A matching row rule fills
/// every cell unless an earlier cell rule matches it. Rules below that row
/// rule cannot win and do not have to be evaluated.
pub struct FormatRow<'a> {
    earlier_cell_rules: &'a [CondRule],
    fallback: Option<MarkColor>,
}

impl<'a> FormatRow<'a> {
    pub fn new(rules: &'a [CondRule], table: &DataTable, row: usize) -> Self {
        match rules.iter().position(|rule| matches_row(rule, table, row)) {
            Some(first) => Self {
                earlier_cell_rules: &rules[..first],
                fallback: Some(rules[first].color),
            },
            None => Self {
                earlier_cell_rules: rules,
                fallback: None,
            },
        }
    }

    /// The configured cell fill, excluding transient search and diagnostic
    /// highlights. Manual cell, row and column marks take precedence.
    pub fn fill_colour(&self, table: &DataTable, row: usize, col: usize) -> Option<MarkColor> {
        table
            .get_mark_color(row, col)
            .or_else(|| self.colour(col, || table.get(row, col)))
    }

    pub fn colour<'v>(
        &self,
        col: usize,
        cell: impl FnOnce() -> Option<&'v CellValue>,
    ) -> Option<MarkColor> {
        let mut candidates = cell_rules(self.earlier_cell_rules, col);
        let Some(first) = candidates.next() else {
            return self.fallback;
        };
        let text = cell().map_or(Cow::Borrowed(""), cell_text);
        std::iter::once(first)
            .chain(candidates)
            .find(|rule| rule_matches(rule, &text))
            .map(|rule| rule.color)
            .or(self.fallback)
    }
}

#[cfg(test)]
#[path = "conditional_format_tests.rs"]
mod tests;
