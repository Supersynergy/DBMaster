use super::*;
use crate::data::{CellValue, ColumnInfo};

fn tbl(cols: &[(&str, &str)], rows: Vec<Vec<CellValue>>) -> DataTable {
    let mut t = DataTable::empty();
    t.columns = cols
        .iter()
        .map(|(n, ty)| ColumnInfo {
            name: n.to_string(),
            data_type: ty.to_string(),
        })
        .collect();
    t.rows = rows;
    t
}

#[test]
fn left_join_keeps_unmatched_left_rows() {
    let a = tbl(
        &[("id", "Int64"), ("name", "Utf8")],
        vec![
            vec![CellValue::Int(1), CellValue::String("a".into())],
            vec![CellValue::Int(2), CellValue::String("b".into())],
        ],
    );
    let b = tbl(
        &[("id", "Int64"), ("amt", "Int64")],
        vec![vec![CellValue::Int(1), CellValue::Int(100)]],
    );
    let out = join_tables(&[("t0", &a), ("t1", &b)], &["id".into()], JoinType::Left).unwrap();
    assert_eq!(out.row_count(), 2);
}

#[test]
fn inner_join_drops_unmatched() {
    let a = tbl(
        &[("id", "Int64")],
        vec![vec![CellValue::Int(1)], vec![CellValue::Int(2)]],
    );
    let b = tbl(&[("id", "Int64")], vec![vec![CellValue::Int(1)]]);
    let out = join_tables(&[("t0", &a), ("t1", &b)], &["id".into()], JoinType::Inner).unwrap();
    assert_eq!(out.row_count(), 1);
}

#[test]
fn join_two_matches_different_names_and_types() {
    // Left key is Int64 "id"; right key is Utf8 "ref" holding "1"/"3".
    let a = tbl(
        &[("id", "Int64"), ("name", "Utf8")],
        vec![
            vec![CellValue::Int(1), CellValue::String("a".into())],
            vec![CellValue::Int(2), CellValue::String("b".into())],
        ],
    );
    let b = tbl(
        &[("ref", "Utf8"), ("amt", "Int64")],
        vec![vec![CellValue::String("1".into()), CellValue::Int(100)]],
    );
    let conds = vec![JoinCond {
        left_col: "id".into(),
        op: JoinOp::Eq,
        right_col: "ref".into(),
    }];
    let out = join_two(("l", &a), ("r", &b), &conds, JoinType::Inner).unwrap();
    // Only id=1 matches "1".
    assert_eq!(out.row_count(), 1);
}

#[test]
fn join_two_supports_inequality() {
    let a = tbl(
        &[("v", "Int64")],
        vec![vec![CellValue::Int(1)], vec![CellValue::Int(5)]],
    );
    let b = tbl(&[("threshold", "Int64")], vec![vec![CellValue::Int(3)]]);
    // v > threshold -> only the row with v=5 matches.
    let conds = vec![JoinCond {
        left_col: "v".into(),
        op: JoinOp::Gt,
        right_col: "threshold".into(),
    }];
    let out = join_two(("l", &a), ("r", &b), &conds, JoinType::Inner).unwrap();
    assert_eq!(out.row_count(), 1);
}

fn ints(name: &str, v: &[i64]) -> DataTable {
    tbl(
        &[(name, "Int64")],
        v.iter().map(|&n| vec![CellValue::Int(n)]).collect(),
    )
}

fn eq(l: &str, r: &str) -> JoinCond {
    JoinCond {
        left_col: l.into(),
        op: JoinOp::Eq,
        right_col: r.into(),
    }
}

#[test]
fn semi_keeps_matched_left_rows_once_and_left_columns_only() {
    let a = ints("id", &[1, 2, 3]);
    // id 1 twice on the right: a semi join still yields it once.
    let b = tbl(
        &[("id", "Int64"), ("x", "Int64")],
        vec![
            vec![CellValue::Int(1), CellValue::Int(9)],
            vec![CellValue::Int(1), CellValue::Int(8)],
            vec![CellValue::Int(3), CellValue::Int(7)],
        ],
    );
    let out = join_two(("l", &a), ("r", &b), &[eq("id", "id")], JoinType::Semi).unwrap();
    assert_eq!(out.row_count(), 2);
    assert_eq!(out.col_count(), 1);
}

#[test]
fn anti_keeps_unmatched_left_rows() {
    let a = ints("id", &[1, 2, 3]);
    let b = ints("id", &[1, 3]);
    let out = join_two(("l", &a), ("r", &b), &[eq("id", "id")], JoinType::Anti).unwrap();
    assert_eq!(out.row_count(), 1);
    assert_eq!(out.rows[0][0].to_string(), "2");
    let many = join_tables(&[("t0", &a), ("t1", &b)], &["id".into()], JoinType::Anti).unwrap();
    assert_eq!(many.row_count(), 1);
}

#[test]
fn asof_takes_the_nearest_earlier_row_per_key_and_keeps_the_unmatched() {
    let dt = |s: &str| CellValue::DateTime(s.into());
    let text = |s: &str| CellValue::String(s.into());
    let trades = tbl(
        &[("t", "Timestamp(Microsecond, None)"), ("sym", "Utf8")],
        vec![
            vec![dt("2026-09-24 08:59:00"), text("A")],
            vec![dt("2026-09-24 09:03:00"), text("A")],
            vec![dt("2026-09-24 09:03:00"), text("B")],
        ],
    );
    let quotes = tbl(
        &[
            ("qt", "Timestamp(Microsecond, None)"),
            ("sym", "Utf8"),
            ("bid", "Int64"),
        ],
        vec![
            vec![dt("2026-09-24 09:00:00"), text("A"), CellValue::Int(10)],
            vec![dt("2026-09-24 09:02:00"), text("A"), CellValue::Int(11)],
            vec![dt("2026-09-24 09:05:00"), text("A"), CellValue::Int(12)],
            vec![dt("2026-09-24 09:01:00"), text("B"), CellValue::Int(50)],
        ],
    );
    let conds = vec![
        eq("sym", "sym"),
        JoinCond {
            left_col: "t".into(),
            op: JoinOp::Ge,
            right_col: "qt".into(),
        },
    ];
    let out = join_two(("l", &trades), ("r", &quotes), &conds, JoinType::AsOf).unwrap();
    assert_eq!(out.row_count(), 3);
    let bid = out.columns.iter().position(|c| c.name == "bid").unwrap();
    let mut bids: Vec<String> = out.rows.iter().map(|r| r[bid].to_string()).collect();
    bids.sort();
    // 08:59 has no earlier quote (kept, empty); 09:03 A -> 09:02; B -> 09:01.
    assert_eq!(bids, ["", "11", "50"]);
}

#[test]
fn asof_without_exactly_one_inequality_is_refused_plainly() {
    let a = ints("id", &[1]);
    let err = join_two(("l", &a), ("r", &a), &[eq("id", "id")], JoinType::AsOf).unwrap_err();
    assert!(format!("{err:#}").contains("exactly one condition"));
}

#[test]
fn join_type_parses_every_spelling_it_prints() {
    for t in JoinType::ALL {
        assert_eq!(JoinType::parse(t.id()).unwrap(), t);
    }
    assert_eq!(JoinType::parse("As-Of").unwrap(), JoinType::AsOf);
    assert!(JoinType::parse("cross").is_err());
}

/// A column name comes from the file, so a planted one has to stay a name. Each
/// payload closes the identifier and needs the plain column `a` for the statement
/// before its COPY to run.
#[test]
fn a_column_name_cannot_run_sql() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("out.csv");
    let copy = format!("COPY (SELECT 1 AS x) TO '{}'; --", target.display());
    let table = |evil: &str| {
        tbl(
            &[("a", "Int64"), (evil, "Int64")],
            vec![vec![CellValue::Int(1), CellValue::Int(2)]],
        )
    };

    let key = format!("a\"); {copy}");
    let t = table(&key);
    let joined = join_tables(
        &[("l", &t), ("r", &t)],
        std::slice::from_ref(&key),
        JoinType::Inner,
    )
    .unwrap();
    assert!(!target.exists(), "a key of join_tables ran SQL");
    assert_eq!(joined.row_count(), 1);

    let col = format!("a\" AS VARCHAR) = '1'; {copy}");
    let t = table(&col);
    let cond = JoinCond {
        left_col: col.clone(),
        op: JoinOp::Eq,
        right_col: col.clone(),
    };
    let joined = join_two(("l", &t), ("r", &t), &[cond], JoinType::Inner).unwrap();
    assert!(!target.exists(), "a condition of join_two ran SQL");
    assert_eq!(joined.row_count(), 1);
}

#[test]
fn a_table_name_with_a_quote_still_joins() {
    let t = tbl(&[("id", "Int64")], vec![vec![CellValue::Int(1)]]);
    let keys = ["id".to_string()];
    let joined = join_tables(&[("o\"ne", &t), ("two", &t)], &keys, JoinType::Inner).unwrap();
    assert_eq!(joined.row_count(), 1);
}

#[test]
fn join_tables_matches_a_number_key_against_text_that_is_not_all_numbers() {
    // DuckDB's own cast turned the text into a number and `abc` failed the join.
    let a = tbl(
        &[("id", "Int64")],
        vec![vec![CellValue::Int(1)], vec![CellValue::Int(2)]],
    );
    let b = tbl(
        &[("id", "Utf8"), ("v", "Utf8")],
        vec![
            vec![
                CellValue::String("abc".into()),
                CellValue::String("p".into()),
            ],
            vec![CellValue::String("2".into()), CellValue::String("q".into())],
        ],
    );
    let c = tbl(&[("id", "Int64")], vec![vec![CellValue::Int(2)]]);
    let out = join_tables(
        &[("a", &a), ("b", &b), ("c", &c)],
        &["id".into()],
        JoinType::Inner,
    )
    .unwrap();
    assert_eq!(out.row_count(), 1);
    assert_eq!(out.columns.len(), 2, "the key stays one column");
    assert_eq!(out.rows[0][1], CellValue::String("q".into()));
}

#[test]
fn join_tables_leaves_number_keys_of_different_widths_as_numbers() {
    let a = tbl(&[("id", "Int64")], vec![vec![CellValue::Int(1)]]);
    let b = tbl(&[("id", "Float64")], vec![vec![CellValue::Float(1.0)]]);
    assert!(!key_needs_text(&[("a", &a), ("b", &b)], "id"));
    let out = join_tables(&[("a", &a), ("b", &b)], &["id".into()], JoinType::Inner).unwrap();
    assert_eq!(out.row_count(), 1);
}

fn count(left: &DataTable, right: &DataTable, conds: &[JoinCond], how: JoinType) -> JoinCounts {
    preview_two(left, right, conds, how, |_| Ok(())).unwrap()
}

#[test]
fn preview_matches_all_six_equality_joins_with_composite_duplicates_and_nulls() {
    let t = |values: &[(Option<i64>, &str)], text: bool| {
        tbl(
            &[
                ("id", if text { "Utf8" } else { "Int64" }),
                ("site", "Utf8"),
            ],
            values
                .iter()
                .map(|&(n, site)| {
                    let key = match n {
                        Some(n) if text => CellValue::String(n.to_string()),
                        Some(n) => CellValue::Int(n),
                        None => CellValue::Null,
                    };
                    vec![key, CellValue::String(site.into())]
                })
                .collect(),
        )
    };
    let left = t(
        &[
            (Some(1), "EU"),
            (Some(1), "EU"),
            (Some(1), "US"),
            (None, "EU"),
            (Some(2), "EU"),
            (Some(2), "EU"),
        ],
        false,
    );
    let right = t(
        &[
            (Some(1), "EU"),
            (Some(1), "EU"),
            (Some(1), "EU"),
            (Some(1), "APAC"),
            (None, "EU"),
            (None, "EU"),
            (Some(8), "EU"),
        ],
        true,
    );
    let conds = [eq("id", "id"), eq("site", "site")];
    for (how, expected) in [
        (JoinType::Inner, 6),
        (JoinType::Left, 10),
        (JoinType::Right, 10),
        (JoinType::Full, 14),
        (JoinType::Semi, 2),
        (JoinType::Anti, 4),
    ] {
        let counts = count(&left, &right, &conds, how);
        assert_eq!(
            counts,
            JoinCounts {
                left_unmatched: 4,
                right_unmatched: 4,
                left_duplicate_keys: 2,
                right_duplicate_keys: 1,
                many_to_many_keys: 1,
                result_rows: expected,
            },
            "{how:?}"
        );
        let actual = join_two(("l", &left), ("r", &right), &conds, how).unwrap();
        assert_eq!(actual.row_count() as u128, expected, "{how:?}");
    }
}

#[test]
fn integral_join_keys_do_not_round_adjacent_large_ids() {
    let a = 9_007_199_254_740_992;
    let left = ints("id", &[a, a + 1, i64::MAX]);
    let right = ints("ref", &[a + 1, i64::MAX - 1, i64::MAX]);
    let conds = [eq("id", "ref")];
    let counts = count(&left, &right, &conds, JoinType::Inner);
    assert_eq!(counts.result_rows, 2);
    assert_eq!((counts.left_unmatched, counts.right_unmatched), (1, 1));
    let out = join_two(("l", &left), ("r", &right), &conds, JoinType::Inner).unwrap();
    assert_eq!(out.row_count(), 2);
    for row in 0..out.row_count() {
        let id = out.get(row, 0).unwrap().to_string();
        assert!(id == (a + 1).to_string() || id == i64::MAX.to_string());
        assert_eq!(id, out.get(row, 1).unwrap().to_string());
    }
}

#[test]
fn grouped_join_preview_counts_billions_without_building_result_rows() {
    let left = ints("id", &vec![7; 70_000]);
    let right = ints("prod", &vec![7; 70_000]);
    let counts = count(&left, &right, &[eq("id", "prod")], JoinType::Left);
    assert_eq!(counts.result_rows, 4_900_000_000);
    assert_eq!(counts.many_to_many_keys, 1);
    assert_eq!(
        (counts.left_duplicate_keys, counts.right_duplicate_keys),
        (1, 1)
    );
    assert_eq!((counts.left_unmatched, counts.right_unmatched), (0, 0));
}

#[test]
fn join_preview_handles_empty_keys_and_refuses_partial_inputs_or_range_joins() {
    let mut left = ints("id", &[1, 2]);
    let right = ints("id", &[]);
    let conds = [eq("id", "id")];
    let counts = count(&left, &right, &conds, JoinType::Full);
    assert_eq!(
        (
            counts.result_rows,
            counts.left_unmatched,
            counts.right_unmatched
        ),
        (2, 2, 0)
    );
    assert_eq!(count(&right, &right, &conds, JoinType::Full).result_rows, 0);
    let range = [JoinCond {
        op: JoinOp::Gt,
        ..eq("id", "id")
    }];
    assert!(preview_two(&left, &right, &range, JoinType::Inner, |_| Ok(())).is_err());
    left.total_rows = Some(200);
    assert!(preview_two(&left, &right, &conds, JoinType::Inner, |_| Ok(())).is_err());
}

#[test]
fn weighted_preflight_matches_each_prefix_for_all_equality_join_types() {
    // The pairwise SQL USING casts between BIGINT and DOUBLE can merge
    // otherwise distinct BIGINT keys. Outer joins also choose their
    // own USING output key. Compare every prefix, not only the final total.
    let a = 9_007_199_254_740_992_i64;
    let l = ints("id", &[a, a + 1, 3, 3, 5]);
    let m = tbl(
        &[("id", "Float64")],
        vec![
            vec![CellValue::Float(a as f64)],
            vec![CellValue::Float(3.0)],
            vec![CellValue::Float(4.0)],
            vec![CellValue::Null],
        ],
    );
    let mut r = ints("id", &[a + 1, 3, 4, 9, 9]);
    r.rows.push(vec![CellValue::Null]);
    let z = ints("id", &[a, a + 1, 4, 11]);
    let named = [("l", &l), ("m", &m), ("r", &r), ("z", &z)];
    let keys = ["id".to_owned()];
    for how in [
        JoinType::Inner,
        JoinType::Left,
        JoinType::Right,
        JoinType::Full,
        JoinType::Semi,
        JoinType::Anti,
    ] {
        let report = preflight_join_tables(&named, &keys, how).unwrap();
        assert_eq!(report.steps.len(), 3);
        for (i, step) in report.steps.iter().enumerate() {
            let actual = join_tables(&named[..i + 2], &keys, how).unwrap();
            assert_eq!(step.right_input, i + 2);
            assert_eq!(
                step.result_rows,
                actual.row_count().to_string(),
                "{how:?} step {i}"
            );
        }
        assert_eq!(report.inputs[1].null_key_rows, "1");
        assert_eq!(report.inputs[0].repeated_keys, "1");
    }
}

#[test]
fn weighted_preflight_keeps_exact_counts_beyond_u64_without_expansion() {
    let repeats = ints("__octa_weight_0", &vec![7; 10_000]);
    let named = [
        ("a", &repeats),
        ("b", &repeats),
        ("c", &repeats),
        ("d", &repeats),
        ("e", &repeats),
    ];
    let report =
        preflight_join_tables(&named, &["__octa_weight_0".into()], JoinType::Inner).unwrap();
    assert_eq!(report.steps[0].result_rows, "100000000");
    assert_eq!(report.result_rows, "100000000000000000000");
    assert!(
        report
            .steps
            .iter()
            .all(|s| s.left_unmatched == "0" && s.right_unmatched == "0")
    );
}

#[test]
fn preflight_reports_every_step_even_if_input_row_cap_is_small() {
    let l = ints("ID", &[1]);
    let r = ints("id", &[2]);
    let empty = ints("id", &[]);
    let s = [("l", &l), ("r", &r), ("empty", &empty)];
    let _guard = crate::formats::ThreadRowCap::new(1);
    let report = preflight_join_tables(&s, &["iD".into()], JoinType::Full).unwrap();
    assert_eq!(report.inputs.len(), 3);
    assert_eq!(report.steps.len(), 2);
    assert_eq!(
        (
            &*report.steps[0].left_unmatched,
            &*report.steps[0].right_unmatched
        ),
        ("1", "1")
    );
    assert_eq!(
        (
            &*report.steps[1].left_unmatched,
            &*report.steps[1].right_unmatched
        ),
        ("2", "0")
    );
    assert_eq!(report.result_rows, "2");
    let err = preflight_join_tables(&s, &["id".into(), "ID".into()], JoinType::Left).unwrap_err();
    assert!(err.to_string().contains("only once"));
}

/// A column both sides carry comes out once per side under its own name: the
/// result is saved, shown and queried, and two `city` columns cannot be told
/// apart by any of those. A suffix another column already owns is skipped.
#[test]
fn a_name_both_tables_carry_is_numbered_not_repeated() {
    let a = tbl(
        &[("id", "Int64"), ("city", "Utf8"), ("city_2", "Utf8")],
        vec![vec![
            CellValue::Int(1),
            CellValue::String("Tokyo".into()),
            CellValue::String("x".into()),
        ]],
    );
    let b = tbl(
        &[("id", "Int64"), ("City", "Utf8")],
        vec![vec![CellValue::Int(1), CellValue::String("Kyoto".into())]],
    );
    let names = |t: &DataTable| t.columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>();

    let shared = join_tables(&[("a", &a), ("b", &b)], &["id".into()], JoinType::Inner).unwrap();
    assert_eq!(names(&shared), ["id", "city", "city_2", "City_3"]);
    assert_eq!(shared.rows[0][3], CellValue::String("Kyoto".into()));

    let cond = JoinCond {
        left_col: "id".into(),
        op: JoinOp::Eq,
        right_col: "id".into(),
    };
    let two = join_two(("l", &a), ("r", &b), &[cond], JoinType::Inner).unwrap();
    assert_eq!(names(&two), ["id", "city", "city_2", "id_2", "City_3"]);
}

const UTC: &str = "Timestamp(Microsecond, Some(\"UTC\"))";
const BERLIN: &str = "Timestamp(µs, \"Europe/Berlin\")";

/// 09:00 in Berlin met 09:00 in UTC, two hours apart, and missed its own moment.
#[test]
fn times_in_two_zones_join_by_the_moment() {
    let at = |s: &str| CellValue::DateTime(s.into());
    let a = tbl(
        &[("at", UTC), ("a", "Int64"), ("seen", BERLIN)],
        vec![
            vec![
                at("2024-07-01 07:00:00"),
                CellValue::Int(1),
                at("2024-07-01 12:00:00"),
            ],
            vec![
                at("2024-07-01 09:00:00"),
                CellValue::Int(2),
                at("2024-07-01 12:00:00"),
            ],
        ],
    );
    let b = tbl(
        &[("at", BERLIN), ("b", "Int64")],
        vec![vec![at("2024-07-01 09:00:00"), CellValue::Int(10)]],
    );
    let out = join_tables(&[("t0", &a), ("t1", &b)], &["at".into()], JoinType::Inner).unwrap();
    assert_eq!(out.row_count(), 1);
    assert_eq!(out.rows[0][1], CellValue::Int(1));
    // The key is in UTC; a column that was never compared keeps its own zone.
    let zones: Vec<_> = out
        .columns
        .iter()
        .map(|c| timestamp_timezone(&c.data_type))
        .collect();
    assert_eq!(zones, [Some("UTC"), None, Some("Europe/Berlin"), None]);

    // The key is one column whatever its capitals.
    let mut shouted = b.clone();
    shouted.columns[0].name = "AT".into();
    let tables = [("t0", &a), ("t1", &shouted)];
    let out = join_tables(&tables, &["at".into()], JoinType::Inner).unwrap();
    assert_eq!(out.row_count(), 1);
    assert_eq!(out.rows[0][1], CellValue::Int(1));

    let on = [JoinCond {
        left_col: "at".into(),
        op: JoinOp::Eq,
        right_col: "at".into(),
    }];
    let out = join_two(("l", &a), ("r", &b), &on, JoinType::Inner).unwrap();
    assert_eq!(out.row_count(), 1);
    assert_eq!(out.rows[0][1], CellValue::Int(1));
    let zones: Vec<_> = out
        .columns
        .iter()
        .map(|c| timestamp_timezone(&c.data_type))
        .collect();
    assert_eq!(
        zones,
        [Some("UTC"), None, Some("Europe/Berlin"), Some("UTC"), None]
    );
}

/// Both previews count what the join itself matches: they compared the clocks as
/// shown and called 09:00 in Berlin and 09:00 in UTC a match.
#[test]
fn previews_count_times_in_two_zones_like_the_join() {
    let at = |s: &str| CellValue::DateTime(s.into());
    let a = tbl(
        &[("at", UTC)],
        vec![
            vec![at("2024-07-01 07:00:00")],
            vec![at("2024-07-01 09:00:00")],
            vec![at("2024-07-01 11:00:00")],
        ],
    );
    let b = tbl(
        &[("AT", BERLIN)],
        vec![
            vec![at("2024-07-01 09:00:00")],
            vec![at("2024-07-01 09:00:00")],
            vec![at("2024-07-01 23:00:00")],
        ],
    );
    let named = [("a", &a), ("b", &b)];
    let keys = ["at".to_string()];
    let on = [JoinCond {
        left_col: "at".into(),
        op: JoinOp::Eq,
        right_col: "AT".into(),
    }];
    for how in [
        JoinType::Inner,
        JoinType::Left,
        JoinType::Right,
        JoinType::Full,
        JoinType::Semi,
        JoinType::Anti,
    ] {
        let rows = join_two(("l", &a), ("r", &b), &on, how)
            .unwrap()
            .row_count();
        assert_eq!(count(&a, &b, &on, how).result_rows, rows as u128, "{how:?}");
        let rows = join_tables(&named, &keys, how).unwrap().row_count();
        let report = preflight_join_tables(&named, &keys, how).unwrap();
        assert_eq!(report.result_rows, rows.to_string(), "{how:?}");
    }
    let counts = count(&a, &b, &on, JoinType::Inner);
    assert_eq!(counts.result_rows, 2, "07:00 UTC is 09:00 in Berlin, twice");
    assert_eq!((counts.left_unmatched, counts.right_unmatched), (2, 1));
}

/// Ids were compared as floats, where these two are one number.
#[test]
fn long_ids_match_only_themselves() {
    let id = |n: i64| CellValue::Int(1_234_567_890_123_456_700 + n);
    let a = tbl(&[("id", "Int64")], vec![vec![id(1)], vec![id(2)]]);
    for other in ["Int64", "UInt64", "Decimal128(20, 0)"] {
        let b = tbl(&[("ref", other)], vec![vec![id(2)]]);
        let on = [JoinCond {
            left_col: "id".into(),
            op: JoinOp::Eq,
            right_col: "ref".into(),
        }];
        let out = join_two(("l", &a), ("r", &b), &on, JoinType::Inner).unwrap();
        assert_eq!(out.row_count(), 1, "{other}");
        assert_eq!(out.rows[0][0], id(2), "{other}");
    }
}
