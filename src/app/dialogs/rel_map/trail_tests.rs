use super::*;

fn s(value: &str) -> CellValue {
    CellValue::String(value.into())
}

fn fixture() -> (OctaApp, Draft) {
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.tabs.clear();
    let mut add = |title: &str, columns: &[&str], rows| {
        let mut tab = TabState::new(app.settings.default_search_mode);
        tab.custom_tab_label = Some(title.into());
        tab.table = DataTable {
            columns: columns
                .iter()
                .map(|name| Field {
                    name: (*name).into(),
                    data_type: "Utf8".into(),
                })
                .map(|field| ColumnInfo {
                    name: field.name,
                    data_type: field.data_type,
                })
                .collect(),
            rows,
            ..DataTable::empty()
        };
        app.tabs.push(tab);
    };
    add(
        "People",
        &["tenant", "employer"],
        vec![vec![s("A"), s("0007")]],
    );
    add(
        "Companies",
        &["tenant", "id", "office"],
        vec![
            vec![s("B"), s("0007"), s("NY")],
            vec![s("A"), s("0007"), s("BE")],
            vec![s("A"), s("0007"), s("HH")],
        ],
    );
    add(
        "Offices",
        &["tenant", "id", "city"],
        vec![
            vec![s("B"), s("BE"), s("Not the same Berlin")],
            vec![s("A"), s("BE"), s("Berlin")],
            vec![s("A"), s("HH"), s("Hamburg")],
        ],
    );
    app.active_tab = 0;
    app.tabs[0].table_state.selected_cell = Some((0, 0));
    let mut draft = Draft::from_selection(&app).unwrap();
    let pair = |i, a: usize, j, b: usize| {
        let tabs: &Vec<TabState> = &app.tabs;
        let left: &TabState = &tabs[i];
        let right: &TabState = &tabs[j];
        (
            Some(Field::new(&left.table.columns[a])),
            Some(Field::new(&right.table.columns[b])),
        )
    };
    draft.steps = vec![
        Step {
            target: Some(app.tabs[1].id),
            manual: vec![pair(0, 0, 1, 0), pair(0, 1, 1, 1)],
            declared: None,
        },
        Step {
            target: Some(app.tabs[2].id),
            manual: vec![pair(1, 0, 2, 0), pair(1, 2, 2, 1)],
            declared: None,
        },
    ];
    (app, draft)
}

#[test]
fn relationship_trail_matches_two_composite_hops_and_opens_chosen_original() {
    let (mut app, mut draft) = fixture();
    app.readonly_mode = true;
    draft.confirm(&app, None).unwrap();
    let snapshot = &draft.checked.as_ref().unwrap().snapshot;
    assert_eq!(snapshot.report.stages[0].paths, [vec![0, 1], vec![0, 2]]);
    assert_eq!(
        snapshot.report.stages[1].paths,
        [vec![0, 1, 1], vec![0, 2, 2]]
    );

    assert!(
        snapshot
            .witnesses
            .get(&(app.tabs[2].id, 1))
            .unwrap()
            .preview
            .contains("city=Berlin")
    );
    assert!(
        snapshot
            .witnesses
            .get(&(app.tabs[2].id, 2))
            .unwrap()
            .preview
            .contains("city=Hamburg")
    );
    let conn = duckdb::Connection::open_in_memory().unwrap();
    let sql = r#"
        WITH p(ord, t, employer) AS (VALUES (0, 'A', '0007')),
        c(ord, t, id, office) AS (VALUES (0, 'B', '0007', 'NY'), (1, 'A', '0007', 'BE'), (2, 'A', '0007', 'HH')),
        o(ord, t, id) AS (VALUES (0, 'B', 'BE'), (1, 'A', 'BE'), (2, 'A', 'HH'))
        SELECT p.ord, c.ord, o.ord FROM p JOIN c ON (p.t,p.employer)=(c.t,c.id)
          JOIN o ON (c.t,c.office)=(o.t,o.id) ORDER BY 1,2,3
    "#;
    let oracle = conn
        .prepare(sql)
        .unwrap()
        .query_map([], |row| {
            Ok((0..3)
                .map(|i| row.get::<_, i64>(i).unwrap() as usize)
                .collect::<Vec<_>>())
        })
        .unwrap()
        .collect::<duckdb::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(snapshot.report.stages[1].paths, oracle);

    let ids = (app.tabs[1].id, app.tabs[2].id);
    app.tabs.swap(1, 2);
    assert!(draft.perform(
        &mut app,
        None,
        Action::Jump {
            stage: 1,
            branch: 1
        }
    ));
    let opened = &app.tabs[app.active_tab];
    assert_eq!(opened.id, ids.1);
    assert_eq!(opened.table_state.selected_cell, Some((2, 0)));
    assert_eq!(opened.table.get(2, 2), Some(&s("Hamburg")));
    assert!(app.tabs.iter().all(|tab| tab.table.edits.is_empty()));
}

#[test]
fn relationship_trail_refuses_stale_row_witness_and_preserves_filters() {
    let (mut app, mut draft) = fixture();
    draft.confirm(&app, None).unwrap();
    app.tabs[2].table.set(1, 2, s("Changed display value"));
    let action = Action::Jump {
        stage: 1,
        branch: 0,
    };
    assert!(!draft.perform(&mut app, None, action));
    assert_eq!(
        draft.error.as_deref(),
        Some(t("relmap.trail_stale").as_str())
    );
    assert_eq!(app.active_tab, 0);
    draft.confirm(&app, None).unwrap();
    app.tabs[2].table.hidden_rows.insert(1);
    assert!(!draft.perform(&mut app, None, action));
    assert_eq!(
        draft.error.as_deref(),
        Some(t("relmap.trail_hidden").as_str())
    );
    assert_eq!(app.active_tab, 0);
    assert!(app.tabs[2].table.hidden_rows.contains(&1));
    app.tabs[2].table.hidden_rows.clear();
    assert!(draft.perform(&mut app, None, action));
    assert_eq!(app.active_tab, 2);
}

#[test]
fn relationship_trail_marks_missing_hops_and_refuses_partial_or_replaced_tabs() {
    let (mut app, mut draft) = fixture();
    app.tabs[2].table.rows.pop();
    draft.confirm(&app, None).unwrap();
    let stages = &draft.checked.as_ref().unwrap().snapshot.report.stages;
    assert_eq!(stages[1].paths, [vec![0, 1, 1]]);
    assert_eq!(stages[1].missing, 1);
    app.tabs[2].table.total_rows = Some(3);
    assert!(draft.confirm(&app, None).is_err());
    app.tabs[2].table.total_rows = None;
    use dbmaster::db::pushdown::view::{ServerView, ViewFilter};
    app.tabs[2].server_view = Some(ServerView {
        filters: vec![ViewFilter::values("tenant", ["A".into()])],
        ..Default::default()
    });
    assert!(draft.confirm(&app, None).is_err());
    app.tabs[2].server_view = None;
    draft.confirm(&app, None).unwrap();
    app.tabs[2].bg_loading_done = Arc::new(AtomicBool::new(true));
    assert!(!draft.perform(
        &mut app,
        None,
        Action::Jump {
            stage: 1,
            branch: 0
        }
    ));
    assert_eq!(app.active_tab, 0);
    app.tabs.remove(2);
    assert!(draft.confirm(&app, None).is_err());
}

#[test]
fn relationship_trail_binds_all_declared_pairs_to_the_exact_catalog() {
    let (mut app, mut draft) = fixture();
    for (i, (schema, table)) in [("crm.a", "people"), ("crm", "a.people"), ("crm", "offices")]
        .into_iter()
        .enumerate()
    {
        app.tabs[i].db_connector_tag = Some(crate::app::db_conn_cache::ConnectorTag(1));
        app.tabs[i].db_origin = Some(crate::app::state::DbOrigin {
            conn_id: "one".into(),
            catalog: Some("selected".into()),
            schema: schema.into(),
            table: table.into(),
            identity: None,
        });
    }
    let fk = |schema: &str, table: &str, child_column: &str, parent_column: &str| ForeignKey {
        child_schema: schema.into(),
        child_table: table.into(),
        child_column: child_column.into(),
        parent_schema: "crm".into(),
        parent_table: "a.people".into(),
        parent_column: parent_column.into(),
        constraint: "fk_people_employer".into(),
    };
    let colliding_label_but_wrong_table = fk("crm", "a.people", "not_a_column", "not_a_column");
    let keys = [
        fk("crm.a", "people", "tenant", "tenant"),
        fk("crm.a", "people", "employer", "id"),
        colliding_label_but_wrong_table,
    ];
    let scope = CatalogScope {
        connection: "one".into(),
        engine: dbmaster::db::DbEngine::Postgres,
        tag: crate::app::db_conn_cache::ConnectorTag(1),
        scan: 1,
        catalog: Some("selected".into()),
    };
    let meta = Metadata {
        scope: &scope,
        keys: &keys,
    };
    for engine in [
        dbmaster::db::DbEngine::DuckDb,
        dbmaster::db::DbEngine::Sqlite,
        dbmaster::db::DbEngine::Mssql,
    ] {
        let file_or_context = CatalogScope {
            engine,
            ..scope.clone()
        };
        assert!(
            Metadata {
                scope: &file_or_context,
                keys: &keys
            }
            .options(&app.tabs[0], &app.tabs[1])
            .is_empty()
        );
    }
    let key = Constraint {
        name: "fk_people_employer".into(),
        reverse: false,
    };
    let expected = vec![
        ("employer".into(), "id".into()),
        ("tenant".into(), "tenant".into()),
    ];
    assert_eq!(
        meta.options(&app.tabs[0], &app.tabs[1]).get(&key),
        Some(&expected)
    );
    let reversed = Constraint {
        name: key.name.clone(),
        reverse: true,
    };
    assert!(
        meta.options(&app.tabs[1], &app.tabs[0])
            .contains_key(&reversed)
    );
    // The manual alternative has no effect after choosing the declared relation.
    draft.steps[0].declared = Some(key);
    draft.steps[0].manual.clear();
    draft.confirm(&app, Some(meta)).unwrap();
    assert_eq!(
        draft.checked.as_ref().unwrap().snapshot.report.stages[1].matches,
        2
    );
    let incorrect = CatalogScope {
        connection: "same label, different connection".into(),
        engine: dbmaster::db::DbEngine::Postgres,
        tag: crate::app::db_conn_cache::ConnectorTag(1),
        scan: 1,
        catalog: Some("selected".into()),
    };
    assert!(
        draft
            .confirm(
                &app,
                Some(Metadata {
                    scope: &incorrect,
                    keys: &keys
                })
            )
            .is_err()
    );
    app.tabs[1].db_origin.as_mut().unwrap().catalog = Some("other".into());
    assert!(draft.confirm(&app, Some(meta)).is_err());
    app.tabs[1].db_origin.as_mut().unwrap().catalog = Some("selected".into());
    app.tabs[1].db_connector_tag = Some(crate::app::db_conn_cache::ConnectorTag(2));
    assert!(
        draft.confirm(&app, Some(meta)).is_err(),
        "a catalog from a different actual connection does not bind"
    );
    app.tabs[1].db_connector_tag = Some(crate::app::db_conn_cache::ConnectorTag(1));
    // A missing component can't turn the FK into a one-column relation.
    app.tabs[1].table.columns[0].name = "renamed tenant".into();
    assert!(draft.confirm(&app, Some(meta)).is_err());
}

#[test]
fn relationship_trail_keyboard_confirms_and_opens_one_branch_in_read_only_mode() {
    use egui::accesskit::{Action as A11y, ActionRequest, NodeId, TreeId};

    let (mut app, draft) = fixture();
    app.readonly_mode = true;
    app.open_rel_map_dialog();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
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
            super::super::render_rel_map_dialog(app, ui.ctx())
        });
        out.textures_delta.clear();
        out
    };
    let node = |out: &egui::FullOutput, name: &str| {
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
    let out = frame(&mut app, Vec::new());
    press(&mut app, node(&out, &t("relmap.trail")));
    assert!(app.rel_map_dialog.as_ref().unwrap().trail.is_some());
    app.rel_map_dialog.as_mut().unwrap().trail = Some(draft);
    let out = frame(&mut app, Vec::new());
    press(&mut app, node(&out, &t("relmap.trail_run")));
    assert_eq!(app.active_tab, 0);
    let out = frame(&mut app, Vec::new());
    press(
        &mut app,
        node(&out, &format!("{}: 1 -> 2 -> 2", t("relmap.trail_open"))),
    );
    assert_eq!(app.active_tab, 2);
    assert_eq!(app.tabs[2].table_state.selected_cell, Some((1, 0)));
    assert_eq!(app.tabs[2].table.get(1, 2), Some(&s("Berlin")));
}

#[test]
fn checked_manual_path_opens_the_tuple_map_by_keyboard_and_refuses_stale_export() {
    use egui::accesskit::{Action as AxAction, ActionRequest, Role, TreeId};

    let (mut app, mut draft) = fixture();
    let before: Vec<_> = app.tabs.iter().map(|tab| tab.table.rows.clone()).collect();
    assert!(draft.show_map(&app, None).is_err());
    draft.confirm(&app, None).unwrap();

    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let frame = |draft: &mut Draft, events| {
        let mut action = None;
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 800.0),
                )),
                events,
                ..Default::default()
            },
            |ui| action = draft.render(&app, None, ui),
        );
        out.textures_delta.clear();
        (out, action)
    };
    let (out, _) = frame(&mut draft, vec![]);
    let show = t("relmap_verified.show");
    let (id, _) = out
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| node.role() == Role::Button && node.label() == Some(&show))
        .expect("keyboard-accessible confirmed diagram");
    frame(
        &mut draft,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: AxAction::Focus,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
        })],
    );
    let (_, action) = frame(
        &mut draft,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(matches!(action, Some(Action::ShowMap)));
    assert!(
        !draft.perform(&mut app, None, action.unwrap()),
        "view is read-only and stays open"
    );
    assert!(draft.diagram_current(&app, None));
    let mut png_layout = None;
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        png_layout = Some(draft.diagram.as_ref().unwrap().layout(ui.visuals(), &ctx));
    });
    out.textures_delta.clear();
    let layout = png_layout.unwrap();
    assert_eq!(layout.edges.len(), 2);
    assert_eq!(layout.edges[0].label, "1. 1:n");
    assert_eq!(layout.edges[1].label, "2. 1:1");
    assert!(
        layout.edges[0]
            .tooltip
            .contains(&t("relmap_verified.manual"))
    );
    assert!(layout.edges[0].tooltip.contains("employer"));
    assert!(layout.edges[1].tooltip.contains("office"));
    assert!(dbmaster::data::rel_map_export::to_svg(&layout).contains("2. 1:1"));
    assert!(app.tabs.iter().all(|tab| tab.table.edits.is_empty()));
    assert_eq!(
        app.tabs
            .iter()
            .map(|t| t.table.rows.clone())
            .collect::<Vec<_>>(),
        before
    );

    app.tabs.swap(1, 2);
    assert!(
        draft.diagram_current(&app, None),
        "tab order is not a source identity"
    );
    app.tabs[2].table.set(1, 1, s("other key"));
    assert!(
        !draft.diagram_current(&app, None),
        "old numbers cannot remain exportable"
    );
    assert!(draft.show_map(&app, None).is_err());
    assert!(!draft.diagram_open());
}

#[test]
fn replacing_a_key_edit_without_undo_invalidates_the_visible_profile() {
    let (mut app, mut draft) = fixture();
    // Formula-group edits can replace values directly in this overlay,
    // leaving its length, the backing rows, and undo history unchanged.
    app.tabs[1].table.edits.insert((1, 1), s("0007"));
    draft.confirm(&app, None).unwrap();
    draft.show_map(&app, None).unwrap();
    assert!(draft.diagram_current(&app, None));
    let before = app.tabs[1].table.undo_stack.len();
    app.tabs[1].table.edits.insert((1, 1), s("different key"));
    assert_eq!(app.tabs[1].table.edits.len(), 1);
    assert_eq!(app.tabs[1].table.undo_stack.len(), before);
    assert!(!draft.diagram_current(&app, None));
    assert!(!draft.diagram.as_ref().unwrap().profiles_current(&app));
}

fn exception_fixture() -> (OctaApp, Draft) {
    let (mut app, mut draft) = fixture();
    app.tabs[0].table.rows.extend([
        vec![s("A"), s("9999")], // valid, but no partner
        vec![s("A"), CellValue::Null],
        vec![s("A"), CellValue::Float(1.0)],
        vec![s("A")], // missing structural cell, not a NULL
    ]);
    draft.confirm(&app, None).unwrap();
    draft.show_map(&app, None).unwrap();
    draft.inspect_unassigned(&app, None, 0).unwrap();
    (app, draft)
}

fn keyboard_exception_row(app: &OctaApp, draft: &mut Draft, number: usize) -> Action {
    use egui::accesskit::{Action as AxAction, ActionRequest, Role, TreeId};

    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let frame = |draft: &mut Draft, events| {
        let mut action = None;
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(910.0, 680.0),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                let (export, emitted) =
                    draft.render_diagram(app, None, ui, &mut super::super::RelMapExportFormat::Svg);
                assert!(export.is_none());
                action = emitted;
            },
        );
        out.textures_delta.clear();
        (out, action)
    };
    let (out, _) = frame(draft, vec![]);
    let row = t("relmap_unassigned.open").replace("{row}", &number.to_string());
    let (id, _) = out
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| node.role() == Role::Button && node.label() == Some(&row))
        .expect("keyboard action for the exact unmatched row");
    frame(
        draft,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: AxAction::Focus,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
        })],
    );
    let (_, action) = frame(
        draft,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    let action = action.expect("activating the original-row button");
    assert!(matches!(action, Action::JumpUnassigned(_)));

    action
}

#[test]
fn unassigned_rows_jump_by_keyboard_without_clearing_source_filters_or_columns() {
    let (mut app, mut draft) = exception_fixture();
    let before = app.tabs[0].table.rows.clone();
    app.active_tab = 2;
    app.tabs[0].search_text = "0007".into();
    app.tabs[0].filter_dirty = true;
    app.tabs[0].hidden_columns.insert(0);

    let action = keyboard_exception_row(&app, &mut draft, 2);
    assert!(!draft.perform(&mut app, None, action));
    assert_eq!(
        draft.error.as_deref(),
        Some(t("relmap.trail_hidden").as_str())
    );
    assert_eq!(app.active_tab, 2);
    assert_eq!(app.tabs[0].search_text, "0007");
    assert_eq!(app.tabs[0].hidden_columns, [0].into());
    app.tabs[0].search_text.clear(); // an explicit user filter change
    app.tabs[0].filter_dirty = true;
    assert!(draft.perform(&mut app, None, action));
    assert_eq!(app.active_tab, 0);
    assert_eq!(app.tabs[0].table_state.selected_cell, Some((1, 1)));
    assert_eq!(app.tabs[0].table.rows, before);
    assert_eq!(app.tabs[0].hidden_columns, [0].into());
    assert!(app.tabs[0].table.edits.is_empty());
}

#[test]
fn an_unassigned_row_changed_before_click_never_reuses_the_report_witness() {
    let (mut app, mut draft) = exception_fixture();
    app.active_tab = 2;
    // Keep the index, key category, tab identity and undo history. This
    // exercises the per-row proof independently of the shape/overlay gate.
    app.tabs[0].table.rows[1][1] = s("8888");
    assert!(draft.diagram_current(&app, None));
    let action = keyboard_exception_row(&app, &mut draft, 2);
    assert!(!draft.perform(&mut app, None, action));
    assert_eq!(
        draft.error.as_deref(),
        Some(t("relmap.trail_stale").as_str())
    );
    assert_eq!(app.active_tab, 2);
}

#[test]
fn diagnostic_witness_distinguishes_a_missing_cell_from_an_explicit_null() {
    let (mut app, _) = exception_fixture();
    let t = &mut app.tabs[0].table;
    let before = diagnostic_witness(t, 4, &mut 0).unwrap();
    assert!(row_fingerprint(t, 4, &mut 0).is_err());
    t.rows[4].push(CellValue::Null);
    assert_ne!(before, diagnostic_witness(t, 4, &mut 0).unwrap());
    assert!(row_fingerprint(t, 4, &mut 0).is_ok());
}
