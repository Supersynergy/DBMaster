//! Excel-like formula evaluation against a [`DataTable`].
//!
//! Supports cell references (e.g. `A1`, `BC42`), numeric literals, the four
//! arithmetic operators, parenthesised sub-expressions, scalar functions and
//! numeric aggregates over ranges.
//! Re-exported from [`crate::data`] so call sites keep their existing import
//! path (`use dbmaster::data::evaluate_formula`).

use std::cmp::Ordering;

use super::{CellValue, DataTable};

#[path = "formulas_annuity.rs"]
mod annuity;
#[path = "formulas_cashflow.rs"]
mod cashflow;
#[path = "formulas_control.rs"]
mod control;
#[path = "formulas_criteria.rs"]
mod criteria;
#[path = "formulas_date.rs"]
mod date;
#[path = "formulas_dispersion.rs"]
mod dispersion;
#[path = "formula_lex.rs"]
mod lex;
#[path = "formulas_lookup.rs"]
mod lookup;
#[path = "formulas_means.rs"]
mod means;
#[path = "formulas_multiples.rs"]
mod multiples;
#[path = "formulas_numbervalue.rs"]
mod numbervalue;
#[path = "formulas_order.rs"]
mod order;
#[path = "formulas_pairs.rs"]
mod pairs;
#[path = "formulas_presence.rs"]
mod presence;
#[path = "formulas_product.rs"]
mod product;
#[path = "formulas_quantiles.rs"]
mod quantiles;
#[path = "formula_rank_math.rs"]
mod rank_math;
#[path = "formulas_squares.rs"]
mod squares;
#[path = "formulas_text.rs"]
mod text;
#[path = "formulas_time.rs"]
mod time;
#[path = "formulas_workdays.rs"]
mod workdays;
use criteria::ConditionalAggregate;

/// Snapshot of one referenced cell that could not be coerced to a number
/// during formula evaluation: zero-indexed `(row, col)` plus a short display
/// of the offending content. Used to surface a parse-error banner when the
/// Insert Column dialog runs a formula against a column that turns out to be
/// non-numeric in some rows.
#[derive(Debug, Clone)]
pub struct FormulaBadCell {
    pub row: usize,
    pub col: usize,
    pub content: String,
}

/// Result of evaluating a formula for one row.
///
/// `value` is `Some(_)` when every referenced cell coerced cleanly; `None`
/// when at least one didn't (or when the formula was malformed). `bad_cell`
/// carries the first offender so callers can build a "first non-numeric
/// cell: X" banner without re-walking the row.
#[derive(Debug, Clone)]
pub struct FormulaOutcome {
    pub value: Option<f64>,
    pub bad_cell: Option<FormulaBadCell>,
}

/// Evaluate a simple Excel-like formula.
/// Supports cell references (e.g. A1, B2), numeric literals, and operators +, -, *, /.
/// Column letters: A=0, B=1, ..., Z=25, AA=26, etc. Row numbers are 1-based.
/// Returns the computed f64 result, or None if the formula is invalid.
pub fn evaluate_formula(formula: &str, table: &DataTable) -> Option<f64> {
    evaluate_formula_with_diagnostics(formula, table).value
}

/// Like [`evaluate_formula`] but also reports the first cell reference that
/// pointed at a non-numeric value (e.g. a string column or an unparseable
/// piece of text). Returns `value: None` when any referenced cell failed.
pub fn evaluate_formula_with_diagnostics(formula: &str, table: &DataTable) -> FormulaOutcome {
    let expr = formula.trim();
    if expr.is_empty() {
        return FormulaOutcome {
            value: None,
            bad_cell: None,
        };
    }
    let Some(tokens) = tokenize_formula(expr) else {
        return FormulaOutcome {
            value: None,
            bad_cell: None,
        };
    };
    let mut context = Evaluation {
        table: Some(table),
        bad: None,
    };
    let value = eval_complete(&tokens, &mut context);
    FormulaOutcome {
        value,
        bad_cell: context.bad,
    }
}

/// Without a table, parse the same grammar but do not read cells or check
/// runtime arithmetic. Lazy functions use this for the inactive expression.
#[derive(Default)]
struct Evaluation<'a> {
    table: Option<&'a DataTable>,
    bad: Option<FormulaBadCell>,
}

fn eval_complete(tokens: &[FormulaToken], context: &mut Evaluation<'_>) -> Option<f64> {
    let (value, end) = eval_expression(tokens, 0, context)?;
    (end == tokens.len()).then_some(value)
}

/// Resolve the two parts of a reference after removing any anchors.
fn parse_cell_ref(letters: &[u8], digits: &str) -> Option<(usize, usize)> {
    let row: usize = digits.parse().ok()?;
    Some((row.checked_sub(1)?, lex::column_index(letters)?))
}

/// Try to read a cell as f64. Returns:
///
/// * `Ok(Some(f))` - numeric (int / float, or a Null treated as 0).
/// * `Ok(None)` - the cell is out of bounds (`table.get` returned None);
///   not a "bad value", just a missing one.
/// * `Err(FormulaBadCell)` - the cell exists but isn't a number. Includes a
///   short content snippet so the caller can build a user-facing error.
///
/// Strings are accepted only when they parse cleanly as f64; "abc" returns
/// `Err` rather than silently coercing to 0.0 (which previously corrupted
/// formula results when a referenced column was Utf8).
fn cell_as_f64(table: &DataTable, row: usize, col: usize) -> Result<Option<f64>, FormulaBadCell> {
    let Some(cell) = table.get(row, col) else {
        return Ok(None);
    };
    match cell {
        CellValue::Int(n) => Ok(Some(*n as f64)),
        CellValue::Float(f) => Ok(Some(*f)),
        CellValue::String(s) => match s.trim().parse::<f64>() {
            Ok(v) => Ok(Some(v)),
            Err(_) => Err(FormulaBadCell {
                row,
                col,
                content: snippet(s),
            }),
        },
        CellValue::Null => Ok(Some(0.0)),
        other => Err(FormulaBadCell {
            row,
            col,
            content: snippet(&other.to_string()),
        }),
    }
}

/// Trim long cell content to a short display snippet for error messages.
fn snippet(s: &str) -> String {
    const MAX: usize = 40;
    if s.chars().count() <= MAX {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(MAX).collect();
        t.push_str("...");
        t
    }
}

#[derive(Debug, Clone)]
enum FormulaToken {
    Number(f64),
    Text(String),
    Boolean(bool),
    CellRef(usize, usize), // (row, col)
    Op(char),              // +, -, *, /, ^, %
    Compare(Comparison),
    Function(Function),
    Range,
    Separator,
    Concat,
    LParen,
    RParen,
}

#[derive(Clone, Copy, Debug)]
enum Function {
    Aggregate(Aggregate),
    Presence(presence::Presence),
    Quantile(quantiles::Kind),
    Conditional(ConditionalAggregate),
    ConditionalMany(ConditionalAggregate),
    Abs,
    SquareRoot,
    SumSquares,
    Round(Rounding),
    Multiple(multiples::Kind),
    If,
    IfError,
    Ifs,
    Choose,
    Switch,
    Logical(control::Logical),
    Lookup(lookup::ResultKind),
    TableLookup(lookup::Axis),
    Index,
    Match,
    Calendar(date::Calendar),
    Clock(time::Clock),
    Workdays(workdays::Kind, bool),
    SumProduct,
    NumberValue,
    Text(text::Kind),
    Mean(means::Kind),
    Rank(rank_math::Kind),
    Pairs(pairs::Kind),
    Nth(order::Extent),
    Power,
    NetPresentValue,
    DatedNetPresentValue,
    Annuity(annuity::Kind),
}

#[derive(Clone, Copy, Debug)]
enum Comparison {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl Comparison {
    fn matches(self, order: Ordering) -> bool {
        match self {
            Self::Eq => order.is_eq(),
            Self::Ne => !order.is_eq(),
            Self::Lt => order.is_lt(),
            Self::Le => !order.is_gt(),
            Self::Gt => order.is_gt(),
            Self::Ge => !order.is_lt(),
        }
    }
}

fn function_named(name: &str) -> Option<Function> {
    use Aggregate::{Average, Count, Max, Median, Min, Sum};
    use Function::{Abs, Quantile, Round};
    use Rounding::{Away, Nearest, Toward, Truncate};
    use quantiles::Kind::{PercentileExc, PercentileInc, QuartileExc, QuartileInc};
    const NAMES: &[(&str, Function)] = &[
        ("SUM", Function::Aggregate(Sum)),
        ("SUMME", Function::Aggregate(Sum)),
        ("AVERAGE", Function::Aggregate(Average)),
        ("MITTELWERT", Function::Aggregate(Average)),
        ("MIN", Function::Aggregate(Min)),
        ("MAX", Function::Aggregate(Max)),
        ("COUNT", Function::Aggregate(Count)),
        ("ANZAHL", Function::Aggregate(Count)),
        (
            "COUNTA",
            Function::Presence(presence::Presence::CountValues),
        ),
        (
            "ANZAHL2",
            Function::Presence(presence::Presence::CountValues),
        ),
        (
            "COUNTBLANK",
            Function::Presence(presence::Presence::CountBlanks),
        ),
        (
            "ANZAHLLEEREZELLEN",
            Function::Presence(presence::Presence::CountBlanks),
        ),
        ("ISBLANK", Function::Presence(presence::Presence::IsBlank)),
        ("ISTLEER", Function::Presence(presence::Presence::IsBlank)),
        ("MEDIAN", Function::Aggregate(Median)),
        ("GEOMEAN", Function::Mean(means::Kind::Geometric)),
        ("GEOMITTEL", Function::Mean(means::Kind::Geometric)),
        ("HARMEAN", Function::Mean(means::Kind::Harmonic)),
        ("HARMITTEL", Function::Mean(means::Kind::Harmonic)),
        ("TRIMMEAN", Function::Mean(means::Kind::Trimmed)),
        ("GESTUTZTMITTEL", Function::Mean(means::Kind::Trimmed)),
        ("NUMBERVALUE", Function::NumberValue),
        ("ZAHLENWERT", Function::NumberValue),
        ("PMT", Function::Annuity(annuity::Kind::Payment)),
        ("RMZ", Function::Annuity(annuity::Kind::Payment)),
        ("PV", Function::Annuity(annuity::Kind::Present)),
        ("BW", Function::Annuity(annuity::Kind::Present)),
        ("FV", Function::Annuity(annuity::Kind::Future)),
        ("ZW", Function::Annuity(annuity::Kind::Future)),
        ("NPV", Function::NetPresentValue),
        ("NBW", Function::NetPresentValue),
        ("XNPV", Function::DatedNetPresentValue),
        ("XKAPITALWERT", Function::DatedNetPresentValue),
        ("MROUND", Function::Multiple(multiples::Kind::Nearest)),
        ("VRUNDEN", Function::Multiple(multiples::Kind::Nearest)),
        ("CEILING.MATH", Function::Multiple(multiples::Kind::Ceiling)),
        (
            "OBERGRENZE.MATHEMATIK",
            Function::Multiple(multiples::Kind::Ceiling),
        ),
        ("FLOOR.MATH", Function::Multiple(multiples::Kind::Floor)),
        (
            "UNTERGRENZE.MATHEMATIK",
            Function::Multiple(multiples::Kind::Floor),
        ),
        ("LEN", Function::Text(text::Kind::Length)),
        ("LÄNGE", Function::Text(text::Kind::Length)),
        ("EXACT", Function::Text(text::Kind::Exact)),
        ("IDENTISCH", Function::Text(text::Kind::Exact)),
        ("FIND", Function::Text(text::Kind::Find)),
        ("FINDEN", Function::Text(text::Kind::Find)),
        ("SEARCH", Function::Text(text::Kind::Search)),
        ("SUCHEN", Function::Text(text::Kind::Search)),
        ("LARGE", Function::Nth(order::Extent::Highest)),
        ("KGRÖSSTE", Function::Nth(order::Extent::Highest)),
        ("SMALL", Function::Nth(order::Extent::Lowest)),
        ("KKLEINSTE", Function::Nth(order::Extent::Lowest)),
        ("PERCENTILE.INC", Quantile(PercentileInc)),
        ("PERCENTILE.EXC", Quantile(PercentileExc)),
        ("QUANTIL.INKL", Quantile(PercentileInc)),
        ("QUANTIL.EXKL", Quantile(PercentileExc)),
        ("PERCENTILE", Quantile(PercentileInc)),
        ("QUANTIL", Quantile(PercentileInc)),
        ("QUARTILE.INC", Quantile(QuartileInc)),
        ("QUARTILE.EXC", Quantile(QuartileExc)),
        ("QUARTILE.INKL", Quantile(QuartileInc)),
        ("QUARTILE.EXKL", Quantile(QuartileExc)),
        ("QUARTILE", Quantile(QuartileInc)),
        (
            "COUNTIF",
            Function::Conditional(ConditionalAggregate::Count),
        ),
        (
            "ZÄHLENWENN",
            Function::Conditional(ConditionalAggregate::Count),
        ),
        (
            "Zählenwenn",
            Function::Conditional(ConditionalAggregate::Count),
        ),
        ("SUMIF", Function::Conditional(ConditionalAggregate::Sum)),
        (
            "SUMMEWENN",
            Function::Conditional(ConditionalAggregate::Sum),
        ),
        (
            "AVERAGEIF",
            Function::Conditional(ConditionalAggregate::Average),
        ),
        (
            "MITTELWERTWENN",
            Function::Conditional(ConditionalAggregate::Average),
        ),
        ("ABS", Abs),
        ("SQRT", Function::SquareRoot),
        ("WURZEL", Function::SquareRoot),
        ("SUMSQ", Function::SumSquares),
        ("QUADRATESUMME", Function::SumSquares),
        ("ROUND", Round(Nearest)),
        ("RUNDEN", Round(Nearest)),
        ("ROUNDUP", Round(Away)),
        ("AUFRUNDEN", Round(Away)),
        ("ROUNDDOWN", Round(Toward)),
        ("ABRUNDEN", Round(Toward)),
        ("TRUNC", Round(Truncate)),
        ("KÜRZEN", Round(Truncate)),
        ("IF", Function::If),
        ("WENN", Function::If),
        ("IFERROR", Function::IfError),
        ("WENNFEHLER", Function::IfError),
        ("XLOOKUP", Function::Lookup(lookup::ResultKind::Value)),
        ("XVERWEIS", Function::Lookup(lookup::ResultKind::Value)),
        ("XMATCH", Function::Lookup(lookup::ResultKind::Position)),
        ("XVERGLEICH", Function::Lookup(lookup::ResultKind::Position)),
        ("VLOOKUP", Function::TableLookup(lookup::Axis::Column)),
        ("SVERWEIS", Function::TableLookup(lookup::Axis::Column)),
        ("HLOOKUP", Function::TableLookup(lookup::Axis::Row)),
        ("WVERWEIS", Function::TableLookup(lookup::Axis::Row)),
        ("INDEX", Function::Index),
        ("MATCH", Function::Match),
        ("VERGLEICH", Function::Match),
        ("DATE", Function::Calendar(date::Calendar::Date)),
        ("DATUM", Function::Calendar(date::Calendar::Date)),
        ("YEAR", Function::Calendar(date::Calendar::Year)),
        ("JAHR", Function::Calendar(date::Calendar::Year)),
        ("MONTH", Function::Calendar(date::Calendar::Month)),
        ("MONAT", Function::Calendar(date::Calendar::Month)),
        ("DAY", Function::Calendar(date::Calendar::Day)),
        ("TAG", Function::Calendar(date::Calendar::Day)),
        ("DAYS", Function::Calendar(date::Calendar::Days)),
        ("TAGE", Function::Calendar(date::Calendar::Days)),
        ("WEEKDAY", Function::Calendar(date::Calendar::Weekday)),
        ("WOCHENTAG", Function::Calendar(date::Calendar::Weekday)),
        ("EDATE", Function::Calendar(date::Calendar::MonthShift)),
        ("EDATUM", Function::Calendar(date::Calendar::MonthShift)),
        ("EOMONTH", Function::Calendar(date::Calendar::MonthEnd)),
        ("MONATSENDE", Function::Calendar(date::Calendar::MonthEnd)),
        ("ISOWEEKNUM", Function::Calendar(date::Calendar::IsoWeek)),
        (
            "ISOKALENDERWOCHE",
            Function::Calendar(date::Calendar::IsoWeek),
        ),
        ("TIME", Function::Clock(time::Clock::Time)),
        ("ZEIT", Function::Clock(time::Clock::Time)),
        ("TIMEVALUE", Function::Clock(time::Clock::TimeValue)),
        ("ZEITWERT", Function::Clock(time::Clock::TimeValue)),
        ("HOUR", Function::Clock(time::Clock::Hour)),
        ("STUNDE", Function::Clock(time::Clock::Hour)),
        ("MINUTE", Function::Clock(time::Clock::Minute)),
        ("SECOND", Function::Clock(time::Clock::Second)),
        ("SEKUNDE", Function::Clock(time::Clock::Second)),
        ("MOD", Function::Clock(time::Clock::Modulo)),
        ("REST", Function::Clock(time::Clock::Modulo)),
        (
            "NETWORKDAYS",
            Function::Workdays(workdays::Kind::Count, false),
        ),
        (
            "NETTOARBEITSTAGE",
            Function::Workdays(workdays::Kind::Count, false),
        ),
        (
            "NETWORKDAYS.INTL",
            Function::Workdays(workdays::Kind::Count, true),
        ),
        (
            "NETTOARBEITSTAGE.INTL",
            Function::Workdays(workdays::Kind::Count, true),
        ),
        ("WORKDAY", Function::Workdays(workdays::Kind::Offset, false)),
        (
            "ARBEITSTAG",
            Function::Workdays(workdays::Kind::Offset, false),
        ),
        (
            "WORKDAY.INTL",
            Function::Workdays(workdays::Kind::Offset, true),
        ),
        (
            "ARBEITSTAG.INTL",
            Function::Workdays(workdays::Kind::Offset, true),
        ),
        ("SUMPRODUCT", Function::SumProduct),
        ("SUMMENPRODUKT", Function::SumProduct),
        ("POWER", Function::Power),
        ("POTENZ", Function::Power),
        ("IFS", Function::Ifs),
        ("WENNS", Function::Ifs),
        ("CHOOSE", Function::Choose),
        ("WAHL", Function::Choose),
        ("SWITCH", Function::Switch),
        ("ERSTERWERT", Function::Switch),
        ("AND", Function::Logical(control::Logical::And)),
        ("UND", Function::Logical(control::Logical::And)),
        ("OR", Function::Logical(control::Logical::Or)),
        ("ODER", Function::Logical(control::Logical::Or)),
        ("XOR", Function::Logical(control::Logical::Xor)),
        ("XODER", Function::Logical(control::Logical::Xor)),
        ("NOT", Function::Logical(control::Logical::Not)),
        ("NICHT", Function::Logical(control::Logical::Not)),
        (
            "COUNTIFS",
            Function::ConditionalMany(ConditionalAggregate::Count),
        ),
        (
            "ZÄHLENWENNS",
            Function::ConditionalMany(ConditionalAggregate::Count),
        ),
        (
            "Zählenwenns",
            Function::ConditionalMany(ConditionalAggregate::Count),
        ),
        (
            "SUMIFS",
            Function::ConditionalMany(ConditionalAggregate::Sum),
        ),
        (
            "SUMMEWENNS",
            Function::ConditionalMany(ConditionalAggregate::Sum),
        ),
        (
            "AVERAGEIFS",
            Function::ConditionalMany(ConditionalAggregate::Average),
        ),
        (
            "MITTELWERTWENNS",
            Function::ConditionalMany(ConditionalAggregate::Average),
        ),
        (
            "MINIFS",
            Function::ConditionalMany(ConditionalAggregate::Min),
        ),
        (
            "MINWENNS",
            Function::ConditionalMany(ConditionalAggregate::Min),
        ),
        (
            "MAXIFS",
            Function::ConditionalMany(ConditionalAggregate::Max),
        ),
        (
            "MAXWENNS",
            Function::ConditionalMany(ConditionalAggregate::Max),
        ),
    ];
    // German names with umlauts are also case-insensitive. The common
    // ASCII names still avoid allocating a normalised string.
    let uppercase;
    let name = if name.is_ascii() {
        name
    } else {
        uppercase = name.to_uppercase();
        &uppercase
    };
    NAMES
        .iter()
        .find(|(word, _)| word.eq_ignore_ascii_case(name))
        .map(|&(_, function)| function)
        .or_else(|| rank_math::Kind::named(name).map(Function::Rank))
        .or_else(|| pairs::Kind::named(name).map(Function::Pairs))
        .or_else(|| {
            dispersion::Kind::named(name)
                .map(|kind| Function::Aggregate(Aggregate::Dispersion(kind)))
        })
}

fn tokenize_formula(expr: &str) -> Option<Vec<FormulaToken>> {
    // Evaluation uses recursive descent for nested parentheses and calls.
    const MAX_NESTING: usize = 64;
    let mut tokens = Vec::new();
    let bytes = expr.as_bytes();
    let mut i = 0;
    let mut depth = 0usize;
    while let Some(&byte) = bytes.get(i) {
        match byte {
            c if c.is_ascii_whitespace() => {
                i += 1;
            }
            b'+' | b'-' | b'*' | b'/' | b'^' | b'%' => {
                tokens.push(FormulaToken::Op(char::from(byte)));
                i += 1;
            }
            b'=' | b'<' | b'>' => {
                let (op, width) = match (byte, bytes.get(i + 1)) {
                    (b'<', Some(b'=')) => (Comparison::Le, 2),
                    (b'>', Some(b'=')) => (Comparison::Ge, 2),
                    (b'<', Some(b'>')) => (Comparison::Ne, 2),
                    (b'<', _) => (Comparison::Lt, 1),
                    (b'>', _) => (Comparison::Gt, 1),
                    _ => (Comparison::Eq, 1),
                };
                tokens.push(FormulaToken::Compare(op));
                i += width;
            }
            b':' => {
                tokens.push(FormulaToken::Range);
                i += 1;
            }
            b',' | b';' => {
                tokens.push(FormulaToken::Separator);
                i += 1;
            }
            b'&' => {
                tokens.push(FormulaToken::Concat);
                i += 1;
            }
            b'"' => {
                i += 1;
                let mut value = String::new();
                loop {
                    let end = i + bytes.get(i..)?.iter().position(|&b| b == b'"')?;
                    value.push_str(&expr[i..end]);
                    i = end + 1;
                    if bytes.get(i) != Some(&b'"') {
                        break;
                    }
                    value.push('"');
                    i += 1;
                }
                tokens.push(FormulaToken::Text(value));
            }
            b'(' => {
                depth += 1;
                if depth > MAX_NESTING {
                    return None;
                }
                tokens.push(FormulaToken::LParen);
                i += 1;
            }
            b')' => {
                depth = depth.checked_sub(1)?;
                tokens.push(FormulaToken::RParen);
                i += 1;
            }
            c if c.is_ascii_digit() || c == b'.' => {
                let start = i;
                i = lex::number_end(bytes, start)?;
                let val: f64 = expr[start..i].parse().ok()?;
                tokens.push(FormulaToken::Number(val));
            }
            c if c.is_ascii_alphabetic() || c == b'$' => {
                let column_fixed = c == b'$';
                i += usize::from(column_fixed);
                let col_start = i;
                // Function names can contain an umlaut (ZÄHLENWENN).
                // Cell columns are still strictly ASCII in parse_cell_ref.
                while bytes
                    .get(i)
                    .is_some_and(|b| b.is_ascii_alphabetic() || !b.is_ascii())
                {
                    i += 1;
                }
                let col_end = i;
                if col_start == col_end {
                    return None;
                }
                let row_fixed = bytes.get(i) == Some(&b'$');
                i += usize::from(row_fixed);
                let row_start = i;
                while bytes.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
                if !column_fixed
                    && !row_fixed
                    && (row_start == i || lex::numbered_function(bytes, col_start, i))
                {
                    if let Some(end) = lex::dotted_suffix_end(bytes, i) {
                        i = end;
                    }
                    let name = &expr[col_start..i];
                    if name.eq_ignore_ascii_case("TRUE") || name.eq_ignore_ascii_case("WAHR") {
                        tokens.push(FormulaToken::Boolean(true));
                    } else if name.eq_ignore_ascii_case("FALSE")
                        || name.eq_ignore_ascii_case("FALSCH")
                    {
                        tokens.push(FormulaToken::Boolean(false));
                    } else {
                        tokens.push(FormulaToken::Function(function_named(name)?));
                    }
                } else {
                    let (row, col) =
                        parse_cell_ref(&bytes[col_start..col_end], &expr[row_start..i])?;
                    tokens.push(FormulaToken::CellRef(row, col));
                }
            }
            _ => return None,
        }
    }
    (depth == 0).then_some(tokens)
}

/// Recursive descent parser: expression = term (('+' | '-') term)*
fn eval_expression(
    tokens: &[FormulaToken],
    pos: usize,
    context: &mut Evaluation<'_>,
) -> Option<(f64, usize)> {
    let (mut left, mut p) = eval_term(tokens, pos, context)?;
    while p < tokens.len() {
        match &tokens[p] {
            FormulaToken::Op('+') => {
                let (right, np) = eval_term(tokens, p + 1, context)?;
                left += right;
                p = np;
            }
            FormulaToken::Op('-') => {
                let (right, np) = eval_term(tokens, p + 1, context)?;
                left -= right;
                p = np;
            }
            _ => break,
        }
    }
    Some((left, p))
}

/// term = power (('*' | '/') power)*
fn eval_term(
    tokens: &[FormulaToken],
    pos: usize,
    context: &mut Evaluation<'_>,
) -> Option<(f64, usize)> {
    let (mut left, mut p) = eval_power(tokens, pos, context)?;
    while p < tokens.len() {
        match &tokens[p] {
            FormulaToken::Op('*') => {
                let (right, np) = eval_power(tokens, p + 1, context)?;
                left *= right;
                p = np;
            }
            FormulaToken::Op('/') => {
                let (right, np) = eval_power(tokens, p + 1, context)?;
                if context.table.is_some() {
                    if right == 0.0 {
                        return None;
                    }
                    left /= right;
                }
                p = np;
            }
            _ => break,
        }
    }
    Some((left, p))
}

/// Excel binds signs and postfix percentages before powers, and follows
/// the same left-to-right rule for chained powers as for other operators.
fn eval_power(
    tokens: &[FormulaToken],
    pos: usize,
    context: &mut Evaluation<'_>,
) -> Option<(f64, usize)> {
    let (mut base, mut end) = eval_percent(tokens, pos, context)?;
    while matches!(tokens.get(end), Some(FormulaToken::Op('^'))) {
        let (exponent, next) = eval_percent(tokens, end + 1, context)?;
        base = numeric_power(base, exponent, context)?;
        end = next;
    }
    Some((base, end))
}

fn eval_percent(
    tokens: &[FormulaToken],
    pos: usize,
    context: &mut Evaluation<'_>,
) -> Option<(f64, usize)> {
    let (mut value, mut end) = eval_factor(tokens, pos, context)?;
    while matches!(tokens.get(end), Some(FormulaToken::Op('%'))) {
        if context.table.is_some() {
            value /= 100.0;
            if !value.is_finite() {
                return None;
            }
        }
        end += 1;
    }
    Some((value, end))
}

fn numeric_power(base: f64, exponent: f64, context: &Evaluation<'_>) -> Option<f64> {
    if context.table.is_none() {
        return Some(0.0); // syntax-only pass of an inactive branch
    }
    if !base.is_finite() || !exponent.is_finite() || (base == 0.0 && exponent == 0.0) {
        return None;
    }
    let value = base.powf(exponent);
    value.is_finite().then_some(value)
}

/// factor = ('+' | '-')* (Number | CellRef | function | '(' expression ')')
fn eval_factor(
    tokens: &[FormulaToken],
    mut pos: usize,
    context: &mut Evaluation<'_>,
) -> Option<(f64, usize)> {
    let mut negate = false;
    loop {
        match tokens.get(pos)? {
            FormulaToken::Op('-') => negate = !negate,
            FormulaToken::Op('+') => {}
            _ => break,
        }
        pos += 1;
    }
    let (value, end) = match tokens.get(pos)? {
        FormulaToken::Number(n) => {
            (context.table.is_none() || n.is_finite()).then_some((*n, pos + 1))
        }
        FormulaToken::Boolean(value) => Some((f64::from(u8::from(*value)), pos + 1)),
        FormulaToken::Function(function) => eval_function(*function, tokens, pos + 1, context),
        FormulaToken::CellRef(..) if context.table.is_none() => Some((0.0, pos + 1)),
        FormulaToken::CellRef(row, col) => {
            match cell_as_f64(context.table?, *row, *col) {
                Ok(Some(v)) => Some((v, pos + 1)),
                // Out-of-bounds reference: treat as 0 so a partly-overrun
                // formula still produces a result for the rows that do fit.
                Ok(None) => Some((0.0, pos + 1)),
                Err(b) => {
                    if context.bad.is_none() {
                        context.bad = Some(b);
                    }
                    // Tell the caller "this row can't be numerically
                    // resolved" by aborting the walk.
                    None
                }
            }
        }
        FormulaToken::LParen => {
            let (val, p) = eval_expression(tokens, pos + 1, context)?;
            if p < tokens.len() && matches!(tokens[p], FormulaToken::RParen) {
                Some((val, p + 1))
            } else {
                None
            }
        }
        _ => None,
    }?;
    Some((if negate { -value } else { value }, end))
}

fn eval_function(
    function: Function,
    tokens: &[FormulaToken],
    pos: usize,
    context: &mut Evaluation<'_>,
) -> Option<(f64, usize)> {
    match function {
        Function::Aggregate(aggregate) => {
            return eval_aggregate(aggregate, tokens, pos, context);
        }
        Function::Conditional(aggregate) => {
            return criteria::evaluate(aggregate, tokens, pos, context);
        }
        Function::ConditionalMany(aggregate) => {
            return criteria::evaluate_many(aggregate, tokens, pos, context);
        }
        Function::Lookup(kind) => return lookup::evaluate(kind, tokens, pos, context),
        Function::TableLookup(axis) => return lookup::evaluate_table(axis, tokens, pos, context),
        Function::Index => return lookup::evaluate_index(tokens, pos, context),
        Function::Match => return lookup::evaluate_match(tokens, pos, context),
        Function::Calendar(kind) => return date::evaluate(kind, tokens, pos, context),
        Function::Clock(kind) => return time::evaluate(kind, tokens, pos, context),
        Function::Presence(kind) => return presence::evaluate(kind, tokens, pos, context),
        Function::Quantile(kind) => return quantiles::evaluate(kind, tokens, pos, context),
        Function::Workdays(kind, intl) => {
            return workdays::evaluate(kind, intl, tokens, pos, context);
        }
        Function::SumProduct => return product::evaluate(tokens, pos, context),
        Function::SumSquares => return squares::evaluate(tokens, pos, context),
        Function::NumberValue => return numbervalue::evaluate(tokens, pos, context),
        Function::Annuity(kind) => return annuity::evaluate(kind, tokens, pos, context),
        Function::NetPresentValue => return cashflow::periodic(tokens, pos, context),
        Function::DatedNetPresentValue => return cashflow::dated(tokens, pos, context),
        Function::Multiple(kind) => return multiples::evaluate(kind, tokens, pos, context),
        Function::Text(kind) => return text::evaluate(kind, tokens, pos, context),
        Function::Mean(kind) => return means::evaluate(kind, tokens, pos, context),
        Function::Rank(kind) => return order::rank(kind, tokens, pos, context),
        Function::Pairs(kind) => return pairs::evaluate(kind, tokens, pos, context),
        Function::Nth(extent) => return order::nth(extent, tokens, pos, context),
        Function::If => return control::evaluate_if(tokens, pos, context),
        Function::IfError => return control::evaluate_if_error(tokens, pos, context),
        Function::Ifs => return control::evaluate_ifs(tokens, pos, context),
        Function::Choose => return control::evaluate_choose(tokens, pos, context),
        Function::Switch => return control::evaluate_switch(tokens, pos, context),
        Function::Logical(op) => return control::evaluate_logical(op, tokens, pos, context),
        _ => {}
    }
    if !matches!(tokens.get(pos), Some(FormulaToken::LParen)) {
        return None;
    }
    let (value, end) = eval_expression(tokens, pos + 1, context)?;
    let (value, end) = match function {
        Function::Abs => (value.abs(), end),
        Function::SquareRoot => (if value == 0.0 { 0.0 } else { value.sqrt() }, end),
        Function::Round(mode) => {
            let (places, end) = if matches!(tokens.get(end), Some(FormulaToken::Separator)) {
                eval_expression(tokens, end + 1, context)?
            } else if matches!(mode, Rounding::Truncate) {
                (0.0, end)
            } else {
                return None;
            };
            let rounded = if context.table.is_some() {
                round_decimal(value, places, mode)?
            } else {
                0.0
            };
            (rounded, end)
        }
        Function::Power => {
            if !matches!(tokens.get(end), Some(FormulaToken::Separator)) {
                return None;
            }
            let (exponent, end) = eval_expression(tokens, end + 1, context)?;
            (numeric_power(value, exponent, context)?, end)
        }
        _ => unreachable!("aggregates and control functions are handled above"),
    };
    if !matches!(tokens.get(end), Some(FormulaToken::RParen)) {
        return None;
    }
    (context.table.is_none() || value.is_finite()).then_some((value, end + 1))
}

#[derive(Clone, Copy, Debug)]
enum Rounding {
    Nearest,
    Away,
    Toward,
    Truncate,
}

/// Round the shortest decimal representation rather than scaling the binary
/// float. Scaling can put a decimal tie like 1.005 just below 100.5 and can
/// overflow even when the rounded result itself is representable.
fn round_decimal(value: f64, places: f64, mode: Rounding) -> Option<f64> {
    if !value.is_finite() || places.fract() != 0.0 {
        return None;
    }
    if value == 0.0 {
        return Some(0.0);
    }
    let away = matches!(mode, Rounding::Away);
    if places <= -309.0 {
        // A non-zero step of 1e309 or more cannot be represented.
        return (!away).then_some(0.0);
    }
    if places >= 324.0 || (places >= 0.0 && value.fract() == 0.0) {
        return Some(value);
    }
    if places == 0.0 {
        // Directed rounding to a whole number needs no decimal conversion.
        let integral = match mode {
            Rounding::Away => Some(value.abs().ceil().copysign(value)),
            Rounding::Toward | Rounding::Truncate => Some(value.trunc()),
            Rounding::Nearest => None,
        };
        if let Some(integral) = integral {
            return Some(if integral == 0.0 { 0.0 } else { integral });
        }
    }
    let places = places as i32;
    let decimal = if value.is_subnormal() {
        // The shortest spelling of the smallest float is 5e-324, but
        // its value is below the midpoint when rounding to 323 places.
        format!("{:.16e}", value.abs())
    } else {
        format!("{:e}", value.abs())
    };
    let (mantissa, exponent) = decimal.split_once('e')?;
    let keep = exponent.parse::<i32>().ok()? + places + 1;
    let mut units = 0u64;
    if keep < 0 {
        units = u64::from(away);
    } else {
        let mut digits = mantissa.bytes().filter(|&digit| digit != b'.');
        for _ in 0..keep {
            let Some(digit) = digits.next() else {
                return Some(value);
            };
            units = units * 10 + u64::from(digit - b'0');
        }
        let Some(first_discarded) = digits.next() else {
            return Some(value);
        };
        let increment = match mode {
            Rounding::Nearest => first_discarded >= b'5',
            Rounding::Away => first_discarded != b'0' || digits.any(|digit| digit != b'0'),
            Rounding::Toward | Rounding::Truncate => false,
        };
        units += u64::from(increment);
    }
    if units == 0 {
        return Some(0.0);
    }
    let rounded = format!("{units}e{}", -places).parse::<f64>().ok()?;
    rounded.is_finite().then_some(rounded.copysign(value))
}

#[derive(Clone, Copy, Debug)]
enum Aggregate {
    Sum,
    Average,
    Min,
    Max,
    Count,
    Median,
    Dispersion(dispersion::Kind),
}

/// Aggregate references skip empty and non-numeric cells. Numeric text is useful
/// in imported tables and follows the same conversion as arithmetic references.
fn aggregate_cell(table: &DataTable, row: usize, col: usize) -> Option<f64> {
    table.get(row, col).and_then(dispersion::cell_number)
}

fn eval_aggregate(
    function: Aggregate,
    tokens: &[FormulaToken],
    mut pos: usize,
    context: &mut Evaluation<'_>,
) -> Option<(f64, usize)> {
    if !matches!(tokens.get(pos), Some(FormulaToken::LParen)) {
        return None;
    }
    pos += 1;
    let mut value: f64 = 0.0;
    let mut count = 0usize;
    let mut median_values = Vec::new();
    let mut moments = dispersion::Moments::default();
    let spread = matches!(function, Aggregate::Dispersion(_));
    let mut add = |n: f64| {
        value = match function {
            Aggregate::Min if count > 0 => value.min(n),
            Aggregate::Max if count > 0 => value.max(n),
            Aggregate::Min | Aggregate::Max => n,
            Aggregate::Sum | Aggregate::Average => value + n,
            Aggregate::Count => value,
            Aggregate::Median => {
                if n.is_finite() {
                    median_values.push(n);
                }
                value
            }
            Aggregate::Dispersion(_) => {
                moments.add(n);
                value
            }
        };
        count += 1;
    };
    loop {
        match tokens.get(pos..)? {
            [
                FormulaToken::CellRef(r1, c1),
                FormulaToken::Range,
                FormulaToken::CellRef(r2, c2),
                ..,
            ] => {
                // Intersect with the loaded table before walking the rectangle.
                if let Some(table) = context.table {
                    let end_row = r1.max(r2).saturating_add(1).min(table.row_count());
                    let end_col = c1.max(c2).saturating_add(1).min(table.col_count());
                    for row in *r1.min(r2)..end_row {
                        for col in *c1.min(c2)..end_col {
                            if let Some(n) = aggregate_cell(table, row, col) {
                                add(n);
                            }
                        }
                    }
                }
                pos += 3;
            }
            [
                FormulaToken::CellRef(row, col),
                FormulaToken::Separator | FormulaToken::RParen,
                ..,
            ] => {
                if let Some(n) = context
                    .table
                    .and_then(|table| aggregate_cell(table, *row, *col))
                {
                    add(n);
                }
                pos += 1;
            }
            [
                FormulaToken::Text(s),
                FormulaToken::Separator | FormulaToken::RParen,
                ..,
            ] if spread => {
                if context.table.is_some() {
                    let n = s.trim().parse::<f64>().ok().filter(|n| n.is_finite())?;
                    add(n);
                }
                pos += 1;
            }
            _ => {
                let (n, end) = eval_expression(tokens, pos, context)?;
                if context.table.is_some() {
                    if spread && !n.is_finite() {
                        return None;
                    }
                    add(n);
                }
                pos = end;
            }
        }
        match tokens.get(pos)? {
            FormulaToken::Separator => pos += 1,
            FormulaToken::RParen => break,
            _ => return None,
        }
    }
    if context.table.is_none() {
        return Some((0.0, pos + 1));
    }
    let result = match function {
        Aggregate::Count => count as f64,
        Aggregate::Average if count == 0 => return None,
        Aggregate::Average => value / count as f64,
        Aggregate::Median => median(&mut median_values)?,
        Aggregate::Dispersion(kind) => moments.result(kind)?,
        _ => value,
    };
    Some((result, pos + 1))
}

fn median(values: &mut [f64]) -> Option<f64> {
    let len = values.len();
    if len == 0 {
        return None;
    }
    // Selection is linear and need not sort the entire input range.
    let (lower, upper_middle, _) = values.select_nth_unstable_by(len / 2, f64::total_cmp);
    if len.is_multiple_of(2) {
        let lower_middle = lower.iter().copied().max_by(f64::total_cmp)?;
        Some(lower_middle.midpoint(*upper_middle))
    } else {
        Some(*upper_middle)
    }
}
