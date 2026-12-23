use super::*;

fn text(value: &str) -> CellValue {
    CellValue::String(value.into())
}

fn fixture() -> (OctaApp, Draft, Vec<Step>) {
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.tabs.clear();
    let mut add = |title: &str, columns: &[(&str, &str)], rows| {
        let mut tab = TabState::new(app.settings.default_search_mode);
        tab.custom_tab_label = Some(title.into());
        tab.table = DataTable {
            columns: columns
                .iter()
                .map(|(name, ty)| ColumnInfo {
                    name: (*name).into(),
                    data_type: (*ty).into(),
                })
                .collect(),
            rows,
            ..DataTable::empty()
        };
        app.tabs.push(tab);
    };
    add(
        "Companies",
        &[("department", "Utf8"), ("contract", "Utf8")],
        vec![vec![text("D"), text("C")]],
    );
    add(
        "Departments",
        &[("id", "Utf8"), ("office", "Utf8")],
        vec![
            vec![text("D"), text("BE")],
            vec![text("D"), text("HH")],
            vec![text("D"), text("BE")],
            vec![text("d"), text("MU")],
        ],
    );
    add(
        "Contracts",
        &[("id", "Utf8"), ("office", "Utf8")],
        vec![vec![text("C"), text("BE")], vec![text("C"), text("MU")]],
    );
    add(
        "Locations",
        &[
            ("id", "Utf8"),
            ("city", "Utf8"),
            ("amount", "Decimal128(20,2)"),
        ],
        vec![
            vec![text("BE"), text("Berlin"), text("9007199254740993.17")],
            vec![text("HH"), text("Hamburg"), text("0.23")],
            vec![text("MU"), text("Munich"), text("0.77")],
            vec![text("Z"), text("Berlin"), text("0.17")],
        ],
    );
    app.active_tab = 0;
    app.tabs[0].table_state.selected_cell = Some((0, 0));
    let mut draft = Draft::from_selection(&app).unwrap();
    let step = |from: usize, left: usize, target: usize, right: usize| Step {
        target: Some(app.tabs[target].id),
        manual: vec![(
            Some(Field::new(&app.tabs[from].table.columns[left])),
            Some(Field::new(&app.tabs[target].table.columns[right])),
        )],
        declared: None,
    };
    draft.steps = vec![step(0, 0, 1, 0), step(1, 1, 3, 0)];
    let b = vec![step(0, 1, 2, 0), step(2, 1, 3, 0)];
    (app, draft, b)
}

fn prepare(app: &OctaApp, draft: &mut Draft, b: Vec<Step>) -> State {
    let mut state = State::default();
    state.perform(draft, app, None, Action::PinA).unwrap();
    draft.steps = b;
    state.perform(draft, app, None, Action::Compare).unwrap();
    state
}

fn independent() -> duckdb::Connection {
    let conn = duckdb::Connection::open_in_memory().unwrap();
    conn.execute_batch(
        r#"
        CREATE TABLE companies(department VARCHAR, contract VARCHAR);
        INSERT INTO companies VALUES ('D','C');
        CREATE TABLE departments(id VARCHAR, office VARCHAR);
        INSERT INTO departments VALUES ('D','BE'), ('D','HH'), ('D','BE'), ('d','MU');
        CREATE TABLE contracts(id VARCHAR, office VARCHAR);
        INSERT INTO contracts VALUES ('C','BE'), ('C','MU');
        CREATE TABLE locations(ord BIGINT, id VARCHAR, city VARCHAR, amount DECIMAL(20,2));
        INSERT INTO locations VALUES (0,'BE','Berlin',9007199254740993.17),
                                     (1,'HH','Hamburg',0.23), (2,'MU','Munich',0.77),
                                     (3,'Z','Berlin',0.17);
        CREATE VIEW paths_a AS SELECT o.ord, o.amount FROM companies c
          JOIN departments d ON c.department = d.id JOIN locations o ON d.office = o.id;
        CREATE VIEW paths_b AS SELECT o.ord, o.amount FROM companies c
          JOIN contracts d ON c.contract = d.id JOIN locations o ON d.office = o.id;
    "#,
    )
    .unwrap();
    conn
}

#[test]
fn relationship_path_compare_classifies_terminal_rows_and_keeps_multiplicity() {
    let (app, mut draft, b) = fixture();
    let state = prepare(&app, &mut draft, b);
    let review = state.review.as_ref().unwrap();
    let rows = &review.result.rows;
    let conn = independent();
    let expected = conn
        .prepare(
            r#"
        WITH a AS (SELECT ord, count(*) n FROM paths_a GROUP BY ord),
             b AS (SELECT ord, count(*) n FROM paths_b GROUP BY ord)
        SELECT coalesce(a.ord, b.ord), a.n, b.n
          FROM a FULL OUTER JOIN b USING (ord) ORDER BY 1
    "#,
        )
        .unwrap()
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)? as usize,
                row.get::<_, Option<i64>>(1)?.map(|v| v as usize),
                row.get::<_, Option<i64>>(2)?.map(|v| v as usize),
            ))
        })
        .unwrap()
        .collect::<duckdb::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| (r.row, r.in_a, r.in_b))
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(
        rows.iter().map(|r| r.finding).collect::<Vec<_>>(),
        [Finding::Both, Finding::OnlyA, Finding::OnlyB]
    );
    assert!(rows[0].preview.contains("city=Berlin"));
    assert!(state.base.as_ref().unwrap().detail[0].contains("department = id"));
    assert!(review.b.as_ref().unwrap().detail[0].contains("contract = id"));
    assert!(state.selected.is_none());
}

#[test]
fn relationship_path_compare_requires_explicit_choice_and_sums_distinct_rows_exactly() {
    let (mut app, mut draft, b) = fixture();
    app.readonly_mode = true;
    let original = app
        .tabs
        .iter()
        .map(|tab| tab.table.rows.clone())
        .collect::<Vec<_>>();
    let mut state = prepare(&app, &mut draft, b);
    let independently = independent();
    assert!(
        state
            .perform(&mut draft, &app, None, Action::Calculate)
            .is_err()
    );
    for (side, view) in [(Side::A, "paths_a"), (Side::B, "paths_b")] {
        state
            .perform(&mut draft, &app, None, Action::Choose(side))
            .unwrap();
        state.operation = Operation::PathCount;
        state
            .perform(&mut draft, &app, None, Action::Calculate)
            .unwrap();
        let paths: i64 = independently
            .query_row(&format!("SELECT count(*) FROM {view}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            state.calculation.as_ref().unwrap().value,
            CellValue::Int(paths)
        );
        state.operation = Operation::TargetCount;
        let distinct: i64 = independently
            .query_row(
                &format!("SELECT count(DISTINCT ord) FROM {view}"),
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            state.evaluate(&draft, &app, None).unwrap().value,
            CellValue::Int(distinct)
        );
        state.operation = Operation::Sum;
        state.field = Some(Field::new(&app.tabs[3].table.columns[2]));
        let expected: String = independently.query_row(
            &format!("SELECT CAST(sum(amount) AS VARCHAR) FROM (SELECT DISTINCT ord, amount FROM {view})"),
            [], |r| r.get(0)).unwrap();
        let calc = state.evaluate(&draft, &app, None).unwrap();
        // A decimal display may omit insignificant zeroes, never significant
        // digits. The expected number still comes verbatim from DuckDB.
        let expected = if expected.contains('.') {
            expected.trim_end_matches('0').trim_end_matches('.')
        } else {
            expected.as_str()
        };
        assert_eq!(calc.value.to_string(), expected);
        assert!(
            matches!(calc.value, CellValue::String(_)),
            "no Float rounding at this precision"
        );
        assert_eq!(calc.status, "value");
        assert_eq!(calc.side, side);
    }
    for (tab, expected) in app.tabs.iter().zip(original) {
        assert_eq!(tab.table.rows, expected);
        assert!(tab.table.edits.is_empty());
    }
}

#[test]
fn relationship_path_compare_limited_or_partial_side_cannot_prove_absence_or_be_used() {
    let (mut app, mut draft, b) = fixture();
    app.tabs[2]
        .table
        .rows
        .extend((0..130).map(|_| vec![text("C"), text("BE")]));
    let mut state = prepare(&app, &mut draft, b.clone());
    let review = state.review.as_ref().unwrap();
    let b_result = &review.b.as_ref().unwrap().checked.snapshot.report;
    assert!(b_result.capped && b_result.stages.len() == 1);
    assert!(
        review
            .result
            .rows
            .iter()
            .all(|r| r.finding == Finding::BUnverified && r.in_b.is_none())
    );
    assert!(
        state
            .perform(&mut draft, &app, None, Action::Choose(Side::B))
            .is_err()
    );
    assert!(state.selected.is_none());
    state
        .perform(&mut draft, &app, None, Action::Choose(Side::A))
        .unwrap();
    assert_eq!(
        state.evaluate(&draft, &app, None).unwrap().value,
        CellValue::Int(2)
    );

    app.tabs[2].table.total_rows = Some(200);
    state
        .perform(&mut draft, &app, None, Action::Compare)
        .unwrap();
    let review = state.review.as_ref().unwrap();
    assert!(review.b.is_err());
    assert_eq!(review.result.rows.len(), 2);
    assert!(
        review
            .result
            .rows
            .iter()
            .all(|r| r.finding == Finding::BUnverified)
    );
    assert!(
        state
            .perform(&mut draft, &app, None, Action::Calculate)
            .is_err()
    );
}

#[test]
fn relationship_path_compare_refuses_equal_looking_rows_across_different_tabs() {
    let (mut app, mut draft, mut b) = fixture();
    let mut twin = TabState::new(app.settings.default_search_mode);
    twin.custom_tab_label = Some("Locations".into());
    twin.table = app.tabs[3].table.clone();
    b.last_mut().unwrap().target = Some(twin.id);
    app.tabs.push(twin);
    let state = prepare(&app, &mut draft, b);
    let review = state.review.as_ref().unwrap();
    assert!(review.result.different_tabs);
    assert!(review.result.rows.is_empty());
}

#[test]
fn relationship_path_compare_invalidates_acknowledgement_after_edits_or_key_changes() {
    let (mut app, mut draft, b) = fixture();
    let mut state = prepare(&app, &mut draft, b.clone());
    state
        .perform(&mut draft, &app, None, Action::Choose(Side::B))
        .unwrap();
    app.tabs[3].table.set(0, 2, text("9007199254740993.18"));
    assert!(
        state
            .perform(&mut draft, &app, None, Action::Calculate)
            .is_err()
    );
    assert!(state.calculation.is_none());

    state
        .perform(&mut draft, &app, None, Action::Compare)
        .unwrap();
    let review = state.review.as_ref().unwrap();
    assert!(review.a_error.is_some());
    assert!(
        review
            .result
            .rows
            .iter()
            .all(|r| r.finding == Finding::AUnverified)
    );
    state
        .perform(&mut draft, &app, None, Action::Choose(Side::B))
        .unwrap();
    draft.steps[1].manual[0].0 = Some(Field::new(&app.tabs[2].table.columns[0]));
    assert!(
        state
            .perform(&mut draft, &app, None, Action::Calculate)
            .is_err()
    );
    assert!(state.calculation.is_none());
}

#[test]
fn relationship_path_compare_never_reuses_a_previous_catalog_scan() {
    use crate::app::{db_conn_cache::ConnectorTag, state::DbOrigin};
    use dbmaster::db::DbEngine;
    let (mut app, mut draft, b) = fixture();
    for (i, table) in ["companies", "departments"].into_iter().enumerate() {
        app.tabs[i].db_origin = Some(DbOrigin {
            conn_id: "c".into(),
            schema: "public".into(),
            table: table.into(),
            catalog: None,
            identity: None,
        });
        app.tabs[i].db_connector_tag = Some(ConnectorTag(4));
    }
    let keys = [crate::app::dialogs::rel_map::ForeignKey {
        child_schema: "public".into(),
        child_table: "companies".into(),
        child_column: "department".into(),
        parent_schema: "public".into(),
        parent_table: "departments".into(),
        parent_column: "id".into(),
        constraint: "fk_dep".into(),
    }];
    let first = CatalogScope {
        connection: "c".into(),
        engine: DbEngine::Postgres,
        tag: ConnectorTag(4),
        scan: 8,
        catalog: None,
    };
    let meta = Metadata {
        scope: &first,
        keys: &keys,
    };
    draft.steps[0].declared = Some(Constraint {
        name: "fk_dep".into(),
        reverse: false,
    });
    let mut state = State::default();
    state
        .perform(&mut draft, &app, Some(meta), Action::PinA)
        .unwrap();
    draft.steps = b;
    state
        .perform(&mut draft, &app, Some(meta), Action::Compare)
        .unwrap();
    state
        .perform(&mut draft, &app, Some(meta), Action::Choose(Side::A))
        .unwrap();
    let later = CatalogScope {
        scan: 9,
        ..first.clone()
    };
    let later = Metadata {
        scope: &later,
        keys: &keys,
    };
    assert!(
        !state
            .base
            .as_ref()
            .unwrap()
            .current(&draft, &app, Some(later))
    );
    assert!(
        state
            .perform(&mut draft, &app, Some(later), Action::Calculate)
            .is_err()
    );
    state
        .perform(&mut draft, &app, Some(later), Action::Compare)
        .unwrap();
    let review = state.review.as_ref().unwrap();
    assert!(review.a_error.is_some() && review.b.is_ok());
    assert!(
        review
            .result
            .rows
            .iter()
            .all(|r| r.finding == Finding::AUnverified)
    );
}

#[test]
fn relationship_path_compare_keyboard_chooses_and_calculates_without_edits() {
    use egui::accesskit::{Action as A11y, ActionRequest, NodeId, TreeId};

    let (mut app, draft, b) = fixture();
    app.readonly_mode = true;
    app.open_rel_map_dialog();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.rel_map_dialog.as_mut().unwrap().trail = Some(draft);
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
            super::super::super::render_rel_map_dialog(app, ui.ctx())
        });
        out.textures_delta.clear();
        out
    };
    let locate = |out: &egui::FullOutput, name: &str| {
        out.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(id, item)| {
                (item.label() == Some(name) && item.supports_action(A11y::Focus)).then_some(*id)
            })
            .unwrap_or_else(|| panic!("focusable {name:?}"))
    };
    let press = |app: &mut OctaApp, button: NodeId| {
        frame(
            app,
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: A11y::Focus,
                target_tree: TreeId::ROOT,
                target_node: button,
                data: None,
            })],
        );
        for pressed in [true, false] {
            frame(
                app,
                vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
    };
    frame(&mut app, Vec::new());
    let initial = frame(&mut app, Vec::new());
    press(&mut app, locate(&initial, &t("relmap.trail_pin_a")));
    assert!(
        app.rel_map_dialog
            .as_ref()
            .unwrap()
            .trail
            .as_ref()
            .unwrap()
            .comparison
            .has_base()
    );
    app.rel_map_dialog
        .as_mut()
        .unwrap()
        .trail
        .as_mut()
        .unwrap()
        .steps = b;
    let with_b = frame(&mut app, Vec::new());
    press(&mut app, locate(&with_b, &t("relmap.trail_compare")));
    assert!(
        app.rel_map_dialog
            .as_ref()
            .unwrap()
            .trail
            .as_ref()
            .unwrap()
            .comparison
            .selected
            .is_none()
    );

    let compared = frame(&mut app, Vec::new());
    press(
        &mut app,
        locate(&compared, &t("relmap.trail_choose").replace("{side}", "A")),
    );
    let chosen = frame(&mut app, Vec::new());
    press(&mut app, locate(&chosen, &t("relmap.trail_calculate")));
    let state = &app
        .rel_map_dialog
        .as_ref()
        .unwrap()
        .trail
        .as_ref()
        .unwrap()
        .comparison;
    assert_eq!(state.calculation.as_ref().unwrap().value, CellValue::Int(2));
    assert_eq!(state.calculation.as_ref().unwrap().side, Side::A);
    assert_eq!(app.tabs.len(), 4);
    assert!(app.tabs.iter().all(|tab| tab.table.edits.is_empty()));
}
