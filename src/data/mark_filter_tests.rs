use super::*;

fn marks(items: &[MarkKey]) -> HashMap<MarkKey, MarkColor> {
    items
        .iter()
        .cloned()
        .map(|k| (k, MarkColor::Yellow))
        .collect()
}

#[test]
fn row_marks_kept() {
    let m = marks(&[MarkKey::Row(2), MarkKey::Row(5)]);
    let ks = mark_keep_set(&m, MarkFilterCellMode::RowsOnly);
    assert_eq!(ks.rows, HashSet::from([2, 5]));
    assert!(ks.cols.is_empty());
}

#[test]
fn column_marks_kept() {
    let m = marks(&[MarkKey::Column(1)]);
    let ks = mark_keep_set(&m, MarkFilterCellMode::RowsOnly);
    assert_eq!(ks.cols, HashSet::from([1]));
    assert!(ks.rows.is_empty());
}

#[test]
fn cell_rows_only() {
    let m = marks(&[MarkKey::Cell(3, 2)]);
    let ks = mark_keep_set(&m, MarkFilterCellMode::RowsOnly);
    assert_eq!(ks.rows, HashSet::from([3]));
    assert!(ks.cols.is_empty());
}

#[test]
fn cell_columns_only() {
    let m = marks(&[MarkKey::Cell(3, 2)]);
    let ks = mark_keep_set(&m, MarkFilterCellMode::Columns);
    assert_eq!(ks.cols, HashSet::from([2]));
    assert!(ks.rows.is_empty());
}

#[test]
fn cell_intersect() {
    let m = marks(&[MarkKey::Cell(3, 2)]);
    let ks = mark_keep_set(&m, MarkFilterCellMode::Intersect);
    assert_eq!(ks.rows, HashSet::from([3]));
    assert_eq!(ks.cols, HashSet::from([2]));
}

#[test]
fn union_of_kinds() {
    let m = marks(&[MarkKey::Row(1), MarkKey::Column(4), MarkKey::Cell(2, 0)]);
    let ks = mark_keep_set(&m, MarkFilterCellMode::Intersect);
    assert_eq!(ks.rows, HashSet::from([1, 2]));
    assert_eq!(ks.cols, HashSet::from([0, 4]));
}

#[test]
fn colour_filters_check_only_the_chosen_columns_and_the_effective_fill() {
    use crate::data::conditional_format::CondRule;
    use crate::data::{CellValue, ColumnInfo};
    let mut table = DataTable {
        columns: ["Status", "Notes"]
            .map(|name| ColumnInfo {
                name: name.into(),
                data_type: "Utf8".into(),
            })
            .into(),
        rows: ["Open", "Open", "Paid", "Paid"]
            .map(|status| vec![CellValue::String(status.into()), CellValue::Null])
            .into(),
        ..DataTable::empty()
    };
    table.set_mark(MarkKey::Cell(1, 0), MarkColor::Green);
    table.set_mark(MarkKey::Cell(2, 1), MarkColor::Red);
    table.set_mark(MarkKey::Cell(3, 0), MarkColor::Red);
    table.set_mark(MarkKey::Cell(3, 1), MarkColor::Blue);
    let rules = [CondRule {
        column: Some(0),
        whole_row: true,
        value: "Open".into(),
        color: MarkColor::Red,
        ..CondRule::new()
    }];
    let red_status = [(0, MarkColor::Red)].into();
    let kept = |filters: &HashMap<usize, MarkColor>| {
        (0..4)
            .filter(|&row| row_passes_colours(&table, &rules, filters, row))
            .collect::<Vec<_>>()
    };
    assert_eq!(kept(&red_status), [0, 3]);
    assert_eq!(
        kept(&[(0, MarkColor::Red), (1, MarkColor::Blue)].into()),
        [3]
    );
    assert!(kept(&[(0, MarkColor::Purple)].into()).is_empty());
    assert!(kept(&[(9, MarkColor::Red)].into()).is_empty());
}
