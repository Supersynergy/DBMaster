use super::*;
use egui::accesskit::{Action, ActionRequest, Role, TreeId};

fn foreign_keys_from_sqlite() -> (tempfile::TempDir, RelMap, Vec<ForeignKey>, Vec<ColumnRow>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("relations.sqlite");
    let writer = rusqlite::Connection::open(&path).unwrap();
    writer
        .execute_batch(
            "CREATE TABLE accounts(tenant INTEGER, id INTEGER, PRIMARY KEY(tenant,id));
         CREATE TABLE orders(tenant INTEGER, billing INTEGER, shipping INTEGER,
              FOREIGN KEY(tenant,billing) REFERENCES accounts(tenant,id),
              FOREIGN KEY(tenant,shipping) REFERENCES accounts(tenant,id));
         CREATE TABLE tree(tenant INTEGER, id INTEGER, parent_tenant INTEGER, parent_id INTEGER,
              PRIMARY KEY(tenant,id),
              FOREIGN KEY(parent_tenant,parent_id) REFERENCES tree(tenant,id));",
        )
        .unwrap();
    drop(writer);
    let source = std::fs::read(&path).unwrap();
    let settings = dbmaster::db::DbConnection::file(
        "compound-map-test".into(),
        "fixture",
        dbmaster::db::DbEngine::Sqlite,
        path.to_str().unwrap(),
        false,
    );
    let mut conn = dbmaster::db::connect(&settings, None, None).unwrap();
    let (columns, keys) = scan_db(conn.as_mut(), None, &["main".into()]).unwrap();
    assert_eq!(keys.len(), 6);
    let map = build_db_map(&columns, &keys, None, 30).map;
    assert_eq!(map.edges.len(), 6); // Public map stays flat for per-column clients.
    drop(conn);
    assert_eq!(std::fs::read(path).unwrap(), source);
    (dir, map, keys, columns)
}

#[test]
fn sqlite_catalogue_displays_distinct_compound_constraints_once_each() {
    let (_fixture, mut map, mut keys, columns) = foreign_keys_from_sqlite();
    keys.push(keys[0].clone());
    map.edges.push(map.edges[0].clone()); // Duplicate catalog row, not another key part.
    let displayed = edges(&map, &keys);
    assert_eq!(displayed.len(), 3);
    assert!(
        displayed
            .iter()
            .all(|edge| edge.compound() && !edge.incomplete)
    );
    let orders: Vec<_> = displayed
        .iter()
        .filter(|edge| map.nodes[map.edges[edge.index].left_table].name == "main.orders")
        .collect();
    assert_eq!(orders.len(), 2);
    assert_ne!(
        map.edges[orders[0].index].constraint,
        map.edges[orders[1].index].constraint
    );
    let text: Vec<_> = orders
        .iter()
        .map(|edge| super::super::draw::display_tooltip(&map, edge))
        .collect();
    assert!(
        text.iter()
            .any(|label| label.contains("orders.billing") && !label.contains("orders.shipping"))
    );
    assert!(
        text.iter()
            .any(|label| label.contains("orders.shipping") && !label.contains("orders.billing"))
    );
    assert!(
        text.iter()
            .all(|label| label.contains("orders.tenant") && label.contains("accounts.id"))
    );
    assert_eq!(build_db_map(&columns, &keys, None, 30).map.edges.len(), 7);
}

#[test]
fn catalogue_fragments_and_inferred_edges_are_not_merged_as_composites() {
    let (_fixture, _, keys, mut columns) = foreign_keys_from_sqlite();
    columns.retain(|(schema, table, column)| {
        (schema.as_str(), table.as_str(), column.as_str()) != ("main", "accounts", "id")
    });
    let mut map = build_db_map(&columns, &keys, None, 30).map;
    let displayed = edges(&map, &keys);
    assert_eq!(displayed.iter().filter(|e| e.incomplete).count(), 2);
    assert_eq!(displayed.iter().filter(|e| e.compound()).count(), 1);
    let partial = displayed.iter().find(|e| e.incomplete).unwrap();
    assert!(!super::super::draw::display_tooltip(&map, partial).contains("accounts.id"));
    for edge in &mut map.edges {
        edge.constraint = None;
    }
    let inferred = edges(&map, &keys);
    assert_eq!(inferred.len(), map.edges.len());
    assert!(inferred.iter().all(|e| !e.compound() && !e.incomplete));
}

#[test]
fn relationship_inspection_and_export_have_the_same_named_tuple() {
    let (_fixture, mut map, keys, _) = foreign_keys_from_sqlite();
    for edge in &mut map.edges {
        // The numeric values belong to individual columns, even after Measure.
        edge.scored = true;
        edge.score = 0.99;
    }
    let displayed = edges(&map, &keys);
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.open_rel_map_dialog();
    let mut state = app.rel_map_dialog.take().unwrap();
    state.db_fks = keys;
    state.source = RelMapSource::Database;
    super::super::layout::apply_map(&mut state, map.clone());

    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let frame = |state: &mut RelMapState, events| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 900.0))),
                events,
                ..Default::default()
            },
            |ui| {
                assert!(super::super::draw_map(ui, &mut state.canvas, &map, &displayed).is_none());
            },
        );
        output.textures_delta.clear();
        output
    };
    let output = frame(&mut state, vec![]);
    let axis = output.platform_output.accesskit_update.unwrap();
    let mut billing = None;
    let mut shipping = None;
    for (id, node) in axis.nodes {
        if node.role() == Role::Button
            && let Some(label) = node.label()
        {
            if label.contains("main.orders.billing") {
                assert!(label.contains("main.orders.tenant"));
                assert!(label.contains("main.accounts.id"));
                assert!(!label.contains("main.orders.shipping") && !label.contains("0.99"));
                billing = Some(id);
            }
            if label.contains("main.orders.shipping") {
                shipping = Some(id);
            }
        }
    }
    let billing = billing.expect("compound keyboard target");
    assert_ne!(Some(billing), shipping);
    frame(
        &mut state,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: billing,
            data: None,
        })],
    );
    frame(
        &mut state,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    let selected = state
        .canvas
        .inspected_edge
        .expect("keyboard opens the exact constraint");
    let selected = displayed.iter().find(|e| e.index == selected).unwrap();
    assert!(super::super::draw::display_tooltip(&map, selected).contains("main.orders.billing"));

    let mut layout = None;
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        layout = Some(super::super::layout::build_layout(
            &state,
            &map,
            ui.visuals(),
            &ctx,
        ));
    });
    out.textures_delta.clear();
    let layout = layout.unwrap();
    assert_eq!(layout.edges.len(), 3);
    assert!(
        layout
            .edges
            .iter()
            .all(|edge| edge.label.starts_with("2x ") && !edge.label.contains("0.99"))
    );
    let self_key = layout
        .edges
        .iter()
        .find(|edge| edge.left_table == edge.right_table)
        .unwrap();
    assert_eq!(self_key.ax, self_key.bx);
    assert!(self_key.mx > self_key.ax && self_key.bent);
    let svg = dbmaster::data::rel_map_export::to_svg(&layout);
    assert_eq!(svg.matches("id=\"octa-edge-").count(), 3);
    assert!(svg.contains("main.orders.billing") && svg.contains("main.orders.shipping"));
    assert!(svg.contains("main.accounts.id") && svg.contains("width=\"132\""));
    let path = svg.find("id=\"octa-edge-0\"").unwrap();
    let node = svg.find("id=\"octa-node-0\"").unwrap();
    let chip = svg.find("id=\"octa-chip-0\"").unwrap();
    assert!(path < node && node < chip);
    let html = dbmaster::data::rel_map_export::to_html(&layout);
    assert!(html.contains("e.lt === e.rt || !leftFirst"));
    assert!(html.contains("Number(rect.getAttribute('width'))"));
}

#[test]
fn crossing_compound_links_keep_distinct_mouse_targets_and_export_positions() {
    let names = ["nw", "ne", "sw", "se"];
    let columns: Vec<ColumnRow> = names
        .into_iter()
        .flat_map(|table| {
            ["tenant", "id"]
                .into_iter()
                .map(move |col| ("main".into(), table.into(), col.into()))
        })
        .collect();
    let keys: Vec<ForeignKey> = [
        ("nw", "se", "fk_northwest_to_southeast"),
        ("ne", "sw", "fk_northeast_to_southwest"),
    ]
    .into_iter()
    .flat_map(|(left, right, name)| {
        ["tenant", "id"].into_iter().map(move |col| ForeignKey {
            child_schema: "main".into(),
            child_table: left.into(),
            child_column: col.into(),
            parent_schema: "main".into(),
            parent_table: right.into(),
            parent_column: col.into(),
            constraint: name.into(),
        })
    })
    .collect();
    let map = build_db_map(&columns, &keys, None, 30).map;
    let displayed = edges(&map, &keys);
    assert_eq!(displayed.len(), 2);

    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.open_rel_map_dialog();
    let mut state = app.rel_map_dialog.take().unwrap();
    state.db_fks = keys;
    state.source = RelMapSource::Database;
    super::super::layout::apply_map(&mut state, map.clone());
    let a = super::super::layout::edge_geometry(&state.canvas, &map, displayed[0].index)
        .unwrap()
        .2;
    let b = super::super::layout::edge_geometry(&state.canvas, &map, displayed[1].index)
        .unwrap()
        .2;
    assert_eq!(a, b, "the two raw straight lines cross");

    let ctx = egui::Context::default();
    let frame = |state: &mut RelMapState, events| {
        let mut positions = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 900.0))),
                events,
                ..Default::default()
            },
            |ui| {
                let origin = ui.next_widget_position().to_vec2();
                positions =
                    super::super::layout::place_edges(&ctx, &state.canvas, &map, &displayed)
                        .into_iter()
                        .map(|p| p.mid + origin)
                        .collect();
                super::super::draw_map(ui, &mut state.canvas, &map, &displayed);
            },
        );
        output.textures_delta.clear();
        positions
    };
    let positions = frame(&mut state, vec![]);
    assert!((positions[0].y - positions[1].y).abs() >= super::super::layout::CHIP_H);
    for (edge, pt) in displayed.iter().zip(positions) {
        let button = |pressed| egui::Event::PointerButton {
            pos: pt,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut state,
            vec![egui::Event::PointerMoved(pt), button(true)],
        );
        frame(&mut state, vec![button(false)]);
        assert_eq!(state.canvas.inspected_edge, Some(edge.index));
    }
    let mut layout = None;
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        layout = Some(super::super::layout::build_layout(
            &state,
            &map,
            ui.visuals(),
            &ctx,
        ));
    });
    out.textures_delta.clear();
    let layout = layout.unwrap();
    assert_eq!(layout.edges.len(), 2);
    assert!((layout.edges[0].my - layout.edges[1].my).abs() >= super::super::layout::CHIP_H);
}
