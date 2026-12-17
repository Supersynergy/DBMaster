//! Unit tests for [`conditional_format`](conditional_format). Split out of the source file; included
//! back via `#[path]` so it stays an inner `tests` module with access to the
//! parent module's private items.

use super::*;

fn fixture_columns(names: &[&str]) -> Vec<crate::data::ColumnInfo> {
    names
        .iter()
        .map(|&name| crate::data::ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        })
        .collect()
}

fn rule(op: CondOp, value: &str) -> CondRule {
    CondRule {
        op,
        value: value.to_string(),
        ..CondRule::new()
    }
}

#[test]
fn numeric_ops_compare_numerically() {
    assert!(rule_matches(&rule(CondOp::Gt, "10"), "100"));
    assert!(!rule_matches(&rule(CondOp::Gt, "10"), "9"));
    assert!(rule_matches(&rule(CondOp::Le, "5"), "5"));
}

#[test]
fn text_ops_are_case_insensitive_by_default() {
    assert!(rule_matches(&rule(CondOp::Eq, "Done"), "done"));
    assert!(rule_matches(&rule(CondOp::Contains, "err"), "Fatal ERROR"));
}

#[test]
fn case_sensitive_when_requested() {
    let mut r = rule(CondOp::Eq, "Done");
    r.case_sensitive = true;
    assert!(!rule_matches(&r, "done"));
    assert!(rule_matches(&r, "Done"));
}

#[test]
fn empty_ops_ignore_value() {
    assert!(rule_matches(&rule(CondOp::Empty, ""), ""));
    assert!(rule_matches(&rule(CondOp::NotEmpty, ""), "x"));
}

#[test]
fn first_matching_rule_wins_and_column_scoping() {
    let rules = vec![
        CondRule {
            column: Some(1),
            op: CondOp::Eq,
            value: "x".into(),
            color: MarkColor::Red,
            case_sensitive: false,
            ..CondRule::new()
        },
        CondRule {
            column: None,
            op: CondOp::Eq,
            value: "x".into(),
            color: MarkColor::Blue,
            case_sensitive: false,
            ..CondRule::new()
        },
    ];
    // Column 0: the col-1 rule is skipped, the all-column rule matches.
    assert_eq!(match_color(&rules, 0, "x"), Some(MarkColor::Blue));
    // Column 1: the col-1 rule wins by order.
    assert_eq!(match_color(&rules, 1, "x"), Some(MarkColor::Red));
    assert_eq!(match_color(&rules, 0, "y"), None);
}

/// Clock times and durations compare as amounts of time, whatever style
/// they are written in; a value that is not one falls back to text.
#[test]
fn times_and_durations_compare_by_time() {
    assert!(rule_matches(&rule(CondOp::Gt, "08:30"), "09:00:00"));
    assert!(rule_matches(&rule(CondOp::Gt, "8:30 AM"), "09:00:00"));
    assert!(!rule_matches(&rule(CondOp::Lt, "1 day"), "30:00:00"));
    assert!(rule_matches(&rule(CondOp::Lt, "1 day"), "PT23H"));
    assert!(rule_matches(&rule(CondOp::Eq, "08:30"), "08:30:00"));
    assert!(rule_matches(&rule(CondOp::Gt, "lunch"), "09:00:00") == ("09:00:00" > "lunch"));
}

#[test]
fn whole_row_fills_others_but_an_earlier_cell_rule_can_win() {
    let table = DataTable {
        columns: fixture_columns(&["Status", "Reference", "Notes"]),
        rows: vec![
            vec![
                CellValue::String("Overdue".into()),
                CellValue::String("Pinned".into()),
                CellValue::Null,
            ],
            vec![
                CellValue::String("Paid".into()),
                CellValue::String("Fallback".into()),
                CellValue::Null,
            ],
        ],
        ..DataTable::empty()
    };
    let earlier_cell = CondRule {
        column: Some(1),
        color: MarkColor::Teal,
        ..rule(CondOp::Eq, "Pinned")
    };
    let overdue = CondRule {
        column: Some(0),
        whole_row: true,
        color: MarkColor::Red,
        ..rule(CondOp::Eq, "overdue")
    };
    let late = CondRule {
        column: Some(2),
        color: MarkColor::Blue,
        ..rule(CondOp::Empty, "")
    };
    let rules = [earlier_cell, overdue, late];

    let row = FormatRow::new(&rules, &table, 0);
    assert_eq!(row.colour(0, || table.get(0, 0)), Some(MarkColor::Red));
    assert_eq!(row.colour(1, || table.get(0, 1)), Some(MarkColor::Teal));
    assert_eq!(
        row.colour(2, || panic!("later rule must not read this cell")),
        Some(MarkColor::Red)
    );
    let row = FormatRow::new(&rules, &table, 1);
    assert_eq!(row.colour(0, || table.get(1, 0)), None);
    assert_eq!(row.colour(2, || table.get(1, 2)), Some(MarkColor::Blue));
}

#[test]
fn row_rules_use_overlay_values_and_require_a_real_source_column() {
    let mut table = DataTable {
        columns: vec![crate::data::ColumnInfo {
            name: "Status".into(),
            data_type: "Utf8".into(),
        }],
        rows: vec![vec![CellValue::String("Paid".into())]],
        ..DataTable::empty()
    };
    let mut rule = CondRule {
        column: Some(0),
        whole_row: true,
        ..rule(CondOp::Empty, "")
    };
    assert!(!matches_row(&rule, &table, 0));
    table.set(0, 0, CellValue::Null);
    assert!(matches_row(&rule, &table, 0));
    assert!(!matches_row(&rule, &table, 1));
    rule.column = None;
    assert!(!matches_row(&rule, &table, 0));
    rule.column = Some(7);
    assert!(!matches_row(&rule, &table, 0));
}

#[test]
fn first_matching_row_rule_is_the_only_fallback() {
    let table = DataTable {
        columns: fixture_columns(&["Status"]),
        rows: vec![vec![CellValue::String("Overdue".into())]],
        ..DataTable::empty()
    };
    let rule = CondRule {
        column: Some(0),
        whole_row: true,
        color: MarkColor::Purple,
        ..rule(CondOp::Eq, "Overdue")
    };
    let rules = [
        rule.clone(),
        CondRule {
            color: MarkColor::Red,
            ..rule
        },
    ];
    let row = FormatRow::new(&rules, &table, 0);
    assert_eq!(
        row.colour(0, || panic!("the winning row rule already read the column")),
        Some(MarkColor::Purple)
    );
    assert_eq!(match_color(&rules, 0, "Overdue"), None);
}

#[test]
fn open_invoices_need_every_condition_before_the_row_is_coloured() {
    let invoice = |status: &str, date: Option<&str>, balance| {
        vec![
            CellValue::String(status.into()),
            date.map_or(CellValue::Null, |date| CellValue::Date(date.into())),
            CellValue::Int(balance),
        ]
    };
    let table = DataTable {
        columns: fixture_columns(&["Status", "Due", "Open amount"]),
        rows: vec![
            invoice("Open", Some("2026-11-20"), 250),
            invoice("Paid", Some("2026-11-20"), 250),
            invoice("Open", Some("2026-11-27"), 250),
            invoice("Open", None, 250),
            invoice("Open", Some("2026-11-20"), 0),
        ],
        ..DataTable::empty()
    };
    let rule = CondRule {
        column: Some(0),
        whole_row: true,
        additional_conditions: vec![
            RowCondition {
                column: Some(1),
                op: CondOp::NotEmpty,
                ..Default::default()
            },
            RowCondition {
                column: Some(1),
                op: CondOp::Lt,
                value: "2026-11-27".into(),
                ..Default::default()
            },
            RowCondition {
                column: Some(2),
                op: CondOp::Gt,
                value: "0".into(),
                ..Default::default()
            },
        ],
        ..rule(CondOp::Eq, "open")
    };
    assert_eq!(
        (0..5)
            .filter(|&row| matches_row(&rule, &table, row))
            .collect::<Vec<_>>(),
        [0]
    );
    assert!(row_rule_ready(&rule, table.col_count()));
}

#[test]
fn an_or_group_accepts_each_branch_but_not_a_half_configured_rule() {
    let table = DataTable {
        columns: fixture_columns(&["State", "Balance", "Exception"]),
        rows: vec![
            vec![
                CellValue::String("Overdue".into()),
                CellValue::Int(0),
                CellValue::Bool(false),
            ],
            vec![
                CellValue::String("Open".into()),
                CellValue::Int(1001),
                CellValue::Bool(false),
            ],
            vec![
                CellValue::String("Open".into()),
                CellValue::Int(10),
                CellValue::Bool(true),
            ],
            vec![
                CellValue::String("Open".into()),
                CellValue::Int(10),
                CellValue::Bool(false),
            ],
        ],
        ..DataTable::empty()
    };
    let mut condition = CondRule {
        column: Some(0),
        whole_row: true,
        require_all: false,
        additional_conditions: vec![
            RowCondition {
                column: Some(1),
                op: CondOp::Gt,
                value: "1000".into(),
                ..Default::default()
            },
            RowCondition {
                column: Some(2),
                op: CondOp::Eq,
                value: "true".into(),
                ..Default::default()
            },
        ],
        ..rule(CondOp::Eq, "overdue")
    };
    assert_eq!(
        (0..4)
            .filter(|&row| matches_row(&condition, &table, row))
            .collect::<Vec<_>>(),
        [0, 1, 2]
    );
    let first_operand = std::mem::take(&mut condition.value);
    assert!(
        !matches_row(&condition, &table, 1),
        "an unfinished primary condition also pauses the OR group"
    );
    condition.value = first_operand;
    condition
        .additional_conditions
        .push(RowCondition::default());
    assert!(
        !matches_row(&condition, &table, 0),
        "OR may not ignore the unfinished condition"
    );
    condition.additional_conditions[2].column = Some(2);
    assert!(
        !matches_row(&condition, &table, 0),
        "selecting a column is not enough for equals"
    );
    condition.additional_conditions[2].op = CondOp::Empty;
    assert!(
        matches_row(&condition, &table, 0),
        "empty operator does not need an operand"
    );
    condition.additional_conditions[2].column = Some(99);
    assert!(
        !matches_row(&condition, &table, 0),
        "a stale column pauses the group too"
    );

    condition.whole_row = false;
    let rules = [condition];
    let row = FormatRow::new(&rules, &table, 0);
    assert_eq!(row.colour(0, || table.get(0, 0)), Some(MarkColor::Yellow));
    assert_eq!(row.colour(1, || table.get(0, 1)), None);
}

#[test]
fn rule_outcomes_name_the_deciding_rule_and_the_hidden_ones() {
    let s = |v: &str| CellValue::String(v.into());
    let table = DataTable {
        columns: fixture_columns(&["Status", "Amount"]),
        rows: vec![
            vec![s("Overdue"), s("500")],
            vec![s("Overdue"), s("50")],
            vec![s("Paid"), s("500")],
            vec![s("Open"), s("5")],
        ],
        ..DataTable::empty()
    };
    let overdue_row = CondRule {
        column: Some(0),
        value: "Overdue".into(),
        whole_row: true,
        color: MarkColor::Red,
        ..CondRule::new()
    };
    // Below the row rule, so it can only win on rows that are not overdue.
    let large = CondRule {
        column: Some(1),
        op: CondOp::Ge,
        value: "100".into(),
        color: MarkColor::Yellow,
        ..CondRule::new()
    };
    // Same test again: every cell it matches is already decided.
    let duplicate = CondRule {
        color: MarkColor::Blue,
        ..large.clone()
    };
    let never = CondRule {
        column: Some(0),
        value: "Cancelled".into(),
        ..CondRule::new()
    };
    let rules = [overdue_row, large, duplicate, never];
    let out = rule_outcomes(&rules, &table, &[0, 1, 2, 3]);
    let pair = |o: RuleOutcome| (o.decides, o.hidden);
    assert_eq!(
        out.iter().copied().map(pair).collect::<Vec<_>>(),
        [(2, 0), (1, 1), (0, 2), (0, 0)]
    );
    // The counts agree with what the grid paints.
    for row in 0..4 {
        let paint = FormatRow::new(&rules, &table, row);
        let colours: Vec<_> = (0..2)
            .map(|c| paint.colour(c, || table.get(row, c)))
            .collect();
        assert!(!colours.contains(&Some(MarkColor::Blue)), "row {row}");
    }
    // Only the rows asked for count, e.g. the visible ones.
    assert_eq!(pair(rule_outcomes(&rules, &table, &[2])[1]), (1, 0));
    assert!(rule_outcomes(&[], &table, &[0]).is_empty());
}
