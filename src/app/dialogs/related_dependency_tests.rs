use super::super::{Choice, Filter, FilterKind, Operation};
use super::*;
use dbmaster::data::{CellValue, ColumnInfo, DataTable};

fn text(s: &str) -> CellValue {
    CellValue::String(s.into())
}

fn workbook() -> OctaApp {
    let mut app = OctaApp::new(
        vec![],
        dbmaster::ui::settings::AppSettings::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let mode = app.settings.default_search_mode;
    app.tabs = (0..3)
        .map(|i| {
            let mut tab = TabState::new(mode);
            // Same titles and duplicated column names across tabs are not identities.
            tab.custom_tab_label = Some("Leads".into());
            tab.table = DataTable {
                columns: vec![
                    ColumnInfo {
                        name: "company_id".into(),
                        data_type: "Utf8".into(),
                    },
                    ColumnInfo {
                        name: "score".into(),
                        data_type: "Int64".into(),
                    },
                    ColumnInfo {
                        name: "state".into(),
                        data_type: "Utf8".into(),
                    },
                ],
                rows: vec![
                    vec![text("001"), CellValue::Int(i + 1), text("open")],
                    vec![text("002"), CellValue::Int(i + 2), text("open")],
                ],
                ..DataTable::empty()
            };
            tab
        })
        .collect();
    app
}

fn lookup(app: &mut OctaApp, to: usize, from: usize, name: &str, value: &str) -> Draft {
    app.active_tab = to;
    app.tabs[to].new_col_name = name.into();
    Draft {
        enabled: true,
        choice: Choice {
            reference: Some(app.tabs[from].id.0),
            source_key: Some("company_id".into()),
            reference_key: Some("company_id".into()),
            reference_value: Some(value.into()),
            ..Default::default()
        },
        ..Draft::default()
    }
}

fn install(app: &mut OctaApp, to: usize, from: usize, name: &str, value: &str) {
    let mut draft = lookup(app, to, from, name, value);
    draft.check(app, false).unwrap();
    draft.apply(app, false).unwrap();
}

#[test]
fn formula_dependencies_use_bound_tabs_status_and_filters_and_order_formulas_before_users() {
    let mut app = workbook();
    install(&mut app, 1, 2, "input result", "score");
    let mut draft = lookup(&mut app, 0, 1, "output", "input result");
    draft.choice.operation = Operation::Count;
    draft.choice.filter = Filter {
        enabled: true,
        column: Some("input result_status".into()),
        kind: FilterKind::Text,
        term: "value".into(),
    };
    draft.check(&app, false).unwrap();
    let graph = draft.graph_view.as_ref().unwrap();
    assert!(graph.refusal().is_none());
    let formula_order = graph
        .topology
        .order
        .iter()
        .filter_map(|&i| {
            matches!(graph.nodes[i].kind, Kind::Formula | Kind::Draft)
                .then_some(graph.nodes[i].field.as_str())
        })
        .collect::<Vec<_>>();
    assert_eq!(formula_order, ["input result", "output"]);
    let edge = graph
        .inputs
        .iter()
        .find(|edge| edge.role == "formula_deps.criterion")
        .unwrap();
    assert_eq!(edge.name, "input result_status");
    assert_eq!(graph.nodes[edge.producer].kind, Kind::Formula);
    assert!(
        graph.nodes[edge.producer]
            .tab
            .contains(&format!("#{}", app.tabs[1].id.0))
    );
    let other_tab = graph
        .inputs
        .iter()
        .find(|edge| edge.name == "score")
        .unwrap()
        .producer;
    assert!(
        graph.nodes[other_tab]
            .tab
            .contains(&format!("#{}", app.tabs[2].id.0))
    );
    assert_eq!(graph.inputs.iter().filter(|e| e.formula == 0).count(), 3);
    assert!(
        !graph
            .inputs
            .iter()
            .any(|e| e.formula == 0 && e.role == "formula_deps.reference_value")
    );
}

#[test]
fn formula_dependencies_refuse_a_draft_which_would_recreate_an_upstream_column_in_a_cycle() {
    let mut app = workbook();
    // A reads B.score. Removing B.score and proposing B.score := A.output
    // would complete the cycle if the missing name were silently rebound.
    install(&mut app, 0, 1, "output", "score");
    app.tabs[1].table.delete_column(1);
    let mut draft = lookup(&mut app, 1, 0, "score", "output");
    let undo = app.tabs[1].table.undo_stack.len();
    let error = draft.check(&app, false).unwrap_err();
    assert_eq!(error.to_string(), t("formula_deps.cycle"));
    let graph = draft.graph_view.as_ref().unwrap();
    assert_eq!(graph.topology.cycles.len(), 1);
    let members = graph.topology.cycles[0]
        .iter()
        .map(|&i| graph.nodes[i].field.as_str())
        .collect::<Vec<_>>();
    assert_eq!(members, ["score", "output"]);
    assert!(graph.topology.order.is_empty());
    assert!(
        graph
            .inputs
            .iter()
            .any(|e| graph.nodes[e.formula].field == "output"
                && e.producer == 0
                && e.column.is_none()
                && e.name == "score")
    );
    assert!(
        !graph.issues.is_empty(),
        "the planned input was never a certified physical column"
    );
    assert!(!draft.ready());
    assert!(draft.apply(&mut app, false).is_err());
    assert_eq!(app.tabs[1].table.undo_stack.len(), undo);
    assert!(!app.tabs[1].table.columns.iter().any(|c| c.name == "score"));
}

#[test]
fn formula_dependencies_never_call_an_alias_or_recreated_output_a_proven_leaf() {
    let mut app = workbook();
    install(&mut app, 1, 2, "result", "score");
    app.tabs[1].table.rename_column(3, "renamed".into());
    app.tabs[1].table.delete_column(4); // the remaining output is still a historical alias
    let mut draft = lookup(&mut app, 0, 1, "output", "renamed");
    assert!(draft.check(&app, false).is_err());
    let report = draft.graph_view.as_ref().unwrap();
    assert_eq!(report.refusal(), Some("formula_deps.unknown"));
    assert!(
        report
            .nodes
            .iter()
            .any(|n| n.field == "renamed" && n.kind == Kind::Unknown)
    );
    assert!(report.topology.cycles.is_empty());

    app.tabs[1]
        .table
        .insert_column(3, "result".into(), "Int64".into());
    let mut draft = lookup(&mut app, 0, 1, "output", "result");
    assert!(draft.check(&app, false).is_err());
}

#[test]
fn formula_dependencies_recheck_transitive_identity_before_using_an_unchanged_direct_preview() {
    let mut app = workbook();
    install(&mut app, 1, 2, "middle", "score");
    let mut draft = lookup(&mut app, 0, 1, "output", "middle");
    draft.check(&app, false).unwrap();
    assert!(draft.ready());
    let before = app.tabs[0].table.undo_stack.len();
    let upstream = &mut app.tabs[2].table;
    upstream.delete_column(1);
    upstream.insert_column(1, "score".into(), "Int64".into());
    upstream.set(0, 1, CellValue::Int(3));
    upstream.set(1, 1, CellValue::Int(4));
    let err = draft.apply(&mut app, false).unwrap_err();
    assert_eq!(err.to_string(), t("formula_deps.unknown"));
    assert_eq!(app.tabs[0].table.undo_stack.len(), before);
    assert!(!app.tabs[0].table.columns.iter().any(|c| c.name == "output"));
}

#[test]
fn formula_dependencies_refresh_sees_a_cycle_in_current_rebound_inputs() {
    let mut app = workbook();
    install(&mut app, 0, 1, "left result", "score");
    install(&mut app, 1, 0, "right result", "left result");
    // Simulate a saved/current recipe read being rebound by name in a
    // prior release while the recorded old physical field was different.
    app.tabs[0].related_recipes[0].spec.choice.reference_value = Some("right result".into());
    app.active_tab = 0;
    let mut draft = Draft::open_refresh(&app.tabs[0]).unwrap();
    let err = draft.check(&app, false).unwrap_err();
    assert_eq!(err.to_string(), t("formula_deps.cycle"));
    let graph = draft.graph_view.as_ref().unwrap();
    assert_eq!(graph.topology.cycles.len(), 1);
    let names = graph.topology.cycles[0]
        .iter()
        .map(|&i| graph.nodes[i].field.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, ["left result", "right result"]);
    assert!(
        graph
            .nodes
            .iter()
            .any(|n| n.field == "right result" && n.kind == Kind::Formula)
    );
}

#[test]
fn formula_dependencies_keyboard_opens_a_read_only_diagram() {
    use egui::accesskit::{Action, ActionRequest, TreeId};

    fn frame(app: &mut OctaApp, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 920.0),
                )),
                events,
                ..Default::default()
            },
            |ui| crate::app::dialogs::add_column::render_add_column_dialog(app, ui.ctx()),
        );
        out.textures_delta.clear();
        out
    }

    let mut app = workbook();
    install(&mut app, 0, 1, "output", "score");
    app.readonly_mode = true;
    let undo = app.tabs[0].table.undo_stack.len();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.open_related_refresh(&ctx);
    frame(&mut app, &ctx, vec![]);
    let settled = frame(&mut app, &ctx, vec![]);
    let name = t("formula_deps.inspect");
    let target = settled
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(name.as_str()) && n.supports_action(Action::Focus))
        .expect("focusable graph control")
        .0;
    let focused = frame(
        &mut app,
        &ctx,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: target,
            data: None,
        })],
    );
    assert_eq!(
        focused.platform_output.accesskit_update.unwrap().focus,
        target
    );
    let enter = |pressed| egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&mut app, &ctx, vec![enter(true)]);
    let opened = frame(&mut app, &ctx, vec![enter(false)]);
    let shown = opened
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Text(shape) if s.clip_rect.intersects(shape.visual_bounding_rect()) => {
                Some(shape.galley.text())
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    for label in ["formula_deps.title", "formula_deps.complete"] {
        let expected = t(label);
        assert!(
            shown.contains(&expected.as_str()),
            "missing {expected}: {shown:?}"
        );
    }
    assert_eq!(app.tabs.len(), 3);
    assert_eq!(app.tabs[0].table.undo_stack.len(), undo);
}

#[test]
fn formula_dependencies_refuse_identical_replacement_of_a_direct_raw_input_after_preview() {
    let mut app = workbook();
    let mut draft = lookup(&mut app, 0, 1, "output", "score");
    draft.check(&app, false).unwrap();
    let before = draft.graph_view.clone().unwrap();
    let data = &mut app.tabs[1].table;
    data.delete_column(1);
    data.insert_column(1, "score".into(), "Int64".into());
    data.set(0, 1, CellValue::Int(2));
    data.set(1, 1, CellValue::Int(3));
    draft.open_graph(&app, false);
    assert_eq!(
        *before,
        **draft.graph_view.as_ref().unwrap(),
        "the labels and graph shape match"
    );
    let err = draft.apply(&mut app, false).unwrap_err();
    assert_eq!(err.to_string(), t("formula_deps.changed"));
    assert_eq!(app.tabs[0].table.col_count(), 3);
}

#[test]
fn formula_dependencies_do_not_invent_a_cycle_through_an_incompatible_future_status() {
    let mut app = workbook();
    app.tabs[1].table.rename_column(1, "plan_status".into());
    install(&mut app, 0, 1, "output", "plan_status");
    app.tabs[1].table.delete_column(1);
    let mut draft = lookup(&mut app, 1, 0, "plan", "output");
    let error = draft.check(&app, false).unwrap_err();
    assert_eq!(error.to_string(), t("formula_deps.unknown"));
    assert!(
        draft
            .graph_view
            .as_ref()
            .unwrap()
            .topology
            .cycles
            .is_empty()
    );
}

#[test]
fn formula_dependencies_follow_other_exact_edges_when_one_branch_input_is_missing() {
    let mut app = workbook();
    install(&mut app, 1, 2, "middle", "score");
    install(&mut app, 0, 1, "start", "middle");
    app.tabs[1].table.delete_column(0); // A's reference key is missing but its read of B.middle is known.
    app.tabs[2].table.delete_column(1);
    let mut draft = lookup(&mut app, 2, 0, "score", "start");
    let error = draft.check(&app, false).unwrap_err();
    assert_eq!(error.to_string(), t("formula_deps.cycle"));
    let graph = draft.graph_view.as_ref().unwrap();
    let names = graph.topology.cycles[0]
        .iter()
        .map(|&i| graph.nodes[i].field.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, ["score", "start", "middle"]);
    assert!(!graph.issues.is_empty());
}
