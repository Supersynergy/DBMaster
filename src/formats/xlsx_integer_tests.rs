use super::exact_number;

#[test]
fn xlsx_integer_precision_checks_significant_digits_and_exact_binary_values() {
    let cases = [
        (0, true),
        (999_999_999_999_999, true),
        (-999_999_999_999_999, true),
        (1_000_000_000_000_000, true),
        (-4_000_000_000_000_000_000, true),
        (1_000_000_000_000_001, false),
        (-1_000_000_000_000_001, false),
        (9_000_000_000_000_050_000, false),
        (i64::MIN, false),
        (i64::MAX, false),
    ];
    for (value, numeric) in cases {
        assert_eq!(exact_number(value).is_some(), numeric, "{value}");
    }
}

#[test]
fn xlsx_integer_precision_agrees_with_decimal_text_and_ieee_bit_widths() {
    // An independent oracle: inspect decimal text without trailing zeros and
    // count bits after dropping the binary factors of two.
    for coefficient in [1u64, 12, 65_537, 456_789_012_345_678, 9_007_199_254_740_993] {
        for exponent in 0..=18 {
            let Some(n) = coefficient.checked_mul(10u64.pow(exponent)) else {
                continue;
            };
            let Ok(n) = i64::try_from(n) else { continue };
            for n in [n, -n] {
                let bits = n.unsigned_abs() >> n.unsigned_abs().trailing_zeros();
                let significant = n.unsigned_abs().to_string();
                let expected = significant.trim_end_matches('0').len() <= 15
                    && 64 - bits.leading_zeros() <= f64::MANTISSA_DIGITS;
                let out = exact_number(n);
                assert_eq!(out.is_some(), expected, "{n}");
                if let Some(value) = out {
                    assert_eq!(value as i128, i128::from(n));
                }
            }
        }
    }
}
