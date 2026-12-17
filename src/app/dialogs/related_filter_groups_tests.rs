use super::*;

#[test]
fn editor_numbers_nested_conditions_in_the_same_order_as_the_preview() {
    let condition = |column: &str| {
        Rule::Condition(Filter {
            column: Some(column.into()),
            ..Default::default()
        })
    };
    let mut tree = Rule::Group {
        logic: aggregate::Logic::All,
        children: vec![
            condition("a"),
            Rule::Group {
                logic: aggregate::Logic::Any,
                children: vec![condition("b"), condition("c")],
            },
            condition("d"),
        ],
    };
    let summary = tree.summary(false);
    let table = DataTable::empty();
    let ctx = egui::Context::default();
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 1440.0),
            )),
            ..Default::default()
        },
        |ui| tree.render(&table, ui, false),
    );
    out.textures_delta.clear();
    fn count(shape: &egui::Shape, label: &str) -> usize {
        match shape {
            egui::Shape::Text(text) => usize::from(text.galley.text() == label),
            egui::Shape::Vec(group) => group.iter().map(|shape| count(shape, label)).sum(),
            _ => 0,
        }
    }
    let mut previous = None;
    for (number, name) in (1..=4).zip(["a", "b", "c", "d"]) {
        let label = format!("#{number}");
        assert_eq!(
            out.shapes
                .iter()
                .map(|s| count(&s.shape, &label))
                .sum::<usize>(),
            1,
            "only one editor condition may show {label}"
        );
        let position = summary.find(&format!("{label} {name}")).unwrap();
        assert!(previous.is_none_or(|last| position > last));
        previous = Some(position);
    }
}

#[test]
fn grouped_comparisons_validate_terms_and_remain_unavailable_in_simple_filters() {
    use dbmaster::data::{CellValue, ColumnInfo};
    let table = DataTable {
        columns: vec![ColumnInfo {
            name: "test".into(),
            data_type: "Utf8".into(),
        }],
        rows: vec![vec![CellValue::String("record".into())]],
        ..DataTable::empty()
    };
    let rule = |kind, term: &str| Filter {
        enabled: true,
        column: Some("test".into()),
        kind,
        term: term.into(),
    };
    let refs = [None; aggregate::FILTER_LEAVES];
    let contains = rule(FilterKind::TextContains, "eco");
    assert!(contains.bind(&table, None, false).is_err());
    let plan = Rule::from_simple(&contains);
    let summary = plan.summary(false);
    assert!(summary.contains(t("cond_op.contains").as_str()));
    assert!(summary.contains(r#""eco""#));
    assert!(plan.compile(&table, refs, false).is_ok());
    let empty = Rule::from_simple(&rule(FilterKind::TextContains, ""));
    assert!(empty.compile(&table, refs, false).is_err());
    for threshold in ["3.0", "7,0", "9223372036854775808", ""] {
        let invalid = Rule::from_simple(&rule(
            FilterKind::IntegerCompare(aggregate::NumberOrder::AtLeast),
            threshold,
        ));
        assert!(invalid.compile(&table, refs, false).is_err());
    }
    let max = Rule::from_simple(&rule(
        FilterKind::IntegerCompare(aggregate::NumberOrder::AtLeast),
        " 9223372036854775807 ",
    ));
    assert!(max.summary(false).contains(">= 9223372036854775807"));
    assert!(max.compile(&table, refs, false).is_ok());
    let empty_exact = Rule::from_simple(&rule(FilterKind::Text, ""));
    assert!(empty_exact.compile(&table, refs, false).is_ok());
}

#[test]
fn grouped_decimal_thresholds_require_typed_reference_and_reject_ambiguous_input() {
    use dbmaster::data::{CellValue, ColumnInfo};
    let mut table = DataTable {
        columns: vec![ColumnInfo {
            name: "amount".into(),
            data_type: "Utf8".into(),
        }],
        rows: vec![vec![CellValue::String("10.01".into())]],
        ..DataTable::empty()
    };
    let condition = |term: &str| Filter {
        enabled: true,
        column: Some("amount".into()),
        kind: FilterKind::DecimalCompare(aggregate::NumberOrder::Greater),
        term: term.into(),
    };
    let filter = condition("10,005");
    assert!(filter.bind_condition(&table, None, false).is_err());
    table.columns[0].data_type = "Float64".into();
    assert!(filter.bind_condition(&table, None, false).is_err());
    table.columns[0].data_type = "Decimal128(38, 2)".into();
    assert!(filter.bind(&table, None, false).is_err(), "groups only");
    let (col, criterion) = filter.bind_condition(&table, None, false).unwrap();
    assert!(criterion.matches(&table.rows[0][col]));
    let rule = Rule::from_simple(&filter);
    assert!(rule.summary(false).contains("amount > 10,005"));
    assert!(
        rule.compile(&table, [None; aggregate::FILTER_LEAVES], false)
            .is_ok()
    );
    for invalid in ["", "1.000,00", "1,000.00", "1 000,00", "10,,05", "10e2"] {
        assert!(
            condition(invalid)
                .bind_condition(&table, None, false)
                .is_err()
        );
    }
}

#[test]
fn grouped_date_thresholds_keep_calendar_boundaries_and_row_evidence() {
    use aggregate::{Logic, NumberOrder, Outcome, Spec, Status};
    use dbmaster::data::{CellValue as C, ColumnInfo};
    let text = |value: &str| C::String(value.into());
    let date = |value: &str| C::Date(value.into());
    let col = |name: &str, data_type: &str| ColumnInfo {
        name: name.into(),
        data_type: data_type.into(),
    };
    let source = DataTable {
        columns: vec![col("customer", "Utf8")],
        rows: vec![vec![text("A")]],
        ..DataTable::empty()
    };
    let mut reference = DataTable {
        columns: vec![
            col("customer", "Utf8"),
            col("due", "Date32"),
            col("state", "Utf8"),
            col("total", "Int64"),
        ],
        rows: vec![
            vec![text("A"), date("2024-02-28"), text("open"), C::Int(2)],
            vec![text("A"), date("2024-02-29"), text("open"), C::Int(3)],
            vec![text("A"), date("2024-03-01"), text("pending"), C::Int(7)],
            vec![text("A"), date("2024-03-02"), text("closed"), C::Int(99)],
            vec![text("A"), text("2024-02-29"), text("open"), C::Int(111)],
            vec![
                text("A"),
                C::DateTime("2024-02-29T10:00:00Z".into()),
                text("open"),
                C::Int(222),
            ],
            vec![text("A"), C::Null, text("open"), C::Int(333)],
        ],
        ..DataTable::empty()
    };
    let threshold = |op, term: &str| Filter {
        enabled: true,
        column: Some("due".into()),
        kind: FilterKind::DateCompare(op),
        term: term.into(),
    };
    let state = |term: &str| {
        Rule::Condition(Filter {
            enabled: true,
            column: Some("state".into()),
            kind: FilterKind::Text,
            term: term.into(),
        })
    };
    let leap = threshold(NumberOrder::AtLeast, "2024-02-29");
    let group = Rule::Group {
        logic: Logic::All,
        children: vec![
            Rule::Condition(leap.clone()),
            Rule::Group {
                logic: Logic::Any,
                children: vec![state("open"), state("pending")],
            },
        ],
    };
    let plan = group
        .compile(&reference, [None; aggregate::FILTER_LEAVES], false)
        .unwrap();
    assert!(group.summary(false).contains("#1 due >= 2024-02-29"));
    assert!(leap.bind(&reference, None, false).is_err());
    let mut spec = Spec {
        source_key: 0,
        reference_key: 0,
        value: None,
        criterion: None,
        program: Some(plan),
    };
    let count = aggregate::evaluate(&source, &reference, spec, true).unwrap();
    spec.value = Some(3);
    let sum = aggregate::evaluate(&source, &reference, spec, true).unwrap();

    let sql = duckdb::Connection::open_in_memory().unwrap();
    let (n, total): (i64, i64) = sql
        .query_row(
            "SELECT count(*),sum(total)::BIGINT FROM (VALUES
         (DATE '2024-02-28','open',2),(DATE '2024-02-29','open',3),
         (DATE '2024-03-01','pending',7),(DATE '2024-03-02','closed',99),
         (NULL,'open',333)) t(due,state,total)
         WHERE due >= DATE '2024-02-29' AND (state='open' OR state='pending')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((n, total), (2, 10));
    let exact = |value| Outcome {
        status: Status::Value,
        value: C::Int(value),
    };
    assert_eq!(count.rows.unwrap(), [exact(n)]);
    assert_eq!(sum.rows.unwrap(), [exact(total)]);
    assert_eq!(sum.sample[0].evidence.rows, [1, 2]);
    assert_eq!(sum.sample[0].evidence.row_masks, [0b011, 0b101]);

    for malformed in [
        "2023-02-29",
        "2024-2-29",
        "02/29/2024",
        "2024-02-29T00:00:00",
        "",
    ] {
        assert!(
            threshold(NumberOrder::AtLeast, malformed)
                .bind_condition(&reference, None, false)
                .is_err()
        );
    }
    for (op, expected) in [
        (NumberOrder::Equal, true),
        (NumberOrder::Less, false),
        (NumberOrder::AtMost, true),
        (NumberOrder::Greater, false),
        (NumberOrder::AtLeast, true),
    ] {
        let condition = threshold(op, "2024-02-29");
        assert_eq!(
            condition
                .bind_condition(&reference, None, false)
                .unwrap()
                .1
                .matches(&date("2024-02-29")),
            expected
        );
    }
    for data_type in ["Utf8", "Timestamp(Millisecond, None)"] {
        reference.columns[1].data_type = data_type.into();
        assert!(leap.bind_condition(&reference, None, false).is_err());
    }
}

#[test]
fn grouped_clock_thresholds_compare_night_shift_rows_and_keep_typed_evidence() {
    use aggregate::{Logic, NumberOrder, Outcome, Spec, Status};
    use dbmaster::data::{
        CellValue as C, ColumnInfo,
        times::{NANOS_PER_DAY, parse_time},
    };
    let text = |value: &str| C::String(value.into());
    let clock = |value: &str| C::Time(parse_time(value).unwrap());
    let col = |name: &str, data_type: &str| ColumnInfo {
        name: name.into(),
        data_type: data_type.into(),
    };
    let source = DataTable {
        columns: vec![col("customer", "Utf8")],
        rows: vec![vec![text("A")]],
        ..DataTable::empty()
    };
    let mut reference = DataTable {
        columns: vec![
            col("customer", "Utf8"),
            col("arrived", "Time64(Nanosecond)"),
            col("state", "Utf8"),
            col("total", "Int64"),
        ],
        rows: vec![
            vec![text("A"), clock("22:00"), text("open"), C::Int(3)],
            vec![text("A"), clock("05:59:59.999999"), text("open"), C::Int(7)],
            vec![text("A"), clock("06:00"), text("open"), C::Int(99)],
            vec![text("A"), clock("23:00"), text("closed"), C::Int(199)],
            vec![text("A"), text("22:00"), text("open"), C::Int(299)],
            vec![
                text("A"),
                C::Duration(parse_time("22:00").unwrap()),
                text("open"),
                C::Int(399),
            ],
            vec![text("A"), C::Time(NANOS_PER_DAY), text("open"), C::Int(499)],
            vec![text("A"), C::Null, text("open"), C::Int(599)],
        ],
        ..DataTable::empty()
    };
    let threshold = |op, term: &str| Filter {
        enabled: true,
        column: Some("arrived".into()),
        kind: FilterKind::ClockCompare(op),
        term: term.into(),
    };
    let late = threshold(NumberOrder::AtLeast, "22:00");
    let group = Rule::Group {
        logic: Logic::All,
        children: vec![
            Rule::Group {
                logic: Logic::Any,
                children: vec![
                    Rule::Condition(late.clone()),
                    Rule::Condition(threshold(NumberOrder::Less, "06:00")),
                ],
            },
            Rule::Condition(Filter {
                enabled: true,
                column: Some("state".into()),
                kind: FilterKind::Text,
                term: "open".into(),
            }),
        ],
    };
    assert!(late.bind(&reference, None, false).is_err());
    assert!(group.summary(false).contains("#1 arrived >= 22:00"));
    let plan = group
        .compile(&reference, [None; aggregate::FILTER_LEAVES], false)
        .unwrap();
    let mut spec = Spec {
        source_key: 0,
        reference_key: 0,
        value: None,
        criterion: None,
        program: Some(plan),
    };
    let count = aggregate::evaluate(&source, &reference, spec, true).unwrap();
    spec.value = Some(3);
    let sum = aggregate::evaluate(&source, &reference, spec, true).unwrap();
    let sql = duckdb::Connection::open_in_memory().unwrap();
    let (n, total): (i64, i64) = sql.query_row(
        "SELECT count(*),sum(total)::BIGINT FROM (VALUES
         (TIME '22:00:00','open',3),(TIME '05:59:59.999999','open',7),
         (TIME '06:00:00','open',99),(TIME '23:00:00','closed',199),(NULL,'open',599))
         t(arrived,state,total) WHERE (arrived >= TIME '22:00:00' OR arrived < TIME '06:00:00') AND state='open'",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    assert_eq!((n, total), (2, 10));
    let exact = |value| Outcome {
        status: Status::Value,
        value: C::Int(value),
    };
    assert_eq!(count.rows.unwrap(), [exact(n)]);
    assert_eq!(sum.rows.unwrap(), [exact(total)]);
    assert_eq!(sum.sample[0].evidence.rows, [0, 1]);
    assert_eq!(sum.sample[0].evidence.row_masks, [0b101, 0b110]);

    let term = "09:30:00.000000001";
    for (op, same) in [
        (NumberOrder::Equal, true),
        (NumberOrder::Less, false),
        (NumberOrder::AtMost, true),
        (NumberOrder::Greater, false),
        (NumberOrder::AtLeast, true),
    ] {
        let condition = threshold(op, term);
        let cmp = condition
            .bind_condition(&reference, None, false)
            .unwrap()
            .1;
        assert_eq!(cmp.matches(&clock(term)), same);
    }
    let condition = threshold(NumberOrder::Less, term);
    let bound = condition
        .bind_condition(&reference, None, false)
        .unwrap()
        .1;
    assert!(bound.matches(&clock("09:30:00")));
    assert!(!bound.matches(&clock("09:30:00.000000002")));
    assert!(!bound.matches(&C::Time(-1)));
    assert!(!bound.matches(&C::DateTime("2024-01-01 09:00:00".into())));
    for term in [
        "",
        "24:00",
        "09:60",
        "09:30:60",
        "09:30Z",
        "09:30:00.0000000001",
        "-09:30",
    ] {
        assert!(
            threshold(NumberOrder::Equal, term)
                .bind_condition(&reference, None, false)
                .is_err(),
            "{term}"
        );
    }
    for data_type in [
        "Utf8",
        "Duration(Nanosecond)",
        "Timestamp(Nanosecond, None)",
        "Date32",
    ] {
        reference.columns[1].data_type = data_type.into();
        assert!(late.bind_condition(&reference, None, false).is_err());
    }
}

#[test]
fn grouped_timestamp_thresholds_match_calendar_and_clock_without_coercions() {
    use aggregate::{Logic, NumberOrder, Outcome, Spec, Status};
    use dbmaster::data::{CellValue as C, ColumnInfo};
    let text = |value: &str| C::String(value.into());
    let stamp = |value: &str| C::DateTime(value.into());
    let col = |name: &str, data_type: &str| ColumnInfo {
        name: name.into(),
        data_type: data_type.into(),
    };
    let source = DataTable {
        columns: vec![col("customer", "Utf8")],
        rows: vec![vec![text("A")]],
        ..DataTable::empty()
    };
    let mut reference = DataTable {
        columns: vec![
            col("customer", "Utf8"),
            col("arrived", "Timestamp(Microsecond, None)"),
            col("state", "Utf8"),
            col("total", "Int64"),
        ],
        rows: vec![
            vec![
                text("A"),
                stamp("2026-02-28 23:59:59.999999"),
                text("open"),
                C::Int(100),
            ],
            vec![
                text("A"),
                stamp("2026-03-01 09:29:59.999999"),
                text("open"),
                C::Int(200),
            ],
            vec![
                text("A"),
                stamp("2026-03-01T09:30:00"),
                text("open"),
                C::Int(3),
            ],
            vec![
                text("A"),
                stamp("2026-03-01 09:30:00.000001"),
                text("pending"),
                C::Int(7),
            ],
            vec![
                text("A"),
                stamp("2026-03-02 00:00:00"),
                text("closed"),
                C::Int(300),
            ],
            vec![
                text("A"),
                text("2026-03-01 09:30:00"),
                text("open"),
                C::Int(400),
            ],
            vec![
                text("A"),
                C::Date("2026-03-01".into()),
                text("open"),
                C::Int(500),
            ],
            vec![
                text("A"),
                stamp("2026-03-01 09:30:00+01:00"),
                text("open"),
                C::Int(600),
            ],
            vec![text("A"), C::Null, text("open"), C::Int(700)],
        ],
        ..DataTable::empty()
    };
    let threshold = |op, term: &str| Filter {
        enabled: true,
        column: Some("arrived".into()),
        kind: FilterKind::TimestampCompare(op),
        term: term.into(),
    };
    let state = |term: &str| {
        Rule::Condition(Filter {
            enabled: true,
            column: Some("state".into()),
            kind: FilterKind::Text,
            term: term.into(),
        })
    };
    let group = Rule::Group {
        logic: Logic::All,
        children: vec![
            Rule::Condition(threshold(NumberOrder::AtLeast, "2026-03-01 09:30")),
            Rule::Group {
                logic: Logic::Any,
                children: vec![state("open"), state("pending")],
            },
        ],
    };
    assert!(
        group
            .summary(false)
            .contains("#1 arrived >= 2026-03-01 09:30")
    );
    let plan = group
        .compile(&reference, [None; aggregate::FILTER_LEAVES], false)
        .unwrap();
    let mut spec = Spec {
        source_key: 0,
        reference_key: 0,
        value: None,
        criterion: None,
        program: Some(plan),
    };
    let count = aggregate::evaluate(&source, &reference, spec, true).unwrap();
    spec.value = Some(3);
    let sum = aggregate::evaluate(&source, &reference, spec, true).unwrap();
    let sql = duckdb::Connection::open_in_memory().unwrap();
    let (n, total): (i64, i64) = sql
        .query_row(
            "SELECT count(*),sum(total)::BIGINT FROM (VALUES
         (TIMESTAMP '2026-02-28 23:59:59.999999','open',100),
         (TIMESTAMP '2026-03-01 09:29:59.999999','open',200),
         (TIMESTAMP '2026-03-01 09:30:00','open',3),
         (TIMESTAMP '2026-03-01 09:30:00.000001','pending',7),
         (TIMESTAMP '2026-03-02 00:00:00','closed',300),
         (NULL,'open',700)) t(arrived,state,total)
         WHERE arrived >= TIMESTAMP '2026-03-01 09:30:00' AND (state='open' OR state='pending')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((n, total), (2, 10));
    let exact = |value| Outcome {
        status: Status::Value,
        value: C::Int(value),
    };
    assert_eq!(count.rows.unwrap(), [exact(n)]);
    assert_eq!(sum.rows.unwrap(), [exact(total)]);
    assert_eq!(sum.sample[0].evidence.rows, [2, 3]);
    assert_eq!(sum.sample[0].evidence.row_masks, [0b011, 0b101]);

    let term = "2026-03-01 09:30:00.000000001";
    for (op, same) in [
        (NumberOrder::Equal, true),
        (NumberOrder::Less, false),
        (NumberOrder::AtMost, true),
        (NumberOrder::Greater, false),
        (NumberOrder::AtLeast, true),
    ] {
        let condition = threshold(op, term);
        let cmp = condition.bind_condition(&reference, None, false).unwrap().1;
        assert_eq!(cmp.matches(&stamp(term)), same);
    }
    let condition = threshold(NumberOrder::Less, term);
    let cmp = condition.bind_condition(&reference, None, false).unwrap().1;
    assert!(cmp.matches(&stamp("2026-03-01T09:30:00")));
    assert!(!cmp.matches(&stamp("2026-03-01T09:30:00.000000002")));
    assert!(!cmp.matches(&stamp("2026-02-28 23:59:60")));
    assert!(cmp.matches(&stamp("-0001-01-01 00:00:00")));
    let later = threshold(NumberOrder::AtLeast, "2026-03-01 09:30");
    let later = later.bind_condition(&reference, None, false).unwrap().1;
    assert!(later.matches(&stamp("+10000-01-01 00:00:00")));
    assert!(later.matches(&stamp("10000-01-01 00:00:00")));
    assert!(!later.matches(&stamp("999999-01-01 00:00:00")));
    for term in [
        "",
        "2026-03-01",
        "2026-2-29 09:30",
        "2026-02-29 09:30",
        "2026-03-01 9:30:00.12",
        "2026-03-01 24:00",
        "2026-03-01 09:30Z",
        "2026-03-01 09:30:00.0000000001",
        "2026-03-01 09:30:00+01:00",
    ] {
        assert!(
            threshold(NumberOrder::Equal, term)
                .bind_condition(&reference, None, false)
                .is_err(),
            "{term}"
        );
    }
    for data_type in [
        "Utf8",
        "Date32",
        "Time64(Nanosecond)",
        "Timestamp(Microsecond, Some(\"UTC\"))",
        "Timestamp(µs, \"Europe/Berlin\")",
        "Timestamp",
    ] {
        reference.columns[1].data_type = data_type.into();
        assert!(condition.bind_condition(&reference, None, false).is_err());
    }
}

#[test]
fn filter_menu_offers_only_applicable_metadata_comparisons_and_keeps_old_draft() {
    use aggregate::NumberOrder;
    use dbmaster::data::ColumnInfo;
    let op = NumberOrder::AtLeast;
    let declared = [
        (FilterKind::DateCompare(op), "Date32"),
        (FilterKind::ClockCompare(op), "Time64(Nanosecond)"),
        (FilterKind::TimestampCompare(op), "Timestamp(µs)"),
        (FilterKind::DecimalCompare(op), "Decimal128(38, 2)"),
    ];
    for (choice, matching_type) in declared {
        assert!(!choice.available_for(None));
        assert!(!choice.available_for(Some("Utf8")));
        for (_, data_type) in declared {
            assert_eq!(
                choice.available_for(Some(data_type)),
                data_type == matching_type
            );
        }
    }
    assert!(
        FilterKind::IntegerCompare(op).available_for(Some("Utf8")),
        "mixed columns still admit exact numeric cell predicates"
    );
    let table = DataTable {
        columns: vec![ColumnInfo {
            name: "notes".into(),
            data_type: "Utf8".into(),
        }],
        ..DataTable::empty()
    };
    let mut draft = Filter {
        enabled: true,
        column: Some("notes".into()),
        kind: FilterKind::TimestampCompare(op),
        term: "2026-03-01 09:30".into(),
    };
    let before = draft.clone();
    let ctx = egui::Context::default();
    let mut out = ctx.run_ui(Default::default(), |ui| {
        draft.render_condition(&table, ui, false, true)
    });
    out.textures_delta.clear();
    assert_eq!(
        draft, before,
        "the menu must not replace an incompatible draft"
    );
    assert!(draft.bind_condition(&table, None, false).is_err());
}
