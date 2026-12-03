//! Constant-rate, constant-payment cash flows (PMT, PV and FV).
use super::control::arguments;
use super::{Evaluation, FormulaToken as Token, eval_complete};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Payment,
    Present,
    Future,
}

pub(super) fn evaluate(
    kind: Kind,
    tokens: &[Token],
    pos: usize,
    context: &mut Evaluation<'_>,
) -> Option<(f64, usize)> {
    let ([rate, periods, amount, balance, timing], end) = arguments(tokens, pos)?;
    let rate = eval_complete(rate?, context)?;
    let periods = eval_complete(periods?, context)?;
    let balance = balance.filter(|arg| !arg.is_empty());
    let amount = match amount.filter(|arg| !arg.is_empty()) {
        Some(arg) => eval_complete(arg, context)?,
        // PV and FV can describe a lump sum with no recurring payment.
        None if kind != Kind::Payment && balance.is_some() => 0.0,
        None => return None,
    };
    let mut number_or_zero = |arg: Option<&[Token]>| match arg.filter(|arg| !arg.is_empty()) {
        Some(arg) => eval_complete(arg, context),
        None => Some(0.0),
    };
    let balance = number_or_zero(balance)?;
    let timing = number_or_zero(timing)?;
    if context.table.is_none() {
        return Some((0.0, end));
    }

    if ![rate, periods, amount, balance]
        .iter()
        .all(|n| n.is_finite())
        || rate <= -1.0
        || periods < 0.0
        || (kind == Kind::Payment && periods == 0.0)
    {
        return None;
    }
    let due = match timing {
        0.0 => 1.0,
        1.0 => 1.0 + rate,
        _ => return None,
    };

    let accrued = periods * rate.ln_1p();
    // Solve PMT on whichever side of the timeline avoids unbounded growth.
    // The two valuation functions always solve on their requested side.
    let present_side = match kind {
        Kind::Present => true,
        Kind::Future => false,
        Kind::Payment => rate >= 0.0,
    };
    let exponent = if present_side { -accrued } else { accrued };
    let growth = exponent.exp();
    let factor = if exponent == 0.0 {
        periods
    } else {
        // This limit is nper as rate tends to zero. powf(1 + rate, nper) - 1
        // would first round 1 + rate to 1 for tiny interest rates.
        let delta = exponent.exp_m1();
        (if present_side { -delta } else { delta }) / rate
    } * due;

    // A zero cash flow stays zero even when the factor exceeds the f64 range.
    let scale = |cash: f64, factor| if cash == 0.0 { 0.0 } else { cash * factor };
    let value = match kind {
        Kind::Present | Kind::Future => -scale(balance, growth) - scale(amount, factor),
        Kind::Payment if present_side => (-amount - scale(balance, growth)) / factor,
        Kind::Payment => (-balance - scale(amount, growth)) / factor,
    };
    value
        .is_finite()
        .then_some(if value == 0.0 { 0.0 } else { value })
        .map(|value| (value, end))
}
