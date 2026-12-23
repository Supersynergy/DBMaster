use super::*;
use egui::accesskit::{Action, ActionRequest, Node, NodeId, Role, TreeId, TreeUpdate};
use dbmaster::data::{CellValue, ColumnInfo};
use dbmaster::ui::settings::{AppSettings, IconVariant};

fn app() -> OctaApp {
    let mut app = OctaApp::new(vec![], AppSettings::default(), IconVariant::Rose);
    let tab = &mut app.tabs[0];
    tab.show_conditional_format = true;
    tab.filtered_rows = vec![2, 0];
    tab.table = DataTable {
        columns: vec![ColumnInfo {
            name: "Bearbeitungsstatus der Rechnung".into(),
            data_type: "Utf8".into(),
        }],
        rows: ["Overdue", "Overdue", "Paid"]
            .map(|s| vec![CellValue::String(s.into())])
            .into(),
        ..DataTable::empty()
    };
    tab.conditional_format_rules = vec![CondRule {
        column: Some(0),
        value: "Overdue".into(),
        ..CondRule::new()
    }];
    app
}

fn frame(app: &mut OctaApp, ctx: &egui::Context, events: Vec<egui::Event>) -> TreeUpdate {
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(520.0, 610.0),
            )),
            events,
            ..Default::default()
        },
        |ui| render_conditional_format_dialog(app, ui.ctx()),
    );
    output.textures_delta.clear();
    output
        .platform_output
        .accesskit_update
        .expect("accessibility tree")
}

fn settled_control(
    app: &mut OctaApp,
    ctx: &egui::Context,
    role: Role,
    label: &str,
) -> (NodeId, Node) {
    // Egui's initial window sizing pass disables the controls. Subsequent
    // updates are deltas; keep the last observed state of this node.
    ctx.global_style_mut(|style| style.animation_time = 0.0);
    let mut last = None;
    for _ in 0..4 {
        let update = frame(app, ctx, vec![]);
        if let Some((id, node)) = update
            .nodes
            .into_iter()
            .find(|(_, node)| node.role() == role && node.label().or(node.value()) == Some(label))
        {
            last = Some((id, node));
        }
    }
    last.expect("named control after window layout")
}

fn focus(node: NodeId) -> egui::Event {
    egui::Event::AccessKitActionRequest(ActionRequest {
        action: Action::Focus,
        target_tree: TreeId::ROOT,
        target_node: node,
        data: None,
    })
}

fn press_space() -> egui::Event {
    egui::Event::Key {
        key: egui::Key::Space,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

#[test]
fn keyboard_enables_entire_row_and_announces_the_filtered_sample_without_editing() {
    let mut app = app();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let (id, node) = settled_control(&mut app, &ctx, Role::CheckBox, &t("dialog.cnf_whole_row"));
    assert!(!node.is_disabled());
    assert!(!app.tabs[0].conditional_format_rules[0].whole_row);

    let after = frame(&mut app, &ctx, vec![focus(id)]);
    assert_eq!(after.focus, id);
    let update = frame(&mut app, &ctx, vec![press_space()]);
    let expected = t("dialog.cnf_row_preview")
        .replace("{matched}", "1")
        .replace("{checked}", "2");
    assert!(
        update
            .nodes
            .iter()
            .any(|(_, node)| node.label().or(node.value()) == Some(&expected)),
        "scope changed without an accessible filtered-sample preview: {update:?}"
    );
    let tab = &app.tabs[0];
    assert!(tab.conditional_format_rules[0].whole_row);
    assert!(tab.table.edits.is_empty());
    assert!(tab.table.marks.is_empty());
}

#[test]
fn scope_stays_present_but_is_disabled_without_a_specific_column() {
    let mut app = app();
    app.tabs[0].conditional_format_rules[0].column = None;
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let (id, node) = settled_control(&mut app, &ctx, Role::CheckBox, &t("dialog.cnf_whole_row"));
    assert!(node.is_disabled());
    frame(&mut app, &ctx, vec![focus(id), press_space()]);
    assert!(!app.tabs[0].conditional_format_rules[0].whole_row);
}

#[test]
fn sample_uses_visible_order_and_stops_after_one_hundred_rows() {
    let mut app = app();
    let tab = &mut app.tabs[0];
    let r = &mut tab.conditional_format_rules[0];
    r.whole_row = true;
    tab.table.rows = (0..105)
        .map(|i| {
            vec![CellValue::String(if i < 5 {
                "Overdue".into()
            } else {
                "Paid".into()
            })]
        })
        .collect();
    let filtered = (0..105).rev().collect::<Vec<_>>();
    assert_eq!(row_preview(r, &tab.table, &filtered), (0, 100));
    let filtered = (0..105).collect::<Vec<_>>();
    assert_eq!(row_preview(r, &tab.table, &filtered), (5, 100));
    assert_eq!(row_preview(r, &tab.table, &[]), (0, 0));
}

#[test]
fn keyboard_adds_a_condition_pauses_the_rule_and_can_remove_it_again() {
    let mut app = app();
    app.tabs[0].conditional_format_rules[0].whole_row = true;
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let add = t("ccol.add_condition");
    let (add_id, node) = settled_control(&mut app, &ctx, Role::Button, &add);
    assert!(!node.is_disabled());
    assert_eq!(frame(&mut app, &ctx, vec![focus(add_id)]).focus, add_id);
    let update = frame(&mut app, &ctx, vec![press_space()]);
    let paused = t("dialog.cnf_incomplete");
    assert!(
        update
            .nodes
            .iter()
            .any(|(_, node)| { node.label().or(node.value()) == Some(&paused) }),
        "an unfinished condition needs a visible paused status: {update:?}"
    );
    let rule = &app.tabs[0].conditional_format_rules[0];
    assert_eq!(rule.additional_conditions.len(), 1);
    assert!(rule.require_all);
    assert!(!matches_row(rule, &app.tabs[0].table, 0));

    let remove = t("ccol.remove_condition_hint");
    let (id, node) = update
        .nodes
        .iter()
        .find(|(_, node)| node.role() == Role::Button && node.label() == Some(&remove))
        .expect("named remove button beside the new condition");
    assert!(!node.is_disabled());
    assert_eq!(frame(&mut app, &ctx, vec![focus(*id)]).focus, *id);
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    let rule = &app.tabs[0].conditional_format_rules[0];
    assert!(rule.additional_conditions.is_empty());
    assert!(matches_row(rule, &app.tabs[0].table, 0));
    assert!(app.tabs[0].table.edits.is_empty());
    let update = frame(&mut app, &ctx, vec![]);
    let expected = t("dialog.cnf_row_preview")
        .replace("{matched}", "1")
        .replace("{checked}", "2");
    assert!(
        update
            .nodes
            .iter()
            .any(|(_, node)| node.label().or(node.value()) == Some(&expected))
    );
}

#[test]
fn add_condition_is_discoverable_but_disabled_in_cell_mode() {
    let mut app = app();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let (id, node) = settled_control(&mut app, &ctx, Role::Button, &t("ccol.add_condition"));
    assert!(node.is_disabled());
    frame(&mut app, &ctx, vec![focus(id), press_space()]);
    assert!(
        app.tabs[0].conditional_format_rules[0]
            .additional_conditions
            .is_empty()
    );
}

#[test]
fn connector_can_be_changed_from_and_to_or_in_the_dialog() {
    let mut app = app();
    let tab = &mut app.tabs[0];
    let rule = &mut tab.conditional_format_rules[0];
    rule.whole_row = true;
    rule.additional_conditions.push(RowCondition {
        column: Some(0),
        value: "Paid".into(),
        ..Default::default()
    });
    assert_eq!(row_preview(rule, &tab.table, &tab.filtered_rows), (0, 2));
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let (connector, node) = settled_control(&mut app, &ctx, Role::ComboBox, &t("ccol.and"));
    assert!(!node.is_disabled());
    let click = |id| {
        egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
        })
    };
    let open = frame(&mut app, &ctx, vec![click(connector)]);
    let label = t("ccol.or");
    let find_or = |tree: &TreeUpdate| {
        tree.nodes
            .iter()
            .find(|(_, node)| {
                node.role() == Role::Button && node.label() == Some(&label) && !node.is_disabled()
            })
            .map(|(id, _)| *id)
    };
    let or = find_or(&open)
        .or_else(|| find_or(&frame(&mut app, &ctx, vec![])))
        .expect("selectable OR option in the connector popup");
    frame(&mut app, &ctx, vec![click(or)]);
    let rule = &app.tabs[0].conditional_format_rules[0];
    assert!(!rule.require_all);
    assert_eq!(
        row_preview(rule, &app.tabs[0].table, &app.tabs[0].filtered_rows),
        (2, 2)
    );
    let update = frame(&mut app, &ctx, vec![]);
    let expected = t("dialog.cnf_row_preview")
        .replace("{matched}", "2")
        .replace("{checked}", "2");
    assert!(
        update
            .nodes
            .iter()
            .any(|(_, node)| node.label().or(node.value()) == Some(&expected))
    );
}

fn rule_template(dir: &std::path::Path, column: &str) -> std::path::PathBuf {
    let path = dir.join("row-colours.json");
    std::fs::write(
        &path,
        serde_json::to_vec(&serde_json::json!([{
            "colour": "red",
            "conditions": [{ "column": column, "op": "eq", "value": "Overdue" }],
        }]))
        .unwrap(),
    )
    .unwrap();
    path
}

#[test]
fn staged_row_rules_require_keyboard_confirmation_and_keep_existing_priority() {
    use dbmaster::data::conditional_format::FormatRow;

    let mut app = app();
    let source = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let (_, save) = settled_control(&mut app, &ctx, Role::Button, &t("dialog.cnf_save_rows"));
    assert!(
        save.is_disabled(),
        "a cell rule cannot be saved as a row rule"
    );
    let (load_id, load) = settled_control(&mut app, &ctx, Role::Button, &t("dialog.cnf_load_rows"));
    assert!(!load.is_disabled());

    let tab = &mut app.tabs[0];
    let path = rule_template(source.path(), &tab.table.columns[0].name);
    tab.conditional_format_exchange.stage(&path, &tab.table);
    let original = tab.conditional_format_rules.clone();

    let update = frame(&mut app, &ctx, vec![]);
    let expected = t("dialog.cnf_row_preview")
        .replace("{matched}", "1")
        .replace("{checked}", "2");
    assert!(update.nodes.iter().any(|(_, node)| {
        node.label()
            .or(node.value())
            .is_some_and(|name| name.contains(&expected))
    }));
    let (apply, node) = update
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some(&t("dialog.cnf_add_rows")))
        .expect("named Apply button");
    assert!(!node.is_disabled());
    assert_eq!(update.focus, *apply);
    assert_eq!(app.tabs[0].conditional_format_rules, original);

    frame(&mut app, &ctx, vec![press_space()]);
    let tab = &app.tabs[0];
    assert_eq!(tab.conditional_format_rules.len(), 2);
    assert_eq!(tab.conditional_format_rules[0], original[0]);
    assert!(matches_row(&tab.conditional_format_rules[1], &tab.table, 0));
    assert!(!matches_row(
        &tab.conditional_format_rules[1],
        &tab.table,
        2
    ));
    let style = FormatRow::new(&tab.conditional_format_rules, &tab.table, 0);
    assert_eq!(style.fill_colour(&tab.table, 0, 0), Some(original[0].color));
    assert!(tab.table.edits.is_empty());
    assert!(tab.table.marks.is_empty());
    assert_eq!(frame(&mut app, &ctx, vec![]).focus, load_id);
}

#[test]
fn cancel_and_changed_columns_discard_a_staged_template_without_mutation() {
    let mut app = app();
    let source = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let tab = &mut app.tabs[0];
    let original = tab.conditional_format_rules.clone();
    let path = rule_template(source.path(), &tab.table.columns[0].name);
    tab.conditional_format_exchange.stage(&path, &tab.table);

    let (cancel, _) = settled_control(&mut app, &ctx, Role::Button, &t("common.cancel"));
    assert_eq!(frame(&mut app, &ctx, vec![focus(cancel)]).focus, cancel);
    frame(&mut app, &ctx, vec![press_space()]);
    assert_eq!(app.tabs[0].conditional_format_rules, original);

    let tab = &mut app.tabs[0];
    tab.conditional_format_exchange.stage(&path, &tab.table);
    tab.table.columns[0].name = "Unrelated status".into();
    let updated = frame(&mut app, &ctx, vec![]);
    assert!(
        updated
            .nodes
            .iter()
            .any(|(_, node)| node.label().or(node.value()) == Some(&t("dialog.cnf_reload_rows")))
    );
    assert!(
        !updated
            .nodes
            .iter()
            .any(|(_, node)| { node.label().or(node.value()) == Some(&t("dialog.cnf_add_rows")) })
    );
    assert_eq!(app.tabs[0].conditional_format_rules, original);
}
