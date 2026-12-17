use super::super::{apply_formula_scope, fill_running_aggregate_rows, fill_shifted_template_rows};
use super::*;
use dbmaster::data::{CellValue, ColumnInfo, DataTable};

fn app() -> super::super::OctaApp {
    let mut app = super::super::OctaApp::new(
        vec![],
        dbmaster::ui::settings::AppSettings::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let tab = &mut app.tabs[0];
    tab.table = DataTable {
        columns: vec![ColumnInfo {
            name: "Number".into(),
            data_type: "Int64".into(),
        }],
        rows: (1..=8).map(|i| vec![CellValue::Int(i)]).collect(),
        ..DataTable::empty()
    };
    tab.new_col_formula = "=A1*2".into();
    tab.new_col_type = "Int64".into();
    tab.new_col_name = "Result".into();
    tab.insert_col_at = Some(0);
    tab.filter_dirty = false;
    tab.filtered_rows = vec![6, 4, 2, 0];
    tab.table_state.selected_cell = Some((4, 0));
    tab.table_state.selected_rows.extend([3, 4, 6]);
    app
}

#[test]
fn formula_scope_uses_physical_targets_and_one_undo() {
    for (mode, expected) in [
        (Scope::Whole, (0..8).collect::<Vec<_>>()),
        (Scope::Page, (0..8).collect()),
        (Scope::Filtered, vec![0, 2, 4, 6]),
        (Scope::Selection, vec![4, 6]),
    ] {
        let mut app = app();
        let tab = &mut app.tabs[0];
        let mut draft = Draft::new(tab);
        draft.scope = mode;
        let sample = draft.preview(tab).unwrap();
        assert!(sample.rows.iter().all(|i| expected.contains(i)));
        assert_eq!(
            draft.targets(tab).unwrap().iter().collect::<Vec<_>>(),
            expected
        );
        // Reordering the same displayed rows is not a retarget.
        tab.filtered_rows.reverse();
        assert!(apply_formula_scope(&mut app, &draft).unwrap().is_none());
        let table = &mut app.tabs[0].table;
        assert_eq!(table.col_count(), 2);
        for row in 0..8 {
            let value = if expected.contains(&row) {
                CellValue::Int((row as i64 + 1) * 2)
            } else {
                CellValue::Null
            };
            assert_eq!(table.get(row, 0), Some(&value));
            assert_eq!(table.get(row, 1), Some(&CellValue::Int(row as i64 + 1)));
        }
        assert_eq!(table.undo_stack.len(), 1);
        assert!(table.undo());
        assert_eq!(table.col_count(), 1);
    }
}

#[test]
fn formula_scope_checks_changes_outside_the_sample_and_read_only() {
    let mut app = app();
    let tab = &mut app.tabs[0];
    let mut draft = Draft::new(tab);
    draft.scope = Scope::Filtered;
    tab.table_state.selected_cell = None;
    let original = draft.preview(tab).unwrap();
    tab.filtered_rows[3] = 7; // same cardinality and same three sample rows
    let mut other = Draft::new(tab);
    other.scope = Scope::Filtered;
    let changed = other.preview(tab).unwrap();
    assert_eq!(original.rows, changed.rows);
    assert_eq!(
        apply_formula_scope(&mut app, &draft).err(),
        Some("formula_scope.stale")
    );
    assert_eq!(app.tabs[0].table.col_count(), 1);
    app.tabs[0].filter_generation += 1;
    assert!(!other.ready(&app.tabs[0]));
    app.readonly_mode = true;
    assert_eq!(
        apply_formula_scope(&mut app, &other).err(),
        Some("formula_scope.not_ready")
    );
    assert!(app.tabs[0].table.undo_stack.is_empty());
}

#[test]
fn formula_scope_checks_selection_and_load_identity() {
    let mut app = app();
    let tab = &mut app.tabs[0];
    tab.table_state.selected_rows.clear();
    tab.table_state.selected_cell = None;
    tab.table_state
        .selected_cells
        .extend([(2, 0), (4, 0), (5, 0)]);
    let mut draft = Draft::new(tab);
    draft.scope = Scope::Selection;
    draft.preview(tab).unwrap();
    assert_eq!(
        draft.targets(tab).unwrap().iter().collect::<Vec<_>>(),
        [2, 4]
    );
    tab.table_state.selected_cells.remove(&(4, 0));
    tab.table_state.selected_cells.insert((0, 0));
    assert!(!draft.ready(tab));
    assert_eq!(draft.targets(tab).err(), Some("formula_scope.stale"));
    draft.preview(tab).unwrap();
    tab.bg_loading_done = Arc::new(AtomicBool::new(true));
    assert_eq!(draft.targets(tab).err(), Some("formula_scope.stale"));
    draft.preview(tab).unwrap();
    tab.table_state.selected_cols.insert(0);
    assert_eq!(draft.targets(tab).err(), Some("formula_scope.stale"));
    assert!(draft.preview(tab).is_none());
}

#[test]
fn formula_scope_detaches_partial_results_and_preserves_page_addresses() {
    let mut app = app();
    let tab = &mut app.tabs[0];
    tab.table.total_rows = Some(120);
    tab.table.row_offset = 100;
    tab.bg_can_load_more = true;
    tab.table.source_path = Some("/not-written.csv".into());
    let mut draft = Draft::new(tab);
    assert_eq!(draft.scope, Scope::Page);
    draft.scope = Scope::Whole;
    assert_eq!(
        Targets::collect(draft.scope, tab).err(),
        Some("formula_scope.whole_unavailable")
    );
    assert!(draft.preview(tab).is_none());
    draft.scope = Scope::Selection;
    draft.preview(tab).unwrap();
    let result = apply_formula_scope(&mut app, &draft).unwrap().unwrap();
    assert_eq!(
        result.table.rows,
        vec![
            vec![CellValue::Int(105), CellValue::Int(10)],
            vec![CellValue::Int(107), CellValue::Int(14)],
        ]
    );
    assert!(result.table.source_path.is_none());
    assert_eq!(app.tabs[0].table.col_count(), 1);
    assert_eq!(app.tabs[0].table.row_count(), 8);
    assert!(app.tabs[0].table.undo_stack.is_empty());

    app.tabs[0].bg_loading_done.store(false, Ordering::Release);
    assert_eq!(
        Targets::collect(Scope::Page, &app.tabs[0]).err(),
        Some("formula_scope.not_ready")
    );
}

#[test]
fn formula_scope_evaluates_only_chosen_outputs_but_keeps_running_inputs() {
    let app = app();
    let tab = &app.tabs[0];
    let template = super::super::FormulaRows::new("A1*2");
    let targets = Targets::Picked(vec![2, 7]);
    let mut evaluated = Vec::new();
    let (results, _) =
        fill_shifted_template_rows(&template, &tab.table, &[], targets.iter(), |f, t| {
            evaluated.push(f.to_string());
            dbmaster::data::evaluate_formula_with_diagnostics(f, t)
        });
    assert_eq!(evaluated, ["A3*2", "A8*2"]);
    assert_eq!(results, [(2, 6.0), (7, 16.0)]);
    assert_eq!(
        fill_running_aggregate_rows("SUM(A$1:A1)", &tab.table, &targets).unwrap(),
        [(2, 6.0), (7, 36.0)]
    );
}

#[test]
fn formula_scope_keyboard_preview_then_add_uses_selected_rows() {
    use egui::accesskit::{Action, ActionRequest, TreeId};

    fn frame(
        app: &mut super::super::OctaApp,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(920.0, 660.0),
                )),
                events,
                ..Default::default()
            },
            |ui| super::super::render_add_column_dialog(app, ui.ctx()),
        );
        output.textures_delta.clear();
        output
    }

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn navigate(app: &mut super::super::OctaApp, ctx: &egui::Context, name: &str) {
        frame(app, ctx, vec![]);
        let out = frame(app, ctx, vec![]);
        let target = out
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(name) && node.supports_action(Action::Focus))
            .unwrap_or_else(|| panic!("expected focusable {name}"))
            .0;
        let focus = frame(
            app,
            ctx,
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Focus,
                target_tree: TreeId::ROOT,
                target_node: target,
                data: None,
            })],
        );
        assert_eq!(
            focus.platform_output.accesskit_update.unwrap().focus,
            target
        );
        frame(app, ctx, vec![key(egui::Key::Enter)]);
    }

    let mut app = app();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.open_formula_scope(&ctx);
    let dialog = egui::Id::new("octa_add_column_dialog");
    let tab = &mut app.tabs[0];
    tab.new_col_formula = "=A1*2".into();
    tab.new_col_type = "Int64".into();
    tab.new_col_name = "Doubled".into();
    let scope_id = dialog.with(("formula_scope", tab.id));
    let mut draft = Draft::new(tab);
    draft.scope = Scope::Selection;
    ctx.data_mut(|d| d.insert_temp(scope_id, draft));
    navigate(&mut app, &ctx, &t("dialog.pv_preview"));
    assert_eq!(app.tabs[0].table.col_count(), 1);
    let preview = ctx.data_mut(|d| d.get_temp::<Draft>(scope_id)).unwrap();
    assert_eq!(
        preview.caption(),
        Some((
            t("formula_scope.selection"),
            t("formula_scope.count").replace("{rows}", "2"),
        ))
    );
    frame(&mut app, &ctx, vec![key(egui::Key::Escape)]);
    navigate(&mut app, &ctx, &t("common.add"));
    let tab = &app.tabs[0];
    assert!(!tab.show_add_column_dialog);
    assert_eq!(tab.table.col_count(), 2);
    assert_eq!(tab.table.get(4, 1), Some(&CellValue::Int(10)));
    assert_eq!(tab.table.get(3, 1), Some(&CellValue::Null));
}
