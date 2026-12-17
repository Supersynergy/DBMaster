use super::super::{Choice, Filter, FilterKind, Operation};
use super::*;

fn text(value: &str) -> CellValue {
    CellValue::String(value.into())
}

fn table(columns: &[(&str, &str)], rows: Vec<Vec<CellValue>>) -> DataTable {
    DataTable {
        columns: columns
            .iter()
            .map(|(name, ty)| ColumnInfo {
                name: (*name).into(),
                data_type: (*ty).into(),
            })
            .collect(),
        rows,
        ..DataTable::empty()
    }
}

fn add(app: &mut OctaApp, destination: usize, name: &str, choice: Choice) {
    app.active_tab = destination;
    let tab = &mut app.tabs[destination];
    tab.new_col_name = name.into();
    // Insert at the front to test that visual column movement does not break
    // the fingerprints or the selected fields.
    tab.insert_col_at = Some(0);
    let mut draft = Draft {
        enabled: true,
        choice,
        ..Default::default()
    };
    draft.check(app, false).unwrap();
    assert!(draft.ready());
    draft.apply(app, false).unwrap();
}

fn fixture() -> OctaApp {
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.tabs.clear();
    let tables = [
        (
            "Firms",
            table(
                &[("firm", "Utf8")],
                vec![vec![text("F1")], vec![text("F2")]],
            ),
        ),
        (
            "Contacts",
            table(
                &[("firm", "Utf8"), ("contact", "Utf8"), ("state", "Utf8")],
                vec![
                    vec![text("F1"), text("P1"), text("open")],
                    vec![text("F1"), text("P2"), text("open")],
                    vec![text("F1"), text("P3"), text("closed")],
                    vec![text("F2"), text("P4"), text("open")],
                ],
            ),
        ),
        (
            "Scores",
            table(
                &[("id", "Utf8"), ("score", "Int64")],
                vec![
                    vec![text("P1"), CellValue::Int(3)],
                    vec![text("P2"), CellValue::Int(5)],
                    vec![text("P3"), CellValue::Int(19)],
                    vec![text("P4"), CellValue::Int(7)],
                ],
            ),
        ),
    ];
    for (name, table) in tables {
        let mut tab = TabState::new(app.settings.default_search_mode);
        tab.table = table;
        tab.custom_tab_label = Some(name.into());
        app.tabs.push(tab);
    }
    let scores = app.tabs[2].id.0;
    let contacts = app.tabs[1].id.0;
    add(
        &mut app,
        1,
        "lookup",
        Choice {
            reference: Some(scores),
            source_key: Some("contact".into()),
            reference_key: Some("id".into()),
            reference_value: Some("score".into()),
            ..Default::default()
        },
    );
    add(
        &mut app,
        0,
        "total",
        Choice {
            reference: Some(contacts),
            source_key: Some("firm".into()),
            reference_key: Some("firm".into()),
            reference_value: Some("lookup".into()),
            operation: Operation::Sum,
            filter: Filter {
                enabled: true,
                column: Some("state".into()),
                kind: FilterKind::Text,
                term: "open".into(),
            },
            ..Default::default()
        },
    );
    app
}

fn evidence<'a>(table: &'a DataTable, role: &str, source: &str) -> Vec<&'a [CellValue]> {
    table
        .rows
        .iter()
        .filter(|row| row[1].to_string() == role && row[2].to_string().starts_with(source))
        .map(Vec::as_slice)
        .collect()
}

fn findings(table: &DataTable, code: &str) -> usize {
    table
        .rows
        .iter()
        .filter(|r| r[6].to_string() == code)
        .count()
}

#[test]
fn lineage_traces_filtered_sum_through_three_tables_against_duckdb() {
    let mut app = fixture();
    app.readonly_mode = true;
    let out = report(&app, &app.tabs[0], "total", 0, false);
    assert!(
        out.detail.starts_with("Verified calculation"),
        "{}",
        out.detail
    );
    let root = evidence(&out.table, "formula_result", "Firms");
    assert_eq!(root.len(), 1);
    let conn = duckdb::Connection::open_in_memory().unwrap();
    let sql = r#"
        WITH contacts(firm, id, state) AS
            (VALUES ('F1','P1','open'), ('F1','P2','open'), ('F1','P3','closed'), ('F2','P4','open')),
        scores(id, score) AS (VALUES ('P1',3), ('P2',5), ('P3',19), ('P4',7))
        SELECT CAST(sum(score) AS BIGINT), string_agg(contacts.id, ',' ORDER BY contacts.id)
        FROM contacts JOIN scores USING (id) WHERE firm='F1' AND state='open'
    "#;
    let expected = conn
        .query_row(sql, [], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap();
    assert_eq!(root[0][5].to_string(), expected.0.to_string());
    let keys = evidence(&out.table, "reference_key", "Scores");
    assert_eq!(
        keys.iter()
            .map(|r| r[5].to_string())
            .collect::<Vec<_>>()
            .join(","),
        expected.1
    );
    assert_eq!(evidence(&out.table, "filter_excluded", "Contacts").len(), 1);
    assert_eq!(evidence(&out.table, "reference_value", "Scores").len(), 2);
    assert_eq!(evidence(&out.table, "formula_result", "Contacts").len(), 2);
    assert!(out.table.source_path.is_none());
}

#[test]
fn lineage_refuses_stale_inputs_even_if_total_matches_and_distinguishes_overrides() {
    let mut app = fixture();
    app.tabs[2].table.set(0, 1, CellValue::Int(4));
    app.tabs[2].table.set(1, 1, CellValue::Int(4));
    let out = report(&app, &app.tabs[0], "total", 0, false);
    assert_eq!(findings(&out.table, "input_snapshot_changed"), 2);
    assert!(evidence(&out.table, "reference_value", "Scores").is_empty());
    assert!(out.detail.starts_with("Path is incomplete"));
    app.tabs[0].table.set(0, 0, CellValue::Int(10));
    let out = report(&app, &app.tabs[0], "total", 0, false);
    assert_eq!(findings(&out.table, "output_overridden"), 1);
    assert_eq!(out.table.rows.len(), 1);
    app.tabs.remove(1);
    let out = report(&app, &app.tabs[0], "total", 0, false);
    assert_eq!(findings(&out.table, "binding_unavailable"), 1);
}

#[test]
fn lineage_grouped_count_distinguishes_passing_branches_and_rejected_rows() {
    use super::super::{aggregate::Logic, filter_groups::Rule};
    let mut app = fixture();
    let contacts = app.tabs[1].id.0;
    let condition = |column: &str, term: &str| {
        Rule::Condition(Filter {
            enabled: true,
            column: Some(column.into()),
            kind: FilterKind::Text,
            term: term.into(),
        })
    };
    add(
        &mut app,
        0,
        "grouped_count",
        Choice {
            reference: Some(contacts),
            source_key: Some("firm".into()),
            reference_key: Some("firm".into()),
            operation: Operation::Count,
            rules: Some(Rule::Group {
                logic: Logic::Any,
                children: vec![
                    condition("contact", "P1"),
                    Rule::Group {
                        logic: Logic::All,
                        children: vec![condition("state", "open"), condition("firm", "F1")],
                    },
                ],
            }),
            ..Default::default()
        },
    );
    let out = report(&app, &app.tabs[0], "grouped_count", 0, false);
    assert_eq!(
        evidence(&out.table, "formula_result", "Firms")[0][5].to_string(),
        "2"
    );
    assert_eq!(evidence(&out.table, "reference_key", "Contacts").len(), 2);
    assert_eq!(evidence(&out.table, "filter_included", "Contacts").len(), 5);
    assert_eq!(
        evidence(&out.table, "filter_not_in_passed_branch", "Contacts").len(),
        1
    );
    assert_eq!(evidence(&out.table, "filter_excluded", "Contacts").len(), 3);
}

#[test]
fn lineage_count_excludes_rejected_rows_and_lookup_keeps_duplicates_unselected() {
    let mut app = fixture();
    let contacts = app.tabs[1].id.0;
    add(
        &mut app,
        0,
        "count_open",
        Choice {
            reference: Some(contacts),
            source_key: Some("firm".into()),
            reference_key: Some("firm".into()),
            operation: Operation::Count,
            filter: Filter {
                enabled: true,
                column: Some("state".into()),
                kind: FilterKind::Text,
                term: "open".into(),
            },
            ..Default::default()
        },
    );
    let count = report(&app, &app.tabs[0], "count_open", 0, false);
    assert_eq!(
        evidence(&count.table, "formula_result", "Firms")[0][5].to_string(),
        "2"
    );
    assert_eq!(evidence(&count.table, "reference_key", "Contacts").len(), 2);
    assert_eq!(evidence(&count.table, "excluded_key", "Contacts").len(), 1);
    assert!(evidence(&count.table, "reference_value", "Contacts").is_empty());

    app.tabs[2]
        .table
        .rows
        .push(vec![text("P1"), CellValue::Int(11)]);
    let scores = app.tabs[2].id.0;
    add(
        &mut app,
        1,
        "second_lookup",
        Choice {
            reference: Some(scores),
            source_key: Some("contact".into()),
            reference_key: Some("id".into()),
            reference_value: Some("score".into()),
            leave_ambiguous_blank: true,
            ..Default::default()
        },
    );
    let dup = report(&app, &app.tabs[1], "second_lookup", 0, false);
    assert_eq!(findings(&dup.table, "ambiguous"), 1);
    assert_eq!(
        evidence(&dup.table, "duplicate_candidate", "Scores").len(),
        2
    );
    assert!(evidence(&dup.table, "reference_value", "Scores").is_empty());
}

#[test]
fn lineage_protects_rows_skipped_on_refresh_and_rejects_replaced_upstream_proof() {
    let mut app = fixture();
    app.tabs[1].related_recipes[0].generation += 1;
    let out = report(&app, &app.tabs[0], "total", 0, false);
    assert_eq!(findings(&out.table, "upstream_changed"), 2);
    assert!(evidence(&out.table, "reference_value", "Scores").is_empty());

    app.tabs[0].table.set(0, 0, CellValue::Int(20));
    app.tabs[1].table.set(3, 0, CellValue::Int(9));
    let mut draft = Draft::open_refresh(&app.tabs[0]).unwrap();
    draft.check(&app, false).unwrap();
    assert!(draft.ready());
    draft.apply(&mut app, false).unwrap();
    // Even when the user restores the old pair, this row did not take part
    // in the last confirmation and must not inherit its input proof.
    app.tabs[0].table.set(0, 0, CellValue::Int(8));
    let report0 = report(&app, &app.tabs[0], "total", 0, false);
    assert_eq!(findings(&report0.table, "not_refreshed"), 1);
    let report1 = report(&app, &app.tabs[0], "total", 1, false);
    assert_eq!(
        evidence(&report1.table, "formula_result", "Firms")[0][5].to_string(),
        "9"
    );
}

#[test]
fn lineage_proves_renamed_inputs_without_reapplying_unchanged_results() {
    let mut app = fixture();
    let before = report(&app, &app.tabs[0], "total", 0, false);
    assert_eq!(
        evidence(&before.table, "reference_value", "Scores").len(),
        2
    );

    app.tabs[2].table.rename_column(1, "reviewed_score".into());
    app.tabs[2].table.move_column(1, 0);
    let renamed = report(&app, &app.tabs[0], "total", 0, false);
    let rows = evidence(&renamed.table, "reference_value", "Scores");
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row[4].to_string() == "reviewed_score")
    );
    assert_eq!(findings(&renamed.table, "input_snapshot_changed"), 0);

    app.tabs[2].table.set(0, 0, CellValue::Int(123));
    let changed = report(&app, &app.tabs[0], "total", 0, false);
    assert_eq!(findings(&changed.table, "input_snapshot_changed"), 2);
    assert!(evidence(&changed.table, "reference_value", "Scores").is_empty());
}

#[test]
fn lineage_never_rebinds_a_recreated_input_with_equal_content() {
    let mut app = fixture();
    // A real column move is safe, unlike a delete followed by identical values.
    app.tabs[2].table.move_column(1, 0);
    let valid = report(&app, &app.tabs[0], "total", 0, false);
    assert_eq!(evidence(&valid.table, "reference_value", "Scores").len(), 2);
    app.tabs[2].table.delete_column(0);
    app.tabs[2]
        .table
        .insert_column(0, "score".into(), "Int64".into());
    for (row, value) in [3, 5, 19, 7].into_iter().enumerate() {
        app.tabs[2].table.set(row, 0, CellValue::Int(value));
    }
    let report = report(&app, &app.tabs[0], "total", 0, false);
    assert_eq!(findings(&report.table, "input_identity_changed"), 2);
    assert!(evidence(&report.table, "reference_value", "Scores").is_empty());
}

#[test]
fn lineage_history_pin_survives_unrelated_undo_but_not_undo_and_identical_recreation() {
    let mut app = fixture();
    let original = app.tabs[2].table.get(0, 1).unwrap().clone();
    app.tabs[2]
        .table
        .insert_column(2, "score copy".into(), "Int64".into());
    app.tabs[2].table.set(0, 2, original.clone());
    let scores = app.tabs[2].id.0;
    add(
        &mut app,
        1,
        "using_copy",
        Choice {
            reference: Some(scores),
            source_key: Some("contact".into()),
            reference_key: Some("id".into()),
            reference_value: Some("score copy".into()),
            ..Default::default()
        },
    );
    let valid = |app: &OctaApp| report(app, &app.tabs[1], "using_copy", 0, false);
    assert_eq!(
        evidence(&valid(&app).table, "reference_value", "Scores").len(),
        1
    );
    app.active_tab = 2;
    app.tabs[2].table.set(0, 1, CellValue::Int(123));
    app.do_undo();
    assert_eq!(
        evidence(&valid(&app).table, "reference_value", "Scores").len(),
        1
    );
    app.do_undo();
    app.do_undo();
    app.tabs[2]
        .table
        .insert_column(2, "score copy".into(), "Int64".into());
    app.tabs[2].table.set(0, 2, original);
    let stale = valid(&app);
    assert_eq!(findings(&stale.table, "input_identity_changed"), 1);
    assert!(evidence(&stale.table, "reference_value", "Scores").is_empty());
}

#[test]
fn lineage_refresh_does_not_certify_an_unchanged_sum_from_different_sources() {
    let mut app = fixture();
    // New input amounts are 4+4 instead of 3+5, but the prior value is 8.
    app.tabs[1].table.set(0, 0, CellValue::Int(4));
    app.tabs[1].table.set(1, 0, CellValue::Int(4));
    app.tabs[1].table.set(3, 0, CellValue::Int(9));
    let mut draft = Draft::open_refresh(&app.tabs[0]).unwrap();
    draft.check(&app, false).unwrap();
    assert!(draft.ready());
    draft.apply(&mut app, false).unwrap();
    let unchanged = report(&app, &app.tabs[0], "total", 0, false);
    assert_eq!(findings(&unchanged.table, "not_refreshed"), 1);
    assert!(evidence(&unchanged.table, "reference_value", "Contacts").is_empty());
    let changed = report(&app, &app.tabs[0], "total", 1, false);
    assert_eq!(
        evidence(&changed.table, "formula_result", "Firms")[0][5].to_string(),
        "9"
    );
    app.tabs[0].table.undo();
    let after_undo = report(&app, &app.tabs[0], "total", 0, false);
    assert_eq!(findings(&after_undo.table, "not_refreshed"), 1);
}

#[test]
fn lineage_refuses_server_filtered_inputs_and_marks_path_limits() {
    let mut app = fixture();
    use dbmaster::db::pushdown::view::{ServerView, ViewFilter};
    app.tabs[1].server_view = Some(ServerView {
        filters: vec![ViewFilter::values("state", ["open".into()])],
        ..Default::default()
    });
    let out = report(&app, &app.tabs[0], "total", 0, false);
    assert_eq!(findings(&out.table, "binding_unavailable"), 1);

    app.tabs[1].server_view = None;
    let source = &app.tabs[0];
    let mut walk = Walk {
        app: &app,
        de: false,
        rows: Vec::new(),
        verified: HashMap::new(),
        bindings: HashMap::new(),
        owners: HashMap::new(),
        path: HashSet::from([(source.related_recipes[0].lineage.id, 0)]),
        remaining: MAX_WORK,
        incomplete: false,
        bounded: false,
    };
    walk.formula(0, source, 0, "total");
    assert_eq!(walk.rows[0][6].to_string(), "cycle");
    walk.path.clear();
    walk.remaining = 1;
    walk.formula(0, source, 0, "total");
    assert!(walk.bounded);
    assert_eq!(walk.rows[1][6].to_string(), "limit");
}

#[test]
fn lineage_keyboard_opens_detached_report_in_read_only_mode() {
    use eframe::egui;
    use egui::accesskit::{Action, ActionRequest, TreeId};

    let mut app = fixture();
    app.tabs[0].table_state.selected_cell = Some((0, 0));
    app.readonly_mode = true;
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.open_related_refresh(&ctx);
    let frame = |app: &mut OctaApp, events| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 1000.0),
            )),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            super::super::super::render_add_column_dialog(app, ui.ctx())
        });
        out.textures_delta.clear();
        out
    };
    frame(&mut app, Vec::new());
    let out = frame(&mut app, Vec::new());
    let button = out
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find_map(|(id, item)| {
            (item.label() == Some(dbmaster::i18n::t("related_refresh.lineage").as_str())
                && item.supports_action(Action::Focus))
            .then_some(*id)
        })
        .unwrap();
    frame(
        &mut app,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: button,
            data: None,
        })],
    );
    frame(
        &mut app,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert_eq!(app.tabs.len(), 4);
    assert_eq!(app.active_tab, 3);
    assert!(!app.tabs[0].show_add_column_dialog);
    assert!(app.tabs[3].table.source_path.is_none());
    assert_eq!(
        evidence(&app.tabs[3].table, "reference_value", "Scores").len(),
        2
    );
    assert_eq!(app.tabs[0].table.get(0, 0).unwrap().to_string(), "8");
}
