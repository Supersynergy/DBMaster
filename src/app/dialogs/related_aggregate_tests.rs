use super::*;
use dbmaster::data::ColumnInfo;

#[test]
fn typed_sum_evidence_distinguishes_late_null_empty_zero_and_invalid_amounts() {
    use CellValue::{Int, Null, String as Text};
    let text = |s: &str| Text(s.into());
    let columns = |names: &[&str]| {
        names
            .iter()
            .map(|name| ColumnInfo {
                name: (*name).into(),
                data_type: "Utf8".into(),
            })
            .collect()
    };
    let source = DataTable {
        columns: columns(&["key"]),
        rows: (0..15).map(|key| vec![Int(key)]).collect(),
        ..DataTable::empty()
    };
    let mut reference = DataTable {
        columns: columns(&["key", "amount"]),
        rows: (0..8).map(|key| vec![Int(key), Int(2)]).collect(),
        ..DataTable::empty()
    };
    reference.rows.extend([
        vec![Int(8), Null],
        vec![Int(9), text(" \t")],
        vec![Int(10), Int(0)],
        vec![Int(10), text("-0.0000")],
        vec![Int(11), text("unknown")],
        vec![Int(11), Int(0)],
        vec![Int(12), Null],
        vec![Int(13), text("0.001")],
    ]);
    let spec = Spec {
        source_key: 0,
        reference_key: 0,
        value: Some(1),
        criterion: None,
        program: None,
    };
    let preview = evaluate(&source, &reference, spec, false).unwrap();
    assert!(preview.rows.is_none());
    let calculated = evaluate(&source, &reference, spec, true).unwrap();
    assert_eq!(preview.digest, calculated.digest);
    let output = calculated.rows.unwrap();
    let mut late = preview.sample.iter().filter(|s| s.source_row >= 8);
    let mut next = |row, status, value| {
        let sample = late.next().expect("representative example");
        assert_eq!(sample.source_row, row);
        assert_eq!(sample.outcome, Outcome { status, value });
        assert_eq!(sample.outcome, output[row]);
        &sample.evidence
    };
    assert_eq!(next(8, Status::AllValuesMissing, Null).first_null, Some(8));
    let empty = next(9, Status::AllValuesMissing, Null);
    assert_eq!(empty.first_null, None);
    assert_eq!(empty.first_empty_text, Some(9));
    let zero = next(10, Status::Value, Int(0));
    assert_eq!(
        (zero.zeros, zero.numeric, zero.first_zero),
        (2, 2, Some(10))
    );
    assert_eq!(zero.rows, vec![10, 11]);
    let invalid = next(11, Status::InvalidAmount, Null);
    assert_eq!(
        (invalid.first_invalid, invalid.first_zero),
        (Some(12), Some(13))
    );
    assert_eq!(invalid.rows, vec![13]);
    assert!(next(14, Status::Missing, Null).rows.is_empty());
    assert!(late.next().is_none(), "late examples must be bounded");
    assert_eq!(output[13].status, Status::Value);
    assert!(
        Exact::of_cell(&output[13].value)
            .unwrap()
            .same_value(Exact::parse("0.001").unwrap())
    );
}

#[test]
fn typed_substring_and_integer_bounds_do_not_coerce_or_overflow() {
    use CellValue::{Bool, Float, Int, Null, String as Text};
    use NumberOrder::{AtLeast, AtMost, Greater, Less};
    let has = Criterion::TextContains("Mün");
    assert!(has.matches(&Text("Nord München".into())));
    for other in [
        Text("Nord Munchen".into()),
        Text("MÜN".into()),
        Int(3),
        Null,
    ] {
        assert!(!has.matches(&other));
    }
    assert!(Criterion::TextContains(".").matches(&Text("a.b".into())));
    assert!(!Criterion::TextContains("").matches(&Text("a.b".into())));
    for (order, at_boundary, outside) in [
        (Less, false, i64::MIN),
        (AtMost, true, i64::MIN),
        (Greater, false, i64::MAX),
        (AtLeast, true, i64::MAX),
    ] {
        let term = Criterion::IntegerCompare(order, 7);
        assert_eq!(term.matches(&Int(7)), at_boundary);
        assert!(term.matches(&Int(outside)));
        for other in [Text("7".into()), Float(7.0), Bool(true), Null] {
            assert!(!term.matches(&other));
        }
    }
    let digests: std::collections::BTreeSet<_> = [
        Criterion::IntegerCompare(Less, 7),
        Criterion::IntegerCompare(AtMost, 7),
        Criterion::IntegerCompare(Greater, 7),
        Criterion::IntegerCompare(AtLeast, 7),
        Criterion::Integer(7),
        Criterion::TextContains("7"),
        Criterion::Text("7"),
    ]
    .into_iter()
    .map(|term| {
        let mut digest = blake3::Hasher::new();
        term.hash(&mut digest);
        *digest.finalize().as_bytes()
    })
    .collect();
    assert_eq!(digests.len(), 7);
}

#[test]
fn nested_filters_count_a_row_once_and_keep_only_passing_branch_witnesses() {
    use CellValue::{Bool, Int, Null, String as Text};
    let text = |s: &str| Text(s.into());
    let columns = |names: &[&str]| {
        names
            .iter()
            .map(|name| ColumnInfo {
                name: (*name).into(),
                data_type: "Utf8".into(),
            })
            .collect()
    };
    let source = DataTable {
        columns: columns(&["firm"]),
        rows: vec![vec![Int(1)], vec![Int(2)], vec![Int(3)]],
        ..DataTable::empty()
    };
    let mut reference = DataTable {
        columns: columns(&[
            "firm",
            "confirmed",
            "region",
            "review",
            "priority",
            "amount",
        ]),
        rows: vec![
            vec![Int(1), Bool(true), text("A"), Null, Int(7), Int(2)],
            vec![Int(1), Bool(true), text("B"), Null, Int(0), Int(3)],
            vec![
                Int(1),
                Bool(true),
                text("B"),
                text(""),
                text("7"),
                text("bad excluded"),
            ],
            vec![
                Int(1),
                Bool(false),
                text("A"),
                Null,
                Int(7),
                text("bad excluded"),
            ],
            vec![Int(1), Bool(true), text("A"), text(""), Int(0), Int(0)],
            vec![
                Int(2),
                Bool(true),
                text("B"),
                text(""),
                Int(0),
                text("bad excluded"),
            ],
        ],
        ..DataTable::empty()
    };
    let mut rules = Program::default();
    rules.condition((1, Criterion::Boolean(true))).unwrap();
    rules.condition((2, Criterion::Text("A"))).unwrap();
    rules.condition((2, Criterion::Text("B"))).unwrap();
    rules.condition((3, Criterion::Null)).unwrap();
    rules.group(Logic::All, 2).unwrap();
    rules.condition((4, Criterion::Integer(7))).unwrap();
    rules.group(Logic::Any, 3).unwrap();
    rules.group(Logic::All, 2).unwrap();
    let mut spec = Spec {
        source_key: 0,
        reference_key: 0,
        value: None,
        criterion: None,
        program: Some(rules),
    };

    let counts = evaluate(&source, &reference, spec, true).unwrap();
    let rows = counts.rows.unwrap();
    assert_eq!(rows[0], Outcome::count(Status::Value, 3));
    assert_eq!(rows[1], Outcome::count(Status::FilteredOut, 0));
    assert_eq!(rows[2], Outcome::count(Status::Missing, 0));
    assert_eq!(counts.sample[0].evidence.rows, vec![0, 1, 4]);
    assert_eq!(
        counts.sample[0].evidence.row_masks,
        vec![0b10011, 0b01101, 0b00011]
    );

    spec.value = Some(5);
    let sum = evaluate(&source, &reference, spec, true).unwrap();
    let rows = sum.rows.unwrap();
    assert_eq!(rows[0], Outcome::count(Status::Value, 5));
    assert_eq!(rows[1], Outcome::null(Status::FilteredOut));
    assert_eq!(sum.sample[0].evidence.numeric, 3);
    assert_eq!(sum.sample[0].evidence.zeros, 1);
    assert_eq!(sum.sample[0].evidence.invalid, 0);

    // Every condition cell contributes to the preview seal, even if a
    // different condition already guarantees this row is excluded.
    reference.set(3, 4, Int(0));
    let after = evaluate(&source, &reference, spec, true).unwrap();
    assert_ne!(after.digest, sum.digest);
    assert_eq!(after.rows.unwrap(), rows);
}

#[test]
fn decimal_thresholds_compare_exactly_at_and_between_stored_values() {
    use CellValue::{Float, Int, Null, String as Text};
    use NumberOrder::{AtLeast, AtMost, Equal, Greater, Less};
    let predicate = |op, threshold: &str| {
        Criterion::DecimalCompare(
            DecimalLimit::new(op, Exact::parse(threshold).unwrap(), 38, 2).unwrap(),
        )
    };
    let t = |s: &str| Text(s.into());
    assert!(predicate(Equal, "10.000").matches(&Int(10)));
    assert!(predicate(AtLeast, "10.00").matches(&Float(10.0)));
    assert!(predicate(Greater, "10.005").matches(&t("10.01")));
    assert!(!predicate(Greater, "10.005").matches(&t("10.00")));
    assert!(predicate(Less, "-10.005").matches(&t("-10.01")));
    assert!(predicate(AtMost, "-10.005").matches(&t("-10.0100")));
    assert!(!predicate(AtMost, "-10.005").matches(&Int(-10)));
    assert!(predicate(Greater, "-0.001").matches(&Int(0)));
    assert!(!predicate(Equal, "0.001").matches(&Int(0)));
    let max = t("999999999999999999999999999999999999.99");
    assert!(predicate(Less, "1000000000000000000000000000000000000").matches(&max));
    assert!(predicate(Greater, "-1000000000000000000000000000000000000").matches(&Int(0)));
    for invalid in [
        Null,
        t("10.001"),
        t(""),
        t("failed"),
        Float(f64::NAN),
        t("1,23"),
    ] {
        assert!(!predicate(AtLeast, "0").matches(&invalid), "{invalid:?}");
    }
}
