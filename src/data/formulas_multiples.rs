//! Spreadsheet rounding to a specified increment.

use super::control::arguments;
use super::{Evaluation, FormulaToken as Token, eval_complete};

#[derive(Clone, Copy, Debug)]
pub(super) enum Kind {
    Nearest,
    Ceiling,
    Floor,
}

pub(super) fn evaluate(
    kind: Kind,
    tokens: &[Token],
    pos: usize,
    context: &mut Evaluation<'_>,
) -> Option<(f64, usize)> {
    let ([number, significance, mode], end) = arguments(tokens, pos)?;
    let nearest = matches!(kind, Kind::Nearest);
    if nearest && (significance.is_none() || mode.is_some()) {
        return None;
    }
    let number = eval_complete(number?, context)?;
    let significance = match significance {
        Some(arg) if nearest || !arg.is_empty() => eval_complete(arg, context)?,
        _ => 1.0,
    };
    let mode = match mode {
        Some(arg) if !arg.is_empty() => eval_complete(arg, context)?,
        _ => 0.0,
    };
    // Validate arity and syntax in a lazy branch without evaluating its values.
    if context.table.is_none() {
        return Some((0.0, end));
    }
    Some((round(kind, number, significance, mode)?, end))
}

fn round(kind: Kind, number: f64, significance: f64, mode: f64) -> Option<f64> {
    if !number.is_finite() || !significance.is_finite() || !mode.is_finite() {
        return None;
    }
    if number == 0.0 || significance == 0.0 {
        return Some(0.0);
    }
    let step = significance.abs();
    let quotient = number.abs() / step;
    if !quotient.is_finite() {
        return None;
    }
    let negative = number < 0.0;
    let units = match kind {
        Kind::Nearest => {
            if negative != (significance < 0.0) {
                return None;
            }
            let lower = quotient.floor();
            let midpoint = lower + 0.5;
            // A decimal midpoint can divide to the float just below it.
            // Consistently break that tie away from zero.
            if midpoint > lower && quotient.next_up() == midpoint {
                lower + 1.0
            } else {
                quotient.round()
            }
        }
        Kind::Ceiling | Kind::Floor => {
            let away = match kind {
                Kind::Ceiling => !negative || mode != 0.0,
                Kind::Floor => negative && mode == 0.0,
                Kind::Nearest => unreachable!(),
            };
            let exact = quotient.round();
            // One neighbouring float on either side of a nonzero integer can
            // be division residue, e.g. 0.3/0.1 or 0.07/0.01.
            if exact != 0.0 && (quotient == exact.next_down() || quotient == exact.next_up()) {
                exact
            } else if away {
                // A nonzero value can have a quotient that underflows to zero.
                quotient.ceil().max(1.0)
            } else {
                quotient.floor()
            }
        }
    };
    let magnitude = units * step;
    let signed = if negative && magnitude != 0.0 {
        -magnitude
    } else {
        magnitude
    };
    signed.is_finite().then_some(signed)
}
