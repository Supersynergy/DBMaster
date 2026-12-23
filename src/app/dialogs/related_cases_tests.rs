use super::*;
use dbmaster::data::ColumnInfo;

fn workbook() -> OctaApp {
    let mut app = OctaApp::new(
        vec![],
        dbmaster::ui::settings::AppSettings::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let mode = app.settings.default_search_mode;
    app.tabs = (0..2)
        .map(|_| {
            let mut tab = TabState::new(mode);
            tab.table = DataTable {
                columns: vec![
                    ColumnInfo {
                        name: "key".into(),
                        data_type: "Int64".into(),
                    },
                    ColumnInfo {
                        name: "amount".into(),
                        data_type: "Int64".into(),
                    },
                ],
                rows: (0..3)
                    .map(|n| vec![CellValue::Int(n), CellValue::Int(n + 10)])
                    .collect(),
                ..DataTable::empty()
            };
            tab
        })
        .collect();
    app.tabs[1].table.rows[0][1] = CellValue::Null;
    app
}

fn install(app: &mut OctaApp, operation: Operation) {
    app.active_tab = 0;
    app.tabs[0].new_col_name = "result".into();
    let mut draft = Draft {
        enabled: true,
        choice: Choice {
            reference: Some(app.tabs[1].id.0),
            source_key: Some("key".into()),
            reference_key: Some("key".into()),
            reference_value: Some("amount".into()),
            leave_ambiguous_blank: true,
            operation,
            ..Default::default()
        },
        ..Draft::default()
    };
    draft.check(app, false).unwrap();
    draft.apply(app, false).unwrap();
}

fn field(app: &OctaApp, name: &str) -> usize {
    column(&app.tabs[0].table, Some(name), "fixture field").unwrap()
}

fn run_report(app: &OctaApp) -> Report {
    let live = Draft::bind_tracked(app, &app.tabs[0], "result", false).unwrap();
    let calc = Draft::calculate(
        &live.recipe.spec.choice,
        live.fields,
        live.source,
        live.reference,
    )
    .unwrap();
    live.recipe.cases.evaluate(
        &live,
        &live.source.table,
        live.fields.source_key(),
        &calc.answers,
    )
}

#[test]
fn formula_cases_block_value_and_status_regressions_and_allow_unaffected_refresh() {
    let mut app = workbook();
    install(&mut app, Operation::Lookup);
    capture_current_for_test(&mut app, "result", "nullable", 0).unwrap();
    capture_current_for_test(&mut app, "result", "eleven", 1).unwrap();
    assert!(run_report(&app).passed());
    // Value is still null but duplicate matches change the status.
    app.tabs[1].table.set(2, 0, CellValue::Int(0));
    let mut refresh = Draft::open_refresh(&app.tabs[0]).unwrap();
    refresh.check(&app, false).unwrap();
    let preview = refresh.refresh_preview.as_ref().unwrap();
    assert!(!refresh.ready());
    assert_eq!(
        preview.cases.results[0].state,
        State::Mismatch {
            expected: "NULL (null) [null_value]".into(),
            actual: "NULL (null) [ambiguous]".into()
        }
    );
    assert_eq!(preview.cases.results[1].state, State::Passed);
    let status = field(&app, "result_status");
    let undo = app.tabs[0].table.undo_stack.len();
    assert_eq!(
        refresh.apply(&mut app, false).unwrap_err().to_string(),
        t("formula_cases.failed")
    );
    assert_eq!(
        app.tabs[0].table.get(0, status),
        Some(&CellValue::String("null_value".into()))
    );
    assert_eq!(app.tabs[0].table.undo_stack.len(), undo);

    app.tabs[1].table.set(2, 0, CellValue::Int(2));
    app.tabs[1].table.set(2, 1, CellValue::Int(77));
    refresh.check(&app, false).unwrap();
    assert!(refresh.ready());
    refresh.apply(&mut app, false).unwrap();
    assert_eq!(
        app.tabs[0].table.get(2, field(&app, "result")),
        Some(&CellValue::Int(77))
    );
}

#[test]
fn formula_cases_compare_typed_expectations_and_recheck_suite_revision() {
    let mut app = workbook();
    install(&mut app, Operation::Lookup);
    capture(
        &mut app,
        "result",
        "typed",
        1,
        &Expectation {
            mode: ValueMode::Text,
            text: "11".into(),
            status: Some("value"),
        },
        false,
    )
    .unwrap();
    let report = run_report(&app);
    assert_eq!(
        report.results[0].state,
        State::Mismatch {
            expected: "11 (string) [value]".into(),
            actual: "11 (int) [value]".into()
        }
    );
    app.tabs[0].related_recipes[0]
        .cases
        .remove(report.revision, 0)
        .unwrap();

    app.tabs[1].table.set(2, 1, CellValue::Int(77));
    let mut refresh = Draft::open_refresh(&app.tabs[0]).unwrap();
    refresh.check(&app, false).unwrap();
    assert!(refresh.ready());
    capture(
        &mut app,
        "result",
        "intentional",
        2,
        &Expectation {
            mode: ValueMode::Integer,
            text: "77".into(),
            status: Some("value"),
        },
        false,
    )
    .unwrap();
    assert!(run_report(&app).passed());
    assert_eq!(
        refresh.apply(&mut app, false).unwrap_err().to_string(),
        Draft::check_again(false)
    );
    refresh.check(&app, false).unwrap();
    assert!(refresh.ready());
    refresh.apply(&mut app, false).unwrap();
}

#[test]
fn formula_cases_refuse_unbound_and_protected_rows() {
    let mut app = workbook();
    install(&mut app, Operation::Lookup);
    capture_current_for_test(&mut app, "result", "check", 1).unwrap();
    let status = field(&app, "result_status");
    app.tabs[0]
        .table
        .set(1, status, CellValue::String("manual".into()));
    assert_eq!(run_report(&app).results[0].state, State::Protected);
    app.tabs[0]
        .table
        .set(1, status, CellValue::String("value".into()));

    app.tabs[0].table.set(2, 0, CellValue::Int(1));
    assert_eq!(run_report(&app).results[0].state, State::Unbound);
    app.tabs[0].table.set(2, 0, CellValue::Int(2));
    assert!(run_report(&app).passed());
    app.tabs[0].table.move_row(0, 2);
    assert_eq!(run_report(&app).results[0].state, State::Unbound);
}

#[test]
fn formula_cases_refuse_blank_or_recreated_keys_when_capturing() {
    let mut app = workbook();
    app.tabs[0].table.rows[0][0] = CellValue::Null;
    install(&mut app, Operation::Count);
    assert_eq!(
        capture_current_for_test(&mut app, "result", "blank", 0)
            .unwrap_err()
            .to_string(),
        t("formula_cases.unbound")
    );
    let key = field(&app, "key");
    app.tabs[0].table.delete_column(key);
    app.tabs[0]
        .table
        .insert_column(key, "key".into(), "Int64".into());
    app.tabs[0].table.set(1, key, CellValue::Int(1));
    app.tabs[0].table.set(2, key, CellValue::Int(2));
    assert_eq!(
        capture_current_for_test(&mut app, "result", "replaced", 1)
            .unwrap_err()
            .to_string(),
        t("formula_cases.unbound")
    );
}

#[test]
fn formula_cases_keyboard_records_a_named_row_and_prevents_applying_a_regression() {
    use egui::accesskit::{Action, ActionRequest, Role, TreeId};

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

    fn focus(
        app: &mut OctaApp,
        ctx: &egui::Context,
        match_node: impl Fn(&egui::accesskit::Node) -> bool,
    ) {
        let prior = frame(app, ctx, vec![]);
        let nodes = &prior
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes;
        let target = nodes
            .iter()
            .find(|(_, node)| node.supports_action(Action::Focus) && match_node(node))
            .expect("focusable test-case control")
            .0;
        let out = frame(
            app,
            ctx,
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Focus,
                target_tree: TreeId::ROOT,
                target_node: target,
                data: None,
            })],
        );
        assert_eq!(out.platform_output.accesskit_update.unwrap().focus, target);
    }

    fn activate(app: &mut OctaApp, ctx: &egui::Context, title: &str) {
        focus(app, ctx, |node| node.label() == Some(title));
        for pressed in [true, false] {
            frame(
                app,
                ctx,
                vec![egui::Event::Key {
                    key: egui::Key::Enter,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
        }
    }

    let mut app = workbook();
    install(&mut app, Operation::Lookup);
    app.tabs[0].table_state.selected_cell = Some((1, field(&app, "result")));
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.open_related_refresh(&ctx);
    frame(&mut app, &ctx, vec![]);
    activate(&mut app, &ctx, &format!("{} (0)", t("formula_cases.title")));
    focus(&mut app, &ctx, |node| node.role() == Role::TextInput);
    frame(&mut app, &ctx, vec![egui::Event::Text("eleven".into())]);
    activate(&mut app, &ctx, &t("formula_cases.save"));
    assert_eq!(app.tabs[0].related_recipes[0].cases.cases[0].name, "eleven");
    app.tabs[1].table.set(1, 1, CellValue::Int(99));
    activate(&mut app, &ctx, &t("related_refresh.check"));
    let out = frame(&mut app, &ctx, vec![]);
    let warning = t("formula_cases.failed");
    assert!(out.shapes.iter().any(|s| match &s.shape {
        egui::Shape::Text(shape) =>
            s.clip_rect.intersects(shape.visual_bounding_rect()) && shape.galley.text() == warning,
        _ => false,
    }));
    assert_eq!(
        app.tabs[0].table.get(1, field(&app, "result")),
        Some(&CellValue::Int(11))
    );
}
