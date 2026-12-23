//! Unit tests for [`merge_versions`](super). Included via `#[path]`.

use super::merge_versions_impl::merge;
use super::*;
use crate::data::value_text;

/// The verified merge of the interactive workflow.
fn exact(
    original: Option<&DataTable>,
    versions: &[&DataTable],
    keys: &[String],
) -> anyhow::Result<MergeResult> {
    merge::<true>(original, versions, keys, |_| false)
}

fn table(headers: &[&str], rows: &[&[&str]]) -> DataTable {
    let mut t = DataTable::empty();
    t.columns = headers
        .iter()
        .map(|h| ColumnInfo {
            name: (*h).to_string(),
            data_type: "Utf8".to_string(),
        })
        .collect();
    t.rows = rows
        .iter()
        .map(|r| r.iter().map(|s| CellValue::String(s.to_string())).collect())
        .collect();
    t
}

fn rows(t: &DataTable) -> Vec<Vec<String>> {
    t.rows
        .iter()
        .map(|r| r.iter().map(|c| c.to_string()).collect())
        .collect()
}

fn id() -> Vec<String> {
    vec!["id".to_string()]
}

#[test]
fn with_an_original_each_versions_own_change_is_taken() {
    let base = table(&["id", "name", "qty", "note"], &[&["1", "a", "1", "x"]]);
    let v1 = table(&["id", "name", "qty", "note"], &[&["1", "A", "1", "x"]]);
    let v2 = table(&["id", "name", "qty", "note"], &[&["1", "a", "9", "x"]]);
    let v3 = table(&["id", "name", "qty", "note"], &[&["1", "a", "1", "y"]]);
    let r = merge_versions(Some(&base), &[&v1, &v2, &v3], &id()).unwrap();
    assert!(r.conflicts.is_empty());
    assert_eq!(r.status, vec![RowStatus::Changed]);
    assert_eq!(rows(&r.finish().unwrap())[0], ["1", "A", "9", "y"]);
}

#[test]
fn the_same_change_in_several_versions_is_not_a_conflict() {
    let base = table(&["id", "v"], &[&["1", "x"]]);
    let same = table(&["id", "v"], &[&["1", "y"]]);
    let untouched = base.clone();
    let r = merge_versions(Some(&base), &[&same, &untouched, &same], &id()).unwrap();
    assert!(r.conflicts.is_empty());
    assert_eq!(rows(&r.table)[0], ["1", "y"]);
}

#[test]
fn different_changes_offer_every_distinct_value_with_its_versions() {
    let base = table(&["id", "v"], &[&["1", "x"]]);
    let a = table(&["id", "v"], &[&["1", "a"]]);
    let b = table(&["id", "v"], &[&["1", "b"]]);
    let keep = base.clone();
    let mut r = merge_versions(Some(&base), &[&a, &b, &keep, &a], &id()).unwrap();
    assert_eq!(r.unresolved(), 1);
    let ConflictKind::Cell { options, .. } = &r.conflicts[0].kind else {
        panic!("cell conflict expected")
    };
    let seen: Vec<(String, Vec<usize>)> = options
        .iter()
        .map(|o| (o.value.to_string(), o.from.clone()))
        .collect();
    assert_eq!(
        seen,
        vec![
            ("a".to_string(), vec![0, 3]),
            ("b".to_string(), vec![1]),
            ("x".to_string(), vec![2])
        ]
    );
    assert!(r.finish().is_err());
    r.prefer_all(1);
    assert_eq!(rows(&r.finish().unwrap())[0], ["1", "b"]);
}

#[test]
fn without_an_original_every_disagreement_asks_and_rows_are_unioned() {
    let v1 = table(&["id", "v"], &[&["1", "same"], &["2", "p"]]);
    let v2 = table(&["id", "v"], &[&["1", "same"], &["2", "q"], &["3", "new"]]);
    let mut r = merge_versions(None, &[&v1, &v2], &id()).unwrap();
    assert_eq!(
        r.status,
        vec![RowStatus::Unchanged, RowStatus::Conflict, RowStatus::Added]
    );
    r.prefer_all(0);
    assert_eq!(
        rows(&r.finish().unwrap()),
        vec![vec!["1", "same"], vec!["2", "p"], vec!["3", "new"]]
    );
}

#[test]
fn delete_by_some_and_edit_by_another_asks_and_untouched_deletes() {
    let base = table(&["id", "v"], &[&["1", "x"], &["2", "y"]]);
    let deleter = table(&["id", "v"], &[]);
    let editor = table(&["id", "v"], &[&["1", "x"], &["2", "Y"]]);
    let mut r = merge_versions(Some(&base), &[&deleter, &editor], &id()).unwrap();
    assert_eq!(rows(&r.table), vec![vec!["2", "Y"]]);
    assert_eq!(
        r.conflicts[0].kind,
        ConflictKind::DeleteVsEdit {
            deleted_by: vec![0],
            edited_by: vec![1]
        }
    );
    let mut keep = r.clone();
    keep.prefer_all(1);
    assert_eq!(keep.finish().unwrap().row_count(), 1);
    r.prefer_all(0);
    assert_eq!(r.finish().unwrap().row_count(), 0);
}

#[test]
fn added_columns_are_kept_and_one_dropped_by_a_version_is_dropped() {
    let base = table(&["id", "old"], &[&["1", "o"]]);
    let v1 = table(&["id", "old", "new"], &[&["1", "o", "n"]]);
    let v2 = table(&["id"], &[&["1"]]);
    let r = merge_versions(Some(&base), &[&v1, &v2], &id()).unwrap();
    let names: Vec<&str> = r.table.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["id", "new"]);
    assert_eq!(rows(&r.table), vec![vec!["1", "n"]]);
}

#[test]
fn position_is_the_key_without_one_and_one_version_alone_is_refused() {
    let v1 = table(&["v"], &[&["a"], &["b"]]);
    let v2 = table(&["v"], &[&["a"], &["b"]]);
    let r = merge_versions(None, &[&v1, &v2], &[]).unwrap();
    assert!(r.conflicts.is_empty());
    assert!(merge_versions(None, &[&v1], &[]).is_err());
    let err = merge_versions(None, &[&v1, &v2], &id()).unwrap_err();
    assert!(format!("{err:#}").contains("key column `id` not found"));
}

#[test]
fn the_suggested_key_is_the_identifying_column_all_share() {
    let a = table(
        &["kind", "id", "v"],
        &[&["a", "1", "x"], &["a", "2", "y"], &["b", "3", "z"]],
    );
    let b = table(
        &["kind", "id", "v"],
        &[&["a", "1", "X"], &["a", "2", "y"], &["b", "3", "z"]],
    );
    assert_eq!(suggest_key(&[&a, &b, &a]).as_deref(), Some("id"));
}

#[test]
fn the_conflict_table_has_one_column_per_version() {
    let a = table(&["id", "v"], &[&["1", "a"]]);
    let b = table(&["id", "v"], &[&["1", "b"]]);
    let c = table(&["id", "v"], &[&["1", "c"]]);
    let r = merge_versions(None, &[&a, &b, &c], &id()).unwrap();
    let t = conflict_table(&r);
    let names: Vec<&str> = t.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "row",
            "column",
            "original",
            "version_1",
            "version_2",
            "version_3"
        ]
    );
    assert_eq!(rows(&t)[0], ["1", "v", "", "a", "b", "c"]);
}

#[test]
fn three_way_version_merge_preserves_identity_across_reordered_control_text_keys() {
    let header = &["hall", "slot", "amount", "note"];
    let base = table(
        header,
        &[
            &["Nord\u{1f}Lager", "Tor", "10", "A"],
            &["Nord", "Lager\u{1f}Tor", "20", "B"],
        ],
    );
    let first = table(
        header,
        &[
            &["Nord", "Lager\u{1f}Tor", "20", "B1"],
            &["Nord\u{1f}Lager", "Tor", "11", "A"],
        ],
    );
    let second = table(
        header,
        &[
            &["Nord\u{1f}Lager", "Tor", "10", "A2"],
            &["Nord", "Lager\u{1f}Tor", "22", "B"],
        ],
    );
    let merged = merge_versions(
        Some(&base),
        &[&first, &second],
        &["hall".into(), "slot".into()],
    )
    .unwrap();
    assert!(merged.conflicts.is_empty());
    assert_eq!(merged.status, [RowStatus::Changed, RowStatus::Changed]);
    assert_eq!(
        rows(&merged.finish().unwrap()),
        [
            ["Nord\u{1f}Lager", "Tor", "11", "A2"],
            ["Nord", "Lager\u{1f}Tor", "22", "B1"]
        ]
    );
}

#[test]
fn verified_merge_pairs_only_identical_composite_keys() {
    let a = table(
        &["id", "slot", "v"],
        &[
            &["01", "x", "padding"],
            &[" 1", "x", "space"],
            &["1\u{1f}2", "3", "left"],
            &["1", "2\u{1f}3", "right"],
        ],
    );
    let b = table(
        &["slot", "v", "id"],
        &[
            &["2\u{1f}3", "right", "1"],
            &["3", "left", "1\u{1f}2"],
            &["x", "space", " 1"],
            &["x", "padding", "01"],
            &["x", "new", "1"],
        ],
    );
    let r = exact(None, &[&a, &b], &["id".into(), "slot".into()]).unwrap();
    assert_eq!(
        r.status,
        [
            RowStatus::Unchanged,
            RowStatus::Unchanged,
            RowStatus::Unchanged,
            RowStatus::Unchanged,
            RowStatus::Added,
        ]
    );
    assert!(r.conflicts.is_empty());
}

#[test]
fn verified_merge_keys_keep_types_and_the_full_integer_range() {
    let mut a = table(&["id"], &[&["7"]]);
    let mut b = a.clone();
    b.rows[0][0] = CellValue::Int(7);
    assert_eq!(
        exact(None, &[&a, &b], &id()).unwrap().status,
        [RowStatus::Added; 2]
    );

    a.columns[0].data_type = "Int64".into();
    a.rows = vec![
        vec![CellValue::Int(i64::MAX - 1)],
        vec![CellValue::Int(i64::MAX)],
    ];
    b = a.clone();
    b.rows.reverse();
    assert_eq!(
        exact(None, &[&a, &b], &id()).unwrap().status,
        [RowStatus::Unchanged; 2]
    );

    a.columns[0].data_type = "UInt64".into();
    a.rows = vec![
        vec![CellValue::String((u64::MAX - 1).to_string())],
        vec![CellValue::String(u64::MAX.to_string())],
    ];
    b = a.clone();
    b.rows.reverse();
    let r = exact(None, &[&a, &b], &id()).unwrap();
    assert_eq!(r.status, [RowStatus::Unchanged; 2]);
    assert_eq!(r.finish().unwrap().rows, a.rows);
    for invalid in [
        CellValue::Int(-1),
        CellValue::String("01".into()),
        CellValue::String("18446744073709551616".into()),
    ] {
        b.rows[0][0] = invalid;
        assert!(exact(None, &[&a, &b], &id()).is_err());
    }
}

#[test]
fn verified_merge_keeps_all_typed_value_options_and_uses_float_bits() {
    let mut base = table(
        &["id", "v", "float", "only_original"],
        &[&["1", "", "", "x"]],
    );
    base.columns[2].data_type = "Float64".into();
    let nan = f64::from_bits(0x7ff8_0000_0000_0001);
    base.rows[0][2] = CellValue::Float(nan);
    let mut left = base.clone();
    left.rows[0][1] = CellValue::Null;
    let mut right = base.clone();
    right.rows[0][1] = CellValue::Int(0);
    right.rows[0][2] = CellValue::Float(f64::from_bits(nan.to_bits() + 1));
    right.columns.pop();
    right.rows[0].pop();
    let mut merged = exact(Some(&base), &[&left, &right, &base], &id()).unwrap();
    assert_eq!(merged.status, [RowStatus::Conflict]);
    assert_eq!(merged.table.columns.len(), 3); // original-column deletion still wins
    assert_eq!(merged.unresolved(), 1);
    let ConflictKind::Cell { options, .. } = &merged.conflicts[0].kind else {
        panic!("typed cell conflict expected");
    };
    assert_eq!(
        options.iter().map(|o| &o.value).collect::<Vec<_>>(),
        [
            &CellValue::Null,
            &CellValue::Int(0),
            &CellValue::String(String::new())
        ]
    );
    merged.prefer_all(2);
    let finished = merged.finish().unwrap();
    assert_eq!(finished.rows[0][1], CellValue::String(String::new()));
    let CellValue::Float(value) = finished.rows[0][2] else {
        panic!("native float expected");
    };
    assert_eq!(value.to_bits(), nan.to_bits() + 1);
}

#[test]
fn verified_merge_rejects_bad_identity_and_incomplete_or_incompatible_sources() {
    let input = table(&["id", "v"], &[&["1", "a"], &["2", "b"]]);
    let mut other = input.clone();
    other.columns[0].data_type = "LargeUtf8".into();
    assert!(exact(None, &[&input, &other], &id()).is_ok());
    assert!(exact(None, &[&input, &other], &[]).is_err());
    assert!(exact(None, &[&input, &other], &["id".into(), "id".into()]).is_err());
    assert!(exact(None, &[&input, &other], &["ID".into()]).is_err());

    other.total_rows = Some(3);
    assert!(exact(Some(&other), &[&input], &id()).is_err());
    other.total_rows = None;
    other.row_offset = 1;
    assert!(exact(None, &[&input, &other], &id()).is_err());
    other.row_offset = 0;

    other.columns[1].data_type = "Int64".into();
    assert!(exact(None, &[&input, &other], &id()).is_err());
    other.columns[1] = other.columns[0].clone();
    assert!(exact(None, &[&input, &other], &id()).is_err());
    other.columns[1].clone_from(&input.columns[1]);

    for invalid in [
        CellValue::Null,
        CellValue::Float(1.0),
        CellValue::String(" \t".into()),
    ] {
        other.rows[1][0] = invalid;
        assert!(exact(None, &[&input, &other], &id()).is_err());
    }
    other.rows[1][0] = other.rows[0][0].clone();
    assert!(exact(None, &[&input, &other], &id()).is_err());
}

#[test]
fn legacy_merge_still_pairs_duplicate_keys_by_occurrence_and_compares_display() {
    let mut a = table(&["id", "v"], &[&["1", ""], &["1", "second"]]);
    let b = a.clone();
    a.rows[0][0] = CellValue::Int(1);
    a.rows[0][1] = CellValue::Null;
    let r = merge_versions(None, &[&a, &b], &id()).unwrap();
    assert_eq!(r.status, [RowStatus::Unchanged; 2]);
    assert!(r.conflicts.is_empty());
    assert_eq!(r.finish().unwrap().rows, a.rows);
}

#[test]
fn verified_merge_distinguishes_a_missing_column_from_null() {
    let absent = table(&["id"], &[&["1"]]);
    let empty = table(&["id", "v"], &[&["1", ""]]);
    let mut null = empty.clone();
    null.rows[0][1] = CellValue::Null;
    let r = exact(Some(&absent), &[&empty, &null, &absent], &id()).unwrap();
    let ConflictKind::Cell {
        original,
        values,
        options,
        ..
    } = &r.conflicts[0].kind
    else {
        panic!("typed cell conflict expected");
    };
    assert_eq!(*original, None);
    assert_eq!(
        *values,
        [
            Some(CellValue::String(String::new())),
            Some(CellValue::Null),
            None
        ]
    );
    assert_eq!(options.len(), 2);
    assert_eq!(options[0].from, [0]);
    assert_eq!(options[1].from, [1]);
}

#[test]
fn verified_merge_boolean_identity_is_not_text_identity() {
    let text = table(&["id"], &[&["true"], &["false"]]);
    let mut typed = text.clone();
    typed.rows = vec![vec![CellValue::Bool(true)], vec![CellValue::Bool(false)]];
    let r = exact(None, &[&text, &typed], &id()).unwrap();
    assert_eq!(r.status, [RowStatus::Added; 4]);
}

/// Version 1 deleted the row, 2 and 3 edited it differently: preferring 1
/// settles the row, and left the two edits as a conflict nobody could answer.
#[test]
fn a_deleted_row_needs_no_answer_about_its_cells() {
    let base = table(&["id", "v"], &[&["1", "x"], &["2", "y"]]);
    let gone = table(&["id", "v"], &[&["2", "y"]]);
    let a = table(&["id", "v"], &[&["1", "a"], &["2", "y"]]);
    let b = table(&["id", "v"], &[&["1", "b"], &["2", "y"]]);
    let mut r = merge_versions(Some(&base), &[&gone, &a, &b], &id()).unwrap();
    assert_eq!(r.unresolved(), 2);
    r.prefer_all(0);
    assert_eq!(r.unresolved(), 0);
    assert_eq!(rows(&r.finish().unwrap()), [["2", "y"]]);
}

fn clocks(data_type: &str, rows: &[(i64, &str)]) -> DataTable {
    let mut t = DataTable::empty();
    t.columns = [("id", "Int64"), ("at", data_type)]
        .map(|(name, ty)| ColumnInfo {
            name: name.into(),
            data_type: ty.into(),
        })
        .into();
    t.rows = rows
        .iter()
        .map(|(id, at)| vec![CellValue::Int(*id), CellValue::DateTime((*at).into())])
        .collect();
    t
}

const UTC: &str = "Timestamp(Microsecond, Some(\"UTC\"))";
const BERLIN: &str = "Timestamp(µs, \"Europe/Berlin\")";
const PLAIN: &str = "Timestamp(Microsecond, None)";

#[test]
fn versions_in_two_zones_merge_by_the_moment() {
    let utc = clocks(
        UTC,
        &[(1, "2024-07-01 07:00:00"), (2, "2024-07-01 07:00:00")],
    );
    let berlin = clocks(
        BERLIN,
        &[
            (1, "2024-07-01 09:00:00.000"),
            (2, "2024-07-01 10:00:00.000"),
        ],
    );
    let r = merge_versions(Some(&utc), &[&utc, &berlin], &id()).unwrap();
    assert!(r.conflicts.is_empty());
    assert_eq!(r.status, [RowStatus::Unchanged, RowStatus::Changed]);
    // The changed cell is written on the clock its column names.
    assert_eq!(r.table.columns[1].data_type, UTC);
    assert_eq!(value_text(&r.table.rows[1][1]), "2024-07-01 08:00:00");

    // A spelling is no change either.
    let plain = clocks(PLAIN, &[(1, "2024-07-01 07:00:00")]);
    let parquet = clocks(PLAIN, &[(1, "2024-07-01 07:00:00.000")]);
    let r = merge_versions(None, &[&plain, &parquet], &id()).unwrap();
    assert!(r.conflicts.is_empty());
}

/// A version saved with `10.0` for `10` changed nothing, as a key or a value.
#[test]
fn the_same_number_written_differently_is_no_change() {
    let numbers = |ty: &str, rows: &[(CellValue, CellValue)]| {
        let mut t = table(&["id", "qty"], &[]);
        for c in &mut t.columns {
            c.data_type = ty.to_string();
        }
        t.rows = rows
            .iter()
            .map(|(a, b)| vec![a.clone(), b.clone()])
            .collect();
        t
    };
    let int = |a, b| (CellValue::Int(a), CellValue::Int(b));
    let float = |a, b| (CellValue::Float(a), CellValue::Float(b));
    let base = numbers("Int64", &[int(1, 10), int(2, 20)]);
    let v1 = numbers("Float64", &[float(1.0, 10.0), float(2.0, 20.0)]);
    let v2 = numbers("Int64", &[int(1, 11), int(2, 20)]);
    let r = merge_versions(Some(&base), &[&v1, &v2], &id()).unwrap();
    assert!(r.conflicts.is_empty(), "{:?}", r.conflicts);
    assert_eq!(rows(&r.table), [["1", "11"], ["2", "20"]]);
    // Without an original the first spelling stands.
    let r = merge_versions(None, &[&v1, &base], &id()).unwrap();
    assert!(r.conflicts.is_empty(), "{:?}", r.conflicts);
    assert_eq!(rows(&r.table), [["1.0", "10.0"], ["2.0", "20.0"]]);
}

/// The original kept `amount` whole, both versions wrote 2.5: the merge took
/// 2.5 into an `Int64` column, and a typed save left it empty.
#[test]
fn a_merged_column_takes_the_type_that_holds_every_version() {
    let typed = |data_type: &str, cells: Vec<CellValue>| {
        let mut t = DataTable::empty();
        t.columns = vec![
            ColumnInfo {
                name: "id".into(),
                data_type: "Int64".into(),
            },
            ColumnInfo {
                name: "amount".into(),
                data_type: data_type.into(),
            },
        ];
        t.rows = cells
            .into_iter()
            .enumerate()
            .map(|(i, c)| vec![CellValue::Int(i as i64 + 1), c])
            .collect();
        t
    };
    let original = typed("Int64", vec![CellValue::Int(1), CellValue::Int(2)]);
    let a = typed(
        "Decimal128(2, 1)",
        vec![CellValue::Int(1), CellValue::Float(2.5)],
    );
    let b = typed(
        "Decimal128(2, 1)",
        vec![CellValue::Int(1), CellValue::Float(2.5)],
    );
    let merged = merge_versions(Some(&original), &[&a, &b], &id()).unwrap();
    let ty = &merged.table.columns[1].data_type;
    assert!(
        crate::data::decimal::holds(ty, &CellValue::Float(2.5)),
        "{ty} must hold 2.5"
    );
    assert_eq!(merged.table.rows[1][1], CellValue::Float(2.5));
    assert_eq!(merged.table.columns[0].data_type, "Int64", "one type stays");
}
