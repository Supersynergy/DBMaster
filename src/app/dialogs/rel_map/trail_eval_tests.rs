use super::*;
use dbmaster::data::CellValue::{Bool, Float, Int, Null, String as Text};
use dbmaster::data::ColumnInfo;

fn table(cols: usize, rows: Vec<Vec<CellValue>>) -> DataTable {
    let mut table = DataTable::empty();
    table.columns = (0..cols)
        .map(|column| ColumnInfo {
            name: format!("c{column}"),
            data_type: "mixed".into(),
        })
        .collect();
    table.rows = rows;
    table
}

fn hop<'a>(from: &'a DataTable, to: &'a DataTable, pairs: &'a [(usize, usize)]) -> Hop<'a> {
    Hop { from, to, pairs }
}

#[test]
fn three_table_trail_matches_independent_nested_loop_oracle() {
    let a = table(2, vec![vec![Int(0), Int(0)], vec![Int(7), Int(12)]]);
    let b = table(
        3,
        vec![
            vec![Int(7), Int(12), Int(3)],
            vec![Int(7), Int(99), Int(3)],
            vec![Int(7), Int(12), Int(3)],
            vec![Int(7), Int(12), Int(4)],
        ],
    );
    let c = table(1, vec![vec![Int(3)], vec![Int(9)], vec![Int(3)]]);
    let mut first = Vec::new();
    let mut second = Vec::new();
    let mut missing = 0;
    for (bi, b_row) in b.rows.iter().enumerate() {
        if a.rows[1][..2] != b_row[..2] {
            continue;
        }
        first.push(vec![1, bi]);
        let before = second.len();
        for (ci, c_row) in c.rows.iter().enumerate() {
            if b_row[2] == c_row[0] {
                second.push(vec![1, bi, ci]);
            }
        }
        missing += usize::from(before == second.len());
    }
    let report = evaluate(1, &[hop(&a, &b, &[(0, 0), (1, 1)]), hop(&b, &c, &[(2, 0)])]).unwrap();
    assert_eq!(report.stages[0].matches, first.len());
    assert_eq!(report.stages[0].paths, first);
    assert_eq!(report.stages[1].matches, second.len());
    assert_eq!(report.stages[1].paths, second);
    assert_eq!(report.stages[1].missing, missing);
    assert!(!report.capped);
}

#[test]
fn keys_preserve_type_case_unicode_and_nonblank_whitespace() {
    let source = table(
        1,
        vec![vec![Int(1)], vec![Text(" É ".into())], vec![Bool(true)]],
    );
    let target = table(
        1,
        vec![
            vec![Text("1".into())],
            vec![Bool(true)],
            vec![Int(1)],
            vec![Text("É".into())],
            vec![Text(" é ".into())],
            vec![Text(" É ".into())],
            vec![Text(" E\u{301} ".into())],
            vec![Text(" ".into())],
            vec![Null],
        ],
    );
    for (start, target_row) in [(0, 2), (1, 5), (2, 1)] {
        let report = evaluate(start, &[hop(&source, &target, &[(0, 0)])]).unwrap();
        assert_eq!(report.stages[0].paths, [vec![start, target_row]]);
        assert_eq!(report.stages[0].matches, 1);
    }
}

#[test]
fn blank_invalid_and_missing_input_paths_are_distinct() {
    let a = table(1, vec![vec![Int(1)]]);
    let b = table(
        2,
        vec![
            vec![Int(1), Null],
            vec![Int(1), Text(" \t".into())],
            vec![Int(1), Float(1.0)],
            vec![Int(1)],
            vec![Int(1), Int(2)],
        ],
    );
    let c = table(1, vec![vec![Int(3)]]);
    let report = evaluate(0, &[hop(&a, &b, &[(0, 0)]), hop(&b, &c, &[(1, 0)])]).unwrap();
    assert_eq!(
        report.stages[1],
        Stage {
            paths: vec![],
            matches: 0,
            missing: 1,
            blank: 2,
            invalid: 2
        }
    );
}

#[test]
fn refuses_partial_tables_and_invalid_targets_even_when_they_cannot_match() {
    let a = table(1, vec![vec![Null]]);
    let mut b = table(2, vec![vec![Null, Float(1.0)]]);
    assert!(evaluate(0, &[hop(&a, &b, &[(0, 1)])]).is_err());
    let a_two = table(2, vec![vec![Int(2), Int(2)]]);
    assert!(evaluate(0, &[hop(&a_two, &b, &[(0, 0), (1, 1)])]).is_err());
    b.rows[0].pop();
    assert!(evaluate(0, &[hop(&a, &b, &[(0, 1)])]).is_err());
    b.rows.clear();
    let report = evaluate(0, &[hop(&a_two, &b, &[(0, 0)])]).unwrap();
    assert_eq!(report.stages[0].missing, 1);
    b.total_rows = Some(2);
    assert!(evaluate(0, &[hop(&a_two, &b, &[(0, 0)])]).is_err());
    b.total_rows = None;
    b.row_offset = 1;
    assert!(evaluate(0, &[hop(&a_two, &b, &[(0, 0)])]).is_err());
}

#[test]
fn validates_chain_and_paired_columns_before_evaluation() {
    let a = table(2, vec![vec![Int(1), Int(1)]]);
    let b = a.clone();
    assert!(evaluate(1, &[hop(&a, &b, &[(0, 0)])]).is_err());
    for pairs in [
        &[][..],
        &[(0, 2)],
        &[(2, 0)],
        &[(0, 0), (0, 1)],
        &[(0, 0), (1, 0)],
    ] {
        assert!(evaluate(0, &[hop(&a, &b, pairs)]).is_err());
    }
    assert!(evaluate(0, &[hop(&a, &b, &[(0, 0)]), hop(&a, &b, &[(0, 0)])]).is_err());
    let too_many: Vec<_> = (0..9).map(|_| hop(&a, &a, &[(0, 0)])).collect();
    assert!(evaluate(0, &too_many).is_err());
}

#[test]
fn fan_out_counts_full_paths_exactly_and_keeps_only_ordered_witnesses() {
    let a = table(1, vec![vec![Int(1)]]);
    let b = table(1, vec![vec![Int(1)]; 2]);
    let c = table(1, vec![vec![Int(1)]; 65]);
    let report = evaluate(
        0,
        &[
            hop(&a, &b, &[(0, 0)]),
            hop(&b, &c, &[(0, 0)]),
            hop(&c, &a, &[(0, 0)]),
        ],
    )
    .unwrap();
    assert!(report.capped);
    assert_eq!(report.stages.len(), 2);
    let stage = &report.stages[1];
    assert_eq!(stage.matches, 130);
    assert_eq!(stage.paths.len(), 128);
    for (i, path) in stage.paths.iter().enumerate() {
        assert_eq!(path, &[0, i / 65, i % 65]);
    }
}

#[test]
fn profile_measures_all_four_directions_using_only_keys_shared_by_both_sides() {
    fn ints(values: &[i64]) -> DataTable {
        table(1, values.iter().map(|&v| vec![Int(v)]).collect())
    }

    use Cardinality::*;
    // The unmatched duplicates on each side never influence multiplicity.
    let left_one = ints(&[1, 2, 8, 8]);
    let right_one = ints(&[1, 2, 9, 9]);
    let left_many = ints(&[1, 1, 2, 8, 8]);
    let right_many = ints(&[1, 2, 2, 9, 9]);
    for (left, right, kind) in [
        (&left_one, &right_one, OneToOne),
        (&left_one, &right_many, OneToMany),
        (&left_many, &right_one, ManyToOne),
        (&left_many, &right_many, ManyToMany),
    ] {
        let needed = left.row_count() + right.row_count();
        let mut budget = needed + 1;
        assert_eq!(
            profile(&hop(left, right, &[(0, 0)]), &mut budget),
            Profile::Measured { kind, keys: 2 }
        );
        assert_eq!(budget, 1);
    }
}

#[test]
fn profile_compares_whole_ordered_typed_tuples_and_excludes_blanks() {
    let left = table(
        2,
        vec![
            vec![Int(7), Int(1)],
            vec![Int(7), Int(2)],
            vec![Int(7), Null],
            vec![Int(7), Null],
            vec![Int(7), Text(" ".into())],
            vec![Int(7), Text(" ".into())],
        ],
    );
    let right = table(
        2,
        vec![
            vec![Int(1), Int(7)],
            vec![Int(3), Int(7)],
            vec![Int(3), Int(7)],
            vec![Text("1".into()), Int(7)],
            vec![Null, Int(7)],
            vec![Text(" ".into()), Int(7)],
        ],
    );
    let mut budget = 100;
    assert_eq!(
        profile(&hop(&left, &right, &[(0, 1), (1, 0)]), &mut budget),
        Profile::Measured {
            kind: Cardinality::OneToOne,
            keys: 1
        }
    );
    assert_eq!(
        profile(&hop(&left, &right, &[(0, 1)]), &mut budget),
        Profile::Measured {
            kind: Cardinality::ManyToMany,
            keys: 1
        }
    );
    assert_eq!(
        profile(&hop(&left, &right, &[(0, 0), (1, 1)]), &mut budget),
        Profile::NoMatches
    );
    let empty = table(2, vec![]);
    let blank = table(2, vec![vec![Int(7), Null]]);
    assert_eq!(
        profile(&hop(&empty, &right, &[(0, 1), (1, 0)]), &mut budget),
        Profile::NoMatches
    );
    assert_eq!(
        profile(&hop(&blank, &blank, &[(0, 0), (1, 1)]), &mut budget),
        Profile::NoMatches
    );
}

#[test]
fn profile_rejects_bad_columns_invalid_cells_and_incomplete_tables() {
    let blank = table(2, vec![vec![Null, Int(1)]]);
    let invalid = table(2, vec![vec![Float(1.0), Int(1)]]);
    let ragged = table(2, vec![vec![Null]]);
    let pairs = &[(0, 0), (1, 1)];
    for (left, right, charged) in [
        (&invalid, &blank, 1),
        (&blank, &invalid, 3),
        (&blank, &ragged, 4),
    ] {
        let mut budget = 10;
        assert_eq!(
            profile(&hop(left, right, pairs), &mut budget),
            Profile::Unavailable
        );
        assert_eq!(budget, 10 - charged);
    }
    let mut budget = 100;
    for bad in [
        &[][..],
        &[(0, 2)],
        &[(2, 0)],
        &[(0, 0), (0, 1)],
        &[(0, 0), (1, 0)],
    ] {
        assert_eq!(
            profile(&hop(&blank, &blank, bad), &mut budget),
            Profile::Unavailable
        );
    }
    let mut partial = blank.clone();
    partial.total_rows = Some(2);
    assert_eq!(
        profile(&hop(&blank, &partial, pairs), &mut budget),
        Profile::Unavailable
    );
    partial.total_rows = None;
    partial.row_offset = 1;
    assert_eq!(
        profile(&hop(&partial, &blank, pairs), &mut budget),
        Profile::Unavailable
    );
    assert_eq!(budget, 100);
}

#[test]
fn profile_applies_row_cell_and_shared_budget_caps_without_sampling() {
    let one = table(1, vec![vec![Int(1)]]);
    let too_many = table(1, vec![vec![]; 100_000]);
    let mut abundant = usize::MAX;
    assert_eq!(
        profile(&hop(&too_many, &one, &[(0, 0)]), &mut abundant),
        Profile::Unavailable
    );
    assert_eq!(abundant, usize::MAX);

    // Combined scan would touch 99,999 rows but more than 1 million cells.
    let wide = table(11, vec![vec![]; 99_998]);
    let wide_one = table(11, vec![vec![Int(1); 11]]);
    let pairs: Vec<_> = (0..11).map(|i| (i, i)).collect();
    assert_eq!(
        profile(&hop(&wide, &wide_one, &pairs), &mut abundant),
        Profile::Unavailable
    );
    assert_eq!(abundant, usize::MAX);

    let one_to_one = hop(&one, &one, &[(0, 0)]);
    let mut shared = 3;
    assert_eq!(
        profile(&one_to_one, &mut shared),
        Profile::Measured {
            kind: Cardinality::OneToOne,
            keys: 1
        }
    );
    assert_eq!(profile(&one_to_one, &mut shared), Profile::Unavailable);
    assert_eq!(shared, 1);
}

#[test]
fn tuple_profiles_do_not_hash_unbounded_text_in_key_fields() {
    let source = DataTable {
        rows: vec![vec![CellValue::String(" ".repeat(MAX_PROFILE_TEXT + 1))]],
        columns: vec![dbmaster::data::ColumnInfo {
            name: "key".into(),
            data_type: "Utf8".into(),
        }],
        ..DataTable::empty()
    };
    let mut budget = 10;
    assert_eq!(
        profile(
            &Hop {
                from: &source,
                to: &source,
                pairs: &[(0, 0)]
            },
            &mut budget
        ),
        Profile::Unavailable
    );
    assert_eq!(budget, 9);
}

#[test]
fn unassigned_reports_exact_typed_tuples_and_keeps_each_duplicate_source_row() {
    let left = table(
        2,
        vec![
            vec![Int(7), Int(1)],
            vec![Int(7), Int(1)],
            vec![Int(7), Int(2)],
            vec![Int(7), Null],
            vec![Int(7), Int(2)],
            vec![Int(7), Text(" \t".into())],
            vec![Int(7)],
            vec![Null, Float(2.0)],
            vec![Bool(true), Text(" x ".into())],
            vec![Int(7), Text("1".into())],
        ],
    );
    let right = table(
        2,
        vec![
            vec![Int(1), Int(7)],
            vec![Int(3), Int(7)],
            vec![Int(3), Int(7)],
            vec![Null, Int(7)],
            vec![Text(" \t".into()), Int(7)],
            vec![Text("x".into()), Bool(true)],
            vec![Text(" x ".into()), Bool(true)],
            vec![Float(1.0), Null],
            vec![Int(1)],
        ],
    );
    let [left, right] = unassigned(&hop(&left, &right, &[(0, 1), (1, 0)])).unwrap();
    assert_eq!(left.rows(IssueKind::NoMatch), [2, 4, 9]);
    assert_eq!(left.rows(IssueKind::Blank), [3, 5]);
    assert_eq!(left.rows(IssueKind::Invalid), [6, 7]);
    assert_eq!(right.rows(IssueKind::NoMatch), [1, 2, 5]);
    assert_eq!(right.rows(IssueKind::Blank), [3, 4]);
    assert_eq!(right.rows(IssueKind::Invalid), [7, 8]);
}

#[test]
fn unassigned_rejects_bad_mappings_partial_tables_and_scan_caps() {
    let full = table(2, vec![vec![Int(1), Int(1)]]);
    let pairs = &[(0, 0), (1, 1)];
    for bad in [
        &[][..],
        &[(0, 2)],
        &[(2, 0)],
        &[(0, 0), (0, 1)],
        &[(0, 0), (1, 0)],
    ] {
        assert!(unassigned(&hop(&full, &full, bad)).is_none());
    }
    let mut partial = full.clone();
    partial.total_rows = Some(2);
    assert!(unassigned(&hop(&partial, &full, pairs)).is_none());
    partial.total_rows = None;
    partial.row_offset = 1;
    assert!(unassigned(&hop(&full, &partial, pairs)).is_none());

    let too_many = table(2, vec![vec![]; MAX_PROFILE_ROWS]);
    assert!(unassigned(&hop(&full, &too_many, pairs)).is_none());

    // Fewer than the allowed rows, but too many selected cells in total.
    let width = 11;
    let wide = table(width, vec![vec![]; MAX_PROFILE_CELLS / width + 1]);
    let empty = table(width, vec![]);
    let wide_pairs: Vec<_> = (0..width).map(|i| (i, i)).collect();
    assert!(unassigned(&hop(&wide, &empty, &wide_pairs)).is_none());
}

#[test]
fn unassigned_distinguishes_text_cap_from_invalid_and_blank_rows() {
    let left = table(
        1,
        vec![vec![Float(1.0)], vec![Text(" ".repeat(MAX_PROFILE_TEXT))]],
    );
    let empty = table(1, vec![]);
    let pairs = &[(0, 0)];
    let [left_issues, right_issues] = unassigned(&hop(&left, &empty, pairs)).unwrap();
    assert_eq!(left_issues.rows(IssueKind::Invalid), [0]);
    assert_eq!(left_issues.rows(IssueKind::Blank), [1]);
    assert_eq!(right_issues, IssueRows::default());

    // The full text budget was exhausted on the left. The extra byte on the
    // right makes the entire scan unavailable, not a row-level issue.
    let right = table(1, vec![vec![Text("x".into())]]);
    assert!(unassigned(&hop(&left, &right, pairs)).is_none());
}
