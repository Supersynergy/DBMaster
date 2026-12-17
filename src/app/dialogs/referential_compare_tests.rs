use super::super::{execute, readiness, render_referential_dialog};
use super::*;
use crate::app::state::{OctaApp, ReferentialPick, ReferentialState, TabState};
use eframe::egui;

fn source(name: &str, ty: &str, values: impl IntoIterator<Item = CellValue>) -> DataTable {
    DataTable {
        columns: vec![ColumnInfo {
            name: name.into(),
            data_type: ty.into(),
        }],
        rows: values.into_iter().map(|value| vec![value]).collect(),
        ..DataTable::empty()
    }
}

fn strings(name: &str, values: &[&str]) -> DataTable {
    source(
        name,
        "Utf8",
        values.iter().map(|&s| CellValue::String(s.into())),
    )
}

fn example_rows(report: &Report) -> Vec<(String, String, [usize; 4])> {
    report
        .table
        .rows
        .iter()
        .filter(|r| r[0].to_string() == "example")
        .map(|r| {
            let count = |i: usize| r[i].to_string().parse::<usize>().unwrap();
            (
                r[1].to_string(),
                r[2].to_string(),
                [count(4), count(5), count(6), count(7)],
            )
        })
        .collect()
}

#[test]
fn relationship_delta_matches_independent_grouped_duckdb_oracle() {
    // Removed child and fixed parent are deliberately not the same outcome.
    let p0 = strings(
        "id",
        &["new", "dup_fixed", "dup_fixed", "dup_still", "dup_still"],
    );
    let c0 = strings(
        "ref",
        &["new", "still", "fixed", "deleted", "ambiguous", "  ", "001"],
    );
    let p1 = strings(
        "key",
        &[
            "fixed",
            "ambiguous",
            "ambiguous",
            "dup_fixed",
            "dup_still",
            "dup_still",
            "1",
        ],
    );
    let c1 = strings(
        "customer",
        &[" new ", "new", "still", "fixed", "ambiguous", "", "001"],
    );
    let report = compare([(&p0, 0), (&c0, 0), (&p1, 0), (&c1, 0)])
        .ok()
        .unwrap();
    let conn = duckdb::Connection::open_in_memory().unwrap();
    let sql = r#"
        WITH old_parent(v) AS (VALUES ('new'), ('dup_fixed'), ('dup_fixed'), ('dup_still'), ('dup_still')),
        old_child(v) AS (VALUES ('new'), ('still'), ('fixed'), ('deleted'), ('ambiguous'), ('001')),
        new_parent(v) AS (VALUES ('fixed'), ('ambiguous'), ('ambiguous'), ('dup_fixed'), ('dup_still'), ('dup_still'), ('1')),
        new_child(v) AS (VALUES ('new'), ('new'), ('still'), ('fixed'), ('ambiguous'), ('001')),
        all_keys AS (SELECT v FROM old_parent UNION SELECT v FROM new_parent UNION SELECT v FROM old_child UNION SELECT v FROM new_child),
        occurrences AS (
            SELECT v,
              (SELECT count(*) FROM old_parent WHERE old_parent.v = a.v) p0,
              (SELECT count(*) FROM old_child WHERE old_child.v = a.v) c0,
              (SELECT count(*) FROM new_parent WHERE new_parent.v = a.v) p1,
              (SELECT count(*) FROM new_child WHERE new_child.v = a.v) c1
            FROM all_keys a
        ),
        findings AS (
            SELECT case
                WHEN p0=0 AND c0>0 AND c1=0 THEN 'orphan_child_removed'
                WHEN p0=0 AND c0>0 AND p1=1 THEN 'parent_restored'
                WHEN p0=0 AND c0>0 AND p1>1 THEN 'orphan_now_ambiguous'
                WHEN p1=0 AND c1>0 AND p0=0 AND c0>0 THEN 'still_orphan'
                WHEN p1=0 AND c1>0 THEN 'new_orphan'
              end code, v, p0, c0, p1, c1
            FROM occurrences
            UNION ALL
            SELECT case
                WHEN p0>1 AND p1>1 THEN 'still_duplicate_parent'
                WHEN p0>1 THEN 'resolved_duplicate_parent'
                WHEN p1>1 THEN 'new_duplicate_parent'
              end code, v, p0, c0, p1, c1
            FROM occurrences
        )
        SELECT * FROM findings WHERE code IS NOT NULL ORDER BY code, v
    "#;
    let read = |r: &duckdb::Row<'_>| -> duckdb::Result<_> {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            [
                r.get::<_, i64>(2)? as usize,
                r.get::<_, i64>(3)? as usize,
                r.get::<_, i64>(4)? as usize,
                r.get::<_, i64>(5)? as usize,
            ],
        ))
    };
    let expected = conn
        .prepare(sql)
        .unwrap()
        .query_map([], read)
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let mut actual = example_rows(&report);
    actual.sort();
    assert_eq!(actual, expected);
    assert_eq!(report.shown, report.total);
    assert_eq!(report.table.rows[0][5], CellValue::Int(1));
    assert_eq!(report.table.rows[0][7], CellValue::Int(1));
}

#[test]
fn relationship_delta_totals_see_issues_beyond_per_status_examples() {
    let n = MAX_LISTED + 20;
    let before_child = source(
        "c",
        "Utf8",
        (0..n).rev().map(|i| CellValue::String(format!("K{i:04}"))),
    );
    let before_parent = strings("p", &[]);
    let after_parent = strings("p", &["K0519"]);
    let report = compare([
        (&before_parent, 0),
        (&before_child, 0),
        (&after_parent, 0),
        (&before_child, 0),
    ])
    .ok()
    .unwrap();
    assert_eq!(report.total, n);
    assert_eq!(report.shown, MAX_LISTED + 1);
    let restored = example_rows(&report)
        .into_iter()
        .find(|r| r.0 == "parent_restored")
        .unwrap();
    assert_eq!(
        restored,
        ("parent_restored".into(), "K0519".into(), [0, 1, 1, 1])
    );
    let summary = report
        .table
        .rows
        .iter()
        .find(|r| r[1].to_string() == "still_orphan")
        .unwrap();
    assert_eq!(summary[3], CellValue::Int((n - 1) as i64));
}

#[test]
fn relationship_delta_preserves_exact_integer_lexemes_and_rejects_bad_cells() {
    let max = "18446744073709551615";
    let p0 = source(
        "p",
        "UInt64",
        [CellValue::String(max.into()), CellValue::Int(1)],
    );
    let c0 = strings("c", &[max, "001", "1"]);
    let p1 = strings("p", &[max, "001"]);
    let c1 = c0.clone();
    let report = compare([(&p0, 0), (&c0, 0), (&p1, 0), (&c1, 0)])
        .ok()
        .unwrap();
    assert_eq!(
        example_rows(&report),
        vec![
            ("new_orphan".into(), "1".into(), [1, 1, 0, 1]),
            ("parent_restored".into(), "001".into(), [0, 1, 1, 1]),
        ]
    );
    let bad = source("c", "Int64", [CellValue::Float(1.0)]);
    assert_eq!(
        compare([(&p0, 0), (&c0, 0), (&p1, 0), (&bad, 0)]).err(),
        Some(3)
    );
    let approximate = source("c", "Float64", []);
    assert!(!compatible_types([
        (&p0, 0),
        (&c0, 0),
        (&p1, 0),
        (&approximate, 0)
    ]));
    let bad = source(
        "p",
        "UInt64",
        [CellValue::String("18446744073709551616".into())],
    );
    assert_eq!(
        compare([(&bad, 0), (&c0, 0), (&p1, 0), (&c1, 0)]).err(),
        Some(0)
    );
    let mut ragged = c1.clone();
    ragged.rows[0].clear();
    assert_eq!(
        compare([(&p0, 0), (&c0, 0), (&p1, 0), (&ragged, 0)]).err(),
        Some(3)
    );
}

#[test]
fn relationship_delta_reads_exact_excel_integer_ids_and_counts_null_separately() {
    use dbmaster::formats::{
        FormatReader,
        excel_reader::{ExcelReader, write_workbook},
    };

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("snapshots.xlsx");
    let cells = source(
        "id",
        "Float64",
        [
            CellValue::Float(42.0),
            CellValue::Float(999_999_999_999_999.0),
        ],
    );
    let mixed = source(
        "id",
        "Utf8",
        [CellValue::Float(42.0), CellValue::String("042".into())],
    );
    write_workbook(
        &path,
        &[
            ("customers".into(), &cells, None),
            ("mixed".into(), &mixed, None),
        ],
    )
    .unwrap();
    let after_parent = ExcelReader.read_file(&path).unwrap();
    assert_eq!(after_parent.format_name.as_deref(), Some("Excel"));
    assert_eq!(after_parent.get(0, 0), Some(&CellValue::Float(42.0)));
    let before_parent = strings("id", &[]);
    let child = source(
        "ref",
        "Utf8",
        [
            CellValue::String("42".into()),
            CellValue::String("042".into()),
            CellValue::String("999999999999999".into()),
            CellValue::Null,
            CellValue::String("  ".into()),
        ],
    );
    let report = compare([
        (&before_parent, 0),
        (&child, 0),
        (&after_parent, 0),
        (&child, 0),
    ])
    .ok()
    .unwrap();
    assert!(example_rows(&report).contains(&("parent_restored".into(), "42".into(), [0, 1, 1, 1])));
    assert!(example_rows(&report).contains(&(
        "parent_restored".into(),
        "999999999999999".into(),
        [0, 1, 1, 1]
    )));
    assert!(example_rows(&report).contains(&("still_orphan".into(), "042".into(), [0, 1, 0, 1])));
    assert_eq!(
        &report.table.rows[0][4..],
        &[
            CellValue::Int(0),
            CellValue::Int(1),
            CellValue::Int(0),
            CellValue::Int(1)
        ]
    );
    assert_eq!(report.table.rows[1][1].to_string(), "null_key_rows");
    assert_eq!(report.table.rows[1][5], CellValue::Int(1));
    let mixed = ExcelReader.read_table(&path, "mixed").unwrap();
    assert_eq!(mixed.columns[0].data_type, "Utf8");
    assert_eq!(mixed.get(0, 0), Some(&CellValue::Float(42.0)));
    let report = compare([(&before_parent, 0), (&child, 0), (&mixed, 0), (&child, 0)])
        .ok()
        .unwrap();
    assert!(example_rows(&report).contains(&("parent_restored".into(), "42".into(), [0, 1, 1, 1])));
    assert!(example_rows(&report).contains(&(
        "parent_restored".into(),
        "042".into(),
        [0, 1, 1, 1]
    )));
    for n in [42.25, 1_000_000_000_000_000.0, f64::NAN] {
        let mut bad = after_parent.clone();
        bad.rows[0][0] = CellValue::Float(n);
        assert_eq!(
            compare([(&before_parent, 0), (&child, 0), (&bad, 0), (&child, 0)]).err(),
            Some(2)
        );
    }
}

fn dialog_fixture() -> (OctaApp, ReferentialState) {
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.tabs.clear();
    for (name, values) in [
        ("before parent", &[] as &[&str]),
        ("before child", &["42"]),
        ("after parent", &["42"]),
        ("after child", &["42"]),
    ] {
        let mut tab = TabState::new(app.settings.default_search_mode);
        tab.table = strings("key", values);
        tab.custom_tab_label = Some(name.into());
        app.tabs.push(tab);
    }
    app.active_tab = 0;
    let mut state = ReferentialState::new(app.tabs[0].id);
    state.compare = true;
    state.picks = std::array::from_fn(|i| ReferentialPick {
        tab: Some(app.tabs[i].id),
        column: Some(("key".into(), "Utf8".into())),
    });
    (app, state)
}

#[test]
fn relationship_delta_preserves_bindings_and_refuses_incomplete_or_incompatible_tabs() {
    let (mut app, st) = dialog_fixture();
    app.tabs.swap(0, 2);
    assert_eq!(
        readiness(&app, &st).unwrap(),
        [(2, 0), (1, 0), (0, 0), (3, 0)]
    );
    app.tabs[0].table.total_rows = Some(2);
    assert_eq!(readiness(&app, &st).err(), Some("refint.scope"));
    assert!(execute(&mut app, &st).is_err());
    assert_eq!(app.tabs.len(), 4);
    app.tabs[0].table.total_rows = None;
    use dbmaster::db::pushdown::view::{ServerView, ViewFilter};
    app.tabs[0].server_view = Some(ServerView {
        filters: vec![ViewFilter::values("key", ["4".into()])],
        ..Default::default()
    });
    assert_eq!(readiness(&app, &st).err(), Some("refint.scope"));
    app.tabs[0].server_view = None;
    app.tabs[0].table.row_offset = 1;
    assert_eq!(readiness(&app, &st).err(), Some("refint.scope"));
    app.tabs[0].table.row_offset = 0;
    app.tabs[0].raw_content_modified = true;
    assert_eq!(readiness(&app, &st).err(), Some("refint.scope"));
    app.tabs[0].raw_content_modified = false;
    app.tabs[0].table.columns[0].data_type = "Float64".into();
    assert_eq!(readiness(&app, &st).err(), Some("refint.scope"));
    app.tabs[0].table.columns[0].data_type = "Utf8".into();
    let duplicate = app.tabs[1].table.columns[0].clone();
    app.tabs[0].table.columns.push(duplicate);
    assert_eq!(readiness(&app, &st).err(), Some("refint.scope"));
    app.tabs[0].table.columns.pop();
    app.tabs.remove(3);
    assert_eq!(readiness(&app, &st).err(), Some("refint.scope"));
}

#[test]
fn relationship_delta_keyboard_opens_detached_report_with_edits_but_leaves_inputs_alone() {
    let (mut app, st) = dialog_fixture();
    app.readonly_mode = true;
    app.tabs[2]
        .table
        .edits
        .insert((0, 0), CellValue::String(" 43 ".into()));
    app.referential_dialog = Some(st);
    let ctx = egui::Context::default();
    let frame = |app: &mut OctaApp, events| {
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |_| render_referential_dialog(app, &ctx));
        out.textures_delta.clear();
    };
    frame(&mut app, vec![]);
    let key = egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    };
    frame(&mut app, vec![key]);
    assert!(app.referential_dialog.is_none());
    assert_eq!(app.tabs.len(), 5);
    assert_eq!(app.active_tab, 4);
    assert_eq!(
        app.tabs[2].table.original_value(0, 0).unwrap().to_string(),
        "42"
    );
    assert_eq!(app.tabs[2].table.get(0, 0).unwrap().to_string(), " 43 ");
    let result = &app.tabs[4];
    assert!(result.table.source_path.is_none());
    assert!(
        result
            .table
            .rows
            .iter()
            .any(|r| r[1].to_string() == "still_orphan" && r[2].to_string() == "42")
    );
    let banner = result.parse_error_banner.as_deref().unwrap();
    for title in [
        "before parent",
        "before child",
        "after parent",
        "after child",
    ] {
        assert!(banner.contains(title), "{banner}");
    }
}
