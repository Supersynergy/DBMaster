//! Typed one-to-many lookup, with bounded evidence and exact decimal sums.

use std::{cmp::Ordering, collections::HashMap};

use anyhow::{Context, Result, ensure};
use chrono::{Datelike, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use dbmaster::data::{
    CellValue, DataTable,
    decimal::Exact,
    times::{NANOS_PER_DAY, NANOS_PER_SEC},
};

use super::{Key, Status as KeyStatus, finish_digests, hash_cell, hash_len, hash_table, selected};

#[derive(Debug, Clone, Copy)]
pub(crate) struct Spec<'a> {
    pub(crate) source_key: usize,
    pub(crate) reference_key: usize,
    pub(crate) value: Option<usize>,
    pub(crate) criterion: Option<(usize, Criterion<'a>)>,
    pub(crate) program: Option<Program<'a>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NumberOrder {
    Equal,
    Less,
    AtMost,
    Greater,
    AtLeast,
}

impl NumberOrder {
    pub(crate) fn symbol(self) -> &'static str {
        match self {
            Self::Equal => "=",
            Self::Less => "<",
            Self::AtMost => "<=",
            Self::Greater => ">",
            Self::AtLeast => ">=",
        }
    }

    fn accepts(self, compared: Ordering) -> bool {
        match self {
            Self::Equal => compared.is_eq(),
            Self::Less => compared.is_lt(),
            Self::AtMost => compared.is_le(),
            Self::Greater => compared.is_gt(),
            Self::AtLeast => compared.is_ge(),
        }
    }
}

/// Decimal comparison is tied to a declared Decimal128 column. Values must
/// fit that type as stored; an edited cell needing rounding is not a match.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DecimalLimit {
    order: NumberOrder,
    threshold: Exact,
    scale: u32,
    exclusive_bound: i128,
    projected: Option<(i128, Ordering)>,
}

fn at_scale(value: Exact, scale: u32) -> Option<(i128, Ordering)> {
    if scale >= value.scale() {
        return value.raw_scaled(scale).map(|raw| (raw, Ordering::Equal));
    }
    let raw = value.raw_scaled(value.scale())?;
    let divisor = 10_i128.checked_pow(value.scale() - scale)?;
    Some((raw / divisor, (raw % divisor).cmp(&0)))
}

impl DecimalLimit {
    pub(crate) fn new(
        order: NumberOrder,
        threshold: Exact,
        precision: u8,
        scale: i8,
    ) -> Option<Self> {
        let scale = u32::try_from(scale).ok()?;
        let exclusive_bound = 10_i128.checked_pow(u32::from(precision))?;
        (precision > 0 && scale <= u32::from(precision)).then(|| Self {
            order,
            threshold,
            scale,
            exclusive_bound,
            projected: at_scale(threshold, scale),
        })
    }

    fn matches(self, cell: &CellValue) -> bool {
        let Some((raw, Ordering::Equal)) =
            Exact::of_cell(cell).and_then(|value| at_scale(value, self.scale))
        else {
            return false;
        };
        if raw.unsigned_abs() >= self.exclusive_bound as u128 {
            return false;
        }
        let compared = match self.projected {
            // If the whole part agrees, the unrounded remainder determines
            // which side of a threshold between stored values this cell is.
            Some((threshold, remainder)) => raw.cmp(&threshold).then(remainder.reverse()),
            // A plain decimal whose scaled digits overflow i128 is outside
            // the entire declared column, so its sign decides the direction.
            None if self
                .threshold
                .raw_scaled(self.threshold.scale())
                .is_some_and(|raw| raw < 0) =>
            {
                Ordering::Greater
            }
            None => Ordering::Less,
        };
        self.order.accepts(compared)
    }
}

/// Parse the calendar and clock of an unzoned value without interpreting
/// it as an instant or accepting an offset or a date alone.
pub(crate) fn local_timestamp(raw: &str) -> Option<NaiveDateTime> {
    let (date, time) = raw.split_once([' ', 'T'])?;
    let (year, month_day) = date.split_at_checked(date.len().checked_sub(6)?)?;
    // The usual four digits and Chrono's signed extended years both occur
    // in native timestamp cells. Never drop a row just for its year width.
    let year_digits = year.strip_prefix(['+', '-']).unwrap_or(year);
    if !(4..=6).contains(&year_digits.len()) || !year_digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let digits_and = |bytes: &[u8], separators: &[(usize, u8)]| {
        bytes.iter().enumerate().all(|(index, b)| {
            separators
                .iter()
                .find(|(pos, _)| *pos == index)
                .map_or_else(|| b.is_ascii_digit(), |(_, expected)| b == expected)
        })
    };
    if !digits_and(month_day.as_bytes(), &[(0, b'-'), (3, b'-')]) {
        return None;
    }
    let (format, separators): (&str, &[(usize, u8)]) = match time.len() {
        5 => ("%H:%M", &[(2, b':')]),
        8 => ("%H:%M:%S", &[(2, b':'), (5, b':')]),
        10..=18 => ("%H:%M:%S%.f", &[(2, b':'), (5, b':'), (8, b'.')]),
        _ => return None,
    };
    if !digits_and(time.as_bytes(), separators) {
        return None;
    }
    let day = NaiveDate::from_ymd_opt(
        year.parse().ok()?,
        month_day[1..3].parse().ok()?,
        month_day[4..6].parse().ok()?,
    )?;
    let clock = NaiveTime::parse_from_str(time, format).ok()?;
    (clock.nanosecond() < NANOS_PER_SEC as u32).then_some(day.and_time(clock))
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Criterion<'a> {
    Text(&'a str),
    TextContains(&'a str),
    Integer(i64),
    IntegerCompare(NumberOrder, i64),
    DecimalCompare(DecimalLimit),
    DateCompare(NumberOrder, NaiveDate),
    ClockCompare(NumberOrder, i64),
    TimestampCompare(NumberOrder, NaiveDateTime),
    Boolean(bool),
    Null,
}

impl Criterion<'_> {
    pub(crate) fn matches(self, cell: &CellValue) -> bool {
        match (self, cell) {
            (Self::Text(expected), CellValue::String(actual)) => expected == actual,
            (Self::TextContains(expected), CellValue::String(actual)) => {
                !expected.is_empty() && actual.contains(expected)
            }
            (Self::Integer(expected), CellValue::Int(actual)) => expected == *actual,
            (Self::IntegerCompare(order, threshold), CellValue::Int(actual)) => {
                order.accepts(actual.cmp(&threshold))
            }
            (Self::DecimalCompare(limit), actual) => limit.matches(actual),
            (Self::DateCompare(order, threshold), CellValue::Date(actual)) => {
                NaiveDate::parse_from_str(actual, "%Y-%m-%d")
                    .is_ok_and(|date| order.accepts(date.cmp(&threshold)))
            }
            (Self::ClockCompare(order, threshold), CellValue::Time(actual)) => {
                (0..NANOS_PER_DAY).contains(actual) && order.accepts(actual.cmp(&threshold))
            }
            (Self::TimestampCompare(order, threshold), CellValue::DateTime(actual)) => {
                local_timestamp(actual)
                    .is_some_and(|timestamp| order.accepts(timestamp.cmp(&threshold)))
            }
            (Self::Boolean(expected), CellValue::Bool(actual)) => expected == *actual,
            (Self::Null, CellValue::Null) => true,
            _ => false,
        }
    }

    fn hash(self, digest: &mut blake3::Hasher) {
        match self {
            Self::Text(text) => {
                digest.update(b"t");
                hash_len(digest, text.len());
                digest.update(text.as_bytes());
            }
            Self::TextContains(text) => {
                digest.update(b"s");
                hash_len(digest, text.len());
                digest.update(text.as_bytes());
            }
            Self::IntegerCompare(order, value) => {
                digest.update(b"o");
                let symbol = order.symbol();
                hash_len(digest, symbol.len());
                digest.update(symbol.as_bytes());
                digest.update(&value.to_le_bytes());
            }
            Self::DecimalCompare(limit) => {
                digest.update(b"d");
                let symbol = limit.order.symbol();
                hash_len(digest, symbol.len());
                digest.update(symbol.as_bytes());
                let threshold = limit.threshold.text();
                hash_len(digest, threshold.len());
                digest.update(threshold.as_bytes());
                digest.update(&limit.scale.to_le_bytes());
                digest.update(&limit.exclusive_bound.to_le_bytes());
            }
            Self::DateCompare(order, threshold) => {
                digest.update(b"D");
                let symbol = order.symbol();
                hash_len(digest, symbol.len());
                digest.update(symbol.as_bytes());
                digest.update(&threshold.num_days_from_ce().to_le_bytes());
            }
            Self::ClockCompare(order, threshold) => {
                digest.update(b"H");
                let symbol = order.symbol();
                hash_len(digest, symbol.len());
                digest.update(symbol.as_bytes());
                digest.update(&threshold.to_le_bytes());
            }
            Self::TimestampCompare(order, threshold) => {
                digest.update(b"T");
                let symbol = order.symbol();
                hash_len(digest, symbol.len());
                digest.update(symbol.as_bytes());
                let encoded = threshold.and_utc();
                digest.update(&encoded.timestamp().to_le_bytes());
                digest.update(&encoded.timestamp_subsec_nanos().to_le_bytes());
            }
            Self::Integer(value) => {
                digest.update(b"i");
                digest.update(&value.to_le_bytes());
            }
            Self::Boolean(value) => {
                digest.update(&[b'b', u8::from(value)]);
            }
            Self::Null => {
                digest.update(b"n");
            }
        }
    }
}

pub(crate) const FILTER_LEAVES: usize = 6;
pub(crate) const FILTER_DEPTH: usize = 4;
const FILTER_STEPS: usize = FILTER_LEAVES * FILTER_DEPTH;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Logic {
    #[default]
    All,
    Any,
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Condition(u8),
    Group(Logic, u8),
}

/// Ordered, bounded postfix program. It is built from checked column
/// bindings, and evaluated with a fixed, allocation-free row stack.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Program<'a> {
    terms: [Option<(usize, Criterion<'a>)>; FILTER_LEAVES],
    steps: [Option<Step>; FILTER_STEPS],
    terms_len: usize,
    steps_len: usize,
}

impl<'a> Program<'a> {
    pub(crate) fn condition(&mut self, term: (usize, Criterion<'a>)) -> Result<()> {
        ensure!(self.terms_len < FILTER_LEAVES, "Too many filter conditions");
        self.push(Step::Condition(self.terms_len as u8))?;
        self.terms[self.terms_len] = Some(term);
        self.terms_len += 1;
        Ok(())
    }

    pub(crate) fn group(&mut self, op: Logic, count: usize) -> Result<()> {
        ensure!(
            (1..=FILTER_LEAVES).contains(&count),
            "Invalid filter group size"
        );
        self.push(Step::Group(op, count as u8))
    }

    fn push(&mut self, step: Step) -> Result<()> {
        let slot = self
            .steps
            .get_mut(self.steps_len)
            .context("Too many filter steps")?;
        *slot = Some(step);
        self.steps_len += 1;
        Ok(())
    }

    pub(crate) fn columns(&self) -> impl Iterator<Item = usize> + '_ {
        self.terms.iter().flatten().map(|(col, _)| *col)
    }

    pub(crate) fn remap(mut self, map: impl Fn(usize) -> usize) -> Self {
        for (col, _) in self.terms.iter_mut().flatten() {
            *col = map(*col);
        }
        self
    }

    fn hash(&self, digest: &mut blake3::Hasher) {
        hash_len(digest, self.terms_len);
        for (_, term) in self.terms.iter().flatten() {
            term.hash(digest);
        }
        hash_len(digest, self.steps_len);
        for step in self.steps.iter().flatten() {
            let bytes = match *step {
                Step::Condition(slot) => [0, slot],
                Step::Group(Logic::All, count) => [1, count],
                Step::Group(Logic::Any, count) => [2, count],
            };
            digest.update(&bytes);
        }
    }

    fn witness(
        &self,
        reference: &DataTable,
        row: usize,
        mut digest: Option<&mut blake3::Hasher>,
    ) -> Result<Option<u8>> {
        ensure!(self.steps_len > 0, "Empty filter program");
        let mut stack = [None; FILTER_LEAVES];
        let mut used = 0usize;
        for step in self.steps.iter().flatten() {
            match *step {
                Step::Condition(slot) => {
                    let (column, criterion) =
                        self.terms[usize::from(slot)].context("Unbound filter condition")?;
                    let value = selected(reference, row, column).context("Reference filter")?;
                    if let Some(digest) = digest.as_deref_mut() {
                        hash_cell(digest, value);
                    }
                    *stack.get_mut(used).context("Filter stack overflow")? =
                        criterion.matches(value).then_some(1 << slot);
                    used += 1;
                }
                Step::Group(op, count) => {
                    let start = used
                        .checked_sub(usize::from(count))
                        .context("Incomplete filter group")?;
                    let group = &stack[start..used];
                    let matched = match op {
                        Logic::All => group.iter().all(Option::is_some),
                        Logic::Any => group.iter().any(Option::is_some),
                    };
                    let mask = group.iter().flatten().fold(0, |mask, leaf| mask | leaf);
                    stack[start] = matched.then_some(mask);
                    used = start + 1;
                }
            }
        }
        ensure!(used == 1, "Incomplete filter program");
        Ok(stack[0])
    }
}

impl Spec<'_> {
    pub(crate) fn filter_columns(&self) -> impl Iterator<Item = usize> + '_ {
        self.criterion
            .iter()
            .map(|(col, _)| *col)
            .chain(self.program.iter().flat_map(Program::columns))
    }

    pub(crate) fn witness(
        &self,
        reference: &DataTable,
        row: usize,
        digest: Option<&mut blake3::Hasher>,
    ) -> Result<Option<u8>> {
        if let Some(program) = &self.program {
            ensure!(
                self.criterion.is_none(),
                "Use a simple filter or a grouped filter, not both"
            );
            return program.witness(reference, row, digest);
        }
        if let Some((col, criterion)) = self.criterion {
            let filter = selected(reference, row, col).context("Reference filter")?;
            if let Some(digest) = digest {
                hash_cell(digest, filter);
            }
            return Ok(criterion.matches(filter).then_some(1));
        }
        Ok(Some(0))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Value,
    Missing,
    FilteredOut,
    AllValuesMissing,
    InvalidAmount,
    Overflow,
    BlankKey,
    InvalidKey,
}

impl Status {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::Value => "value",
            Self::Missing => "missing",
            Self::FilteredOut => "filtered_out",
            Self::AllValuesMissing => "all_values_missing",
            Self::InvalidAmount => "invalid_amount",
            Self::Overflow => "overflow",
            Self::BlankKey => "blank_key",
            Self::InvalidKey => "invalid_key",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Outcome {
    pub(crate) status: Status,
    pub(crate) value: CellValue,
}

impl Outcome {
    fn null(status: Status) -> Self {
        Self {
            status,
            value: CellValue::Null,
        }
    }

    fn count(status: Status, value: usize) -> Self {
        match i64::try_from(value) {
            Ok(value) => Self {
                status,
                value: CellValue::Int(value),
            },
            Err(_) => Self::null(Status::Overflow),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Evidence {
    pub(crate) joined: usize,
    pub(crate) included: usize,
    pub(crate) numeric: usize,
    pub(crate) zeros: usize,
    pub(crate) blank: usize,
    pub(crate) empty_text: usize,
    pub(crate) invalid: usize,
    pub(crate) rows: Vec<usize>,
    pub(crate) row_masks: Vec<u8>,
    pub(crate) first_null: Option<usize>,
    pub(crate) first_zero: Option<usize>,
    pub(crate) first_empty_text: Option<usize>,
    pub(crate) first_invalid: Option<usize>,
    pub(crate) first_overflow: Option<usize>,
}

#[derive(Debug)]
pub(crate) struct Sample {
    pub(crate) source_row: usize,
    pub(crate) outcome: Outcome,
    pub(crate) evidence: Evidence,
}

#[derive(Debug)]
pub(crate) struct Report {
    pub(crate) digest: [u8; 32],
    pub(crate) lineage_digest: [u8; 32],
    pub(crate) blank_ref_keys: usize,
    pub(crate) invalid_ref_keys: usize,
    pub(crate) sample: Vec<Sample>,
    pub(crate) rows: Option<Vec<Outcome>>,
    counts: [usize; 8],
}

impl Report {
    pub(crate) fn count(&self, status: Status) -> usize {
        self.counts[status as usize]
    }
}

const FIRST_ROWS: usize = 8;
const EVIDENCE_ROWS: usize = 5;

/// Widen only a group whose intermediate sum cannot fit Exact. A decimal
/// scaled to 38 places has at most 77 digits; even usize::MAX rows on
/// 64-bit targets have a total magnitude below 98 digits. Each uncarried
/// limb adds chunks below 10^17, so signed i128 bins cannot overflow here.
const LIMBS: usize = 11;
const BASE: i128 = 1_000_000_000;
// Exact::parse accepts at most 38 places; this is also checked by the wide-scale fixture.
const SCALE: u32 = 38;

#[derive(Default)]
struct WideSum([i128; LIMBS]);

impl WideSum {
    fn add(&mut self, amount: Exact) {
        let (scale, raw) = (0..=SCALE)
            .find_map(|s| amount.raw_scaled(s).map(|raw| (s, raw)))
            .expect("an Exact has a representable native scale");
        let shift = SCALE - scale;
        let mut slot = (shift / 9) as usize;
        let factor = 10i128.pow(shift % 9) * if raw < 0 { -1 } else { 1 };
        let mut digits = raw.unsigned_abs();
        while digits != 0 {
            self.0[slot] += ((digits % BASE as u128) as i128) * factor;
            digits /= BASE as u128;
            slot += 1;
        }
    }

    fn normalized(mut bins: [i128; LIMBS]) -> [i128; LIMBS] {
        for i in 0..LIMBS - 1 {
            bins[i + 1] += bins[i].div_euclid(BASE);
            bins[i] = bins[i].rem_euclid(BASE);
        }
        bins
    }

    fn exact(&self) -> Option<Exact> {
        use std::fmt::Write;
        let signed = Self::normalized(self.0);
        let negative = signed[LIMBS - 1] < 0;
        let positive = if negative {
            Self::normalized(self.0.map(|v| -v))
        } else {
            signed
        };
        let Some(high) = positive.iter().rposition(|v| *v != 0) else {
            return Some(Exact::from_raw(0, 0));
        };
        let mut digits = if negative {
            format!("-{}", positive[high])
        } else {
            positive[high].to_string()
        };
        for part in positive[..high].iter().rev() {
            write!(digits, "{part:09}").ok()?;
        }
        let mut scale = SCALE;
        while scale != 0 && digits.ends_with('0') {
            digits.pop();
            scale -= 1;
        }
        Some(Exact::from_raw(digits.parse().ok()?, scale))
    }
}

#[derive(Default)]
struct Group {
    joined: usize,
    included: usize,
    numeric: usize,
    zeros: usize,
    blank: usize,
    empty_text: usize,
    invalid: usize,
    overflow: bool,
    rows: [usize; EVIDENCE_ROWS],
    masks: [u8; EVIDENCE_ROWS],
    row_count: usize,
    sum: Option<Exact>,
    wide: Option<Box<WideSum>>,
    first_null: Option<usize>,
    first_zero: Option<usize>,
    first_empty_text: Option<usize>,
    first_invalid: Option<usize>,
    first_overflow: Option<usize>,
    outcome: Option<Outcome>,
}

impl Group {
    fn contribute(&mut self, row: usize, mask: u8) {
        if let Some(slot) = self.rows.get_mut(self.row_count) {
            *slot = row;
            self.masks[self.row_count] = mask;
            self.row_count += 1;
        }
    }

    fn include(&mut self, row: usize, amount: Option<&CellValue>, mask: u8) {
        self.included += 1;
        match amount {
            None => self.contribute(row, mask),
            Some(CellValue::Null) => {
                self.blank += 1;
                self.first_null.get_or_insert(row);
            }
            Some(CellValue::String(text)) if text.trim().is_empty() => {
                self.empty_text += 1;
                self.first_empty_text.get_or_insert(row);
            }
            Some(amount) => match exact_amount(amount) {
                Ok(amount) => {
                    self.numeric += 1;
                    if amount.raw_scaled(amount.scale()) == Some(0) {
                        self.zeros += 1;
                        self.first_zero.get_or_insert(row);
                    }
                    self.contribute(row, mask);
                    if !self.overflow {
                        self.add(amount);
                    }
                }
                Err(Status::Overflow) => {
                    self.numeric += 1;
                    self.overflow = true;
                    self.first_overflow.get_or_insert(row);
                }
                Err(_) => {
                    self.invalid += 1;
                    self.first_invalid.get_or_insert(row);
                }
            },
        }
    }

    fn add(&mut self, amount: Exact) {
        if let Some(wide) = &mut self.wide {
            wide.add(amount);
        } else if let Some(previous) = self.sum {
            self.sum = previous.checked_add(amount);
            if self.sum.is_none() {
                let mut wide = Box::<WideSum>::default();
                wide.add(previous);
                wide.add(amount);
                self.wide = Some(wide);
            }
        } else {
            self.sum = Some(amount);
        }
    }

    fn outcome(&mut self, sum: bool) -> &Outcome {
        self.outcome.get_or_insert_with(|| {
            if self.included == 0 {
                empty(Status::FilteredOut, sum)
            } else if !sum {
                Outcome::count(Status::Value, self.included)
            } else if self.invalid != 0 {
                Outcome::null(Status::InvalidAmount)
            } else if self.overflow {
                Outcome::null(Status::Overflow)
            } else if self.numeric == 0 {
                Outcome::null(Status::AllValuesMissing)
            } else {
                let sum = self
                    .sum
                    .or_else(|| self.wide.as_ref().and_then(|wide| wide.exact()));
                sum.map_or_else(
                    || Outcome::null(Status::Overflow),
                    |sum| Outcome {
                        status: Status::Value,
                        value: sum.to_cell(),
                    },
                )
            }
        })
    }

    fn evidence_kinds(&self) -> u8 {
        [
            self.first_null,
            self.first_empty_text,
            self.first_zero,
            self.first_invalid,
            self.first_overflow,
        ]
        .into_iter()
        .enumerate()
        .fold(0, |mask, (bit, row)| {
            mask | (u8::from(row.is_some()) << bit)
        })
    }

    fn evidence(&self) -> Evidence {
        Evidence {
            joined: self.joined,
            included: self.included,
            numeric: self.numeric,
            zeros: self.zeros,
            blank: self.blank,
            empty_text: self.empty_text,
            invalid: self.invalid,
            rows: self.rows[..self.row_count].to_vec(),
            row_masks: self.masks[..self.row_count].to_vec(),
            first_null: self.first_null,
            first_zero: self.first_zero,
            first_empty_text: self.first_empty_text,
            first_invalid: self.first_invalid,
            first_overflow: self.first_overflow,
        }
    }
}

/// Sum an already verified collection of distinct target rows with the same
/// exact arithmetic and NULL/error policies as materialised relation formulas.
pub(crate) fn sum_proven_cells<'a>(
    cells: impl IntoIterator<Item = &'a CellValue>,
) -> (CellValue, &'static str) {
    let mut group = Group::default();
    for (row, cell) in cells.into_iter().enumerate() {
        group.include(row, Some(cell), 0);
    }
    if group.included == 0 {
        return (CellValue::Null, Status::Missing.code());
    }
    let outcome = group.outcome(true);
    (outcome.value.clone(), outcome.status.code())
}

fn empty(status: Status, sum: bool) -> Outcome {
    if sum {
        Outcome::null(status)
    } else {
        Outcome::count(status, 0)
    }
}

/// Match the decimal parser's grammar independently of its storage limits.
/// A well-formed decimal that cannot fit is not a nonnumeric cell.
fn plain_decimal(text: &str) -> bool {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    (!whole.is_empty() || !fraction.is_empty())
        && whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
}

fn exact_amount(cell: &CellValue) -> Result<Exact, Status> {
    let parsed = Exact::of_cell(cell).or_else(|| match cell {
        CellValue::String(text) if text.contains('.') && plain_decimal(text) => {
            let last = text.trim_end_matches('0').trim_end_matches('.');
            Exact::parse(last)
                .or_else(|| matches!(last, "" | "+" | "-").then_some(Exact::from_raw(0, 0)))
        }
        _ => None,
    });
    parsed.ok_or_else(|| match cell {
        CellValue::String(text) if plain_decimal(text) => Status::Overflow,
        CellValue::Float(value) if value.is_finite() => Status::Overflow,
        _ => Status::InvalidAmount,
    })
}

pub(crate) fn evaluate(
    source: &DataTable,
    reference: &DataTable,
    spec: Spec<'_>,
    materialize: bool,
) -> Result<Report> {
    let mut digest = blake3::Hasher::new();
    let mut names = blake3::Hasher::new();
    digest.update(b"octa.related-aggregate.v3");
    digest.update(&[
        u8::from(spec.value.is_some()),
        u8::from(spec.criterion.is_some()),
        u8::from(spec.program.is_some()),
    ]);
    if let Some((_, criterion)) = spec.criterion {
        criterion.hash(&mut digest);
    }
    if let Some(program) = &spec.program {
        program.hash(&mut digest);
    }
    let columns = std::iter::once(spec.reference_key)
        .chain(spec.value)
        .chain(spec.filter_columns())
        .collect::<Vec<_>>();
    hash_table(&mut digest, &mut names, source, &[spec.source_key]).context("Source tab")?;
    hash_table(&mut digest, &mut names, reference, &columns).context("Reference tab")?;

    let mut report = Report {
        digest: [0; 32],
        lineage_digest: [0; 32],
        blank_ref_keys: 0,
        invalid_ref_keys: 0,
        sample: Vec::new(),
        rows: materialize.then(|| Vec::with_capacity(source.row_count())),
        counts: [0; 8],
    };
    let cell = |row, col| selected(reference, row, col).context("Reference tab");
    let mut index: HashMap<Key<'_>, Group> = HashMap::new();
    for row in 0..reference.row_count() {
        let key = cell(row, spec.reference_key)?;
        hash_cell(&mut digest, key);
        let value = spec.value.map(|col| cell(row, col)).transpose()?;
        if let Some(value) = value {
            hash_cell(&mut digest, value);
        }
        let witness = spec.witness(reference, row, Some(&mut digest))?;
        let key = match Key::parse(key) {
            Ok(key) => key,
            Err(KeyStatus::BlankKey) => {
                report.blank_ref_keys += 1;
                continue;
            }
            Err(_) => {
                report.invalid_ref_keys += 1;
                continue;
            }
        };
        let group = index.entry(key).or_default();
        group.joined += 1;
        if let Some(mask) = witness {
            group.include(row, value, mask);
        }
    }

    let sum = spec.value.is_some();
    let mut seen_evidence = 0;
    for row in 0..source.row_count() {
        let cell = selected(source, row, spec.source_key).context("Source tab")?;
        hash_cell(&mut digest, cell);
        let mut group = None;
        let absent = match Key::parse(cell) {
            Ok(key) => {
                group = index.get_mut(&key);
                empty(Status::Missing, sum)
            }
            Err(KeyStatus::BlankKey) => Outcome::null(Status::BlankKey),
            Err(_) => Outcome::null(Status::InvalidKey),
        };
        let kinds = group.as_deref().map_or(0, Group::evidence_kinds);
        let outcome = group
            .as_deref_mut()
            .map_or(&absent, |group| group.outcome(sum));
        let status = outcome.status;
        let sample = row < FIRST_ROWS
            || (status != Status::Value && report.count(status) == 0)
            || kinds & !seen_evidence != 0;
        seen_evidence |= kinds;
        report.counts[status as usize] += 1;
        if let Some(rows) = &mut report.rows {
            rows.push(outcome.clone());
        }
        if sample {
            let outcome = outcome.clone();
            report.sample.push(Sample {
                source_row: row,
                outcome,
                evidence: group.map_or_else(Evidence::default, |group| group.evidence()),
            });
        }
    }
    (report.digest, report.lineage_digest) = finish_digests(digest, names);
    Ok(report)
}

#[cfg(test)]
#[path = "related_aggregate_tests.rs"]
mod tests;
