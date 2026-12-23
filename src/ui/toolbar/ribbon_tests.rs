use egui::{Event, Id, Key, Modifiers, PointerButton, Pos2, Rect, Vec2};

use crate::data::{CellValue, ColumnInfo, DataTable};

use super::ribbon::{column_letters, draw_formula_editor, loaded_cell_ref, parse_cell_ref};
use super::types::ToolbarAction;

mod mark_split_tests {
    use super::super::types::ToolbarAction;
    use crate::data::{CellValue, ColumnInfo, DataTable};
    use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, Vec2};

    fn grid() -> DataTable {
        DataTable {
            columns: ["units", "price"]
                .map(|name| ColumnInfo {
                    name: name.into(),
                    data_type: "Int64".into(),
                })
                .to_vec(),
            rows: vec![vec![CellValue::Int(10); 2]; 2],
            ..DataTable::empty()
        }
    }

    fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    struct MarkFrame {
        action: ToolbarAction,
        tree: egui::accesskit::TreeUpdate,
        swatch: Rect,
    }

    fn mark_frame(
        ctx: &egui::Context,
        table: &DataTable,
        cell: Option<(usize, usize)>,
        events: Vec<Event>,
    ) -> MarkFrame {
        use super::super::ribbon::{MarkSelection, mark_split};
        use crate::data::MarkColor;
        let mut action = ToolbarAction::default();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(540.0, 600.0))),
                events,
                ..Default::default()
            },
            |ui| {
                crate::ui::control_row::control_line(ui, |ui| {
                    mark_split(
                        ui,
                        table.col_count() > 0,
                        MarkColor::Green,
                        MarkSelection {
                            cell,
                            rows: &Default::default(),
                            columns: &Default::default(),
                            cells: &Default::default(),
                        },
                        table,
                        &mut action,
                    );
                });
            },
        );
        output.textures_delta.clear();
        let tree = output.platform_output.accesskit_update.unwrap();
        let swatch = output
            .shapes
            .iter()
            .find_map(|item| match &item.shape {
                egui::Shape::Rect(rect) if rect.rect.size() == Vec2::new(14.0, 12.0) => {
                    Some(rect.rect)
                }
                _ => None,
            })
            .expect("a painted colour swatch");
        MarkFrame {
            action,
            tree,
            swatch,
        }
    }

    fn mark_button(tree: &egui::accesskit::TreeUpdate, label: &str) -> egui::accesskit::NodeId {
        let mut matches = tree.nodes.iter().filter(|(_, node)| {
            node.role() == egui::accesskit::Role::Button && node.label() == Some(label)
        });
        let target = matches
            .next()
            .unwrap_or_else(|| panic!("missing mark control: {label}"))
            .0;
        assert!(matches.next().is_none(), "duplicate mark control: {label}");
        target
    }

    fn mark_access(node: egui::accesskit::NodeId, action: egui::accesskit::Action) -> Event {
        Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            action,
            target_node: node,
            target_tree: egui::accesskit::TreeId::ROOT,
            data: None,
        })
    }

    #[test]
    fn mark_swatch_applies_the_default_once_with_a_pointer_click() {
        use crate::data::{MarkColor, MarkKey};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let table = grid();
        let cell = Some((0, 0));
        let initial = mark_frame(&ctx, &table, cell, vec![]);
        assert!(initial.action.set_marks.is_empty());
        let point = initial.swatch.center();
        mark_frame(&ctx, &table, cell, vec![Event::PointerMoved(point)]);
        let pointer = |pressed| Event::PointerButton {
            pos: point,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let down = mark_frame(&ctx, &table, cell, vec![pointer(true)]);
        assert!(down.action.set_marks.is_empty());
        let up = mark_frame(&ctx, &table, cell, vec![pointer(false)]);
        assert_eq!(
            up.action.set_marks,
            vec![(MarkKey::Cell(0, 0), MarkColor::Green)]
        );
        let after = mark_frame(&ctx, &table, cell, vec![]);
        assert!(after.action.set_marks.is_empty());
        assert!(after.action.clear_marks.is_empty());
    }

    #[test]
    fn palette_choice_is_reusable_with_keyboard_after_clearing_and_switching_cells() {
        use crate::data::{MarkColor, MarkKey};
        use crate::i18n::t;
        use egui::accesskit::Action;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut table = grid();
        let cell = Some((0, 0));
        let before = mark_frame(&ctx, &table, cell, vec![]);
        let menu_label = t("edit_menu.mark");
        let menu = mark_button(&before.tree, &menu_label);
        let open = mark_frame(&ctx, &table, cell, vec![mark_access(menu, Action::Click)]);
        assert!(open.action.set_marks.is_empty());
        let blue = mark_button(&open.tree, &MarkColor::Blue.label_t());
        let chosen = mark_frame(&ctx, &table, cell, vec![mark_access(blue, Action::Click)]);
        assert_eq!(
            chosen.action.set_marks,
            vec![(MarkKey::Cell(0, 0), MarkColor::Blue)]
        );
        table.set_mark(MarkKey::Cell(0, 0), MarkColor::Blue);
        let open = mark_frame(&ctx, &table, cell, vec![mark_access(menu, Action::Click)]);
        let clear = mark_button(&open.tree, &t("edit_menu.clear"));
        let cleared = mark_frame(&ctx, &table, cell, vec![mark_access(clear, Action::Click)]);
        assert_eq!(cleared.action.clear_marks, vec![MarkKey::Cell(0, 0)]);
        table.clear_mark(MarkKey::Cell(0, 0));

        let fresh = Some((1, 1));
        // AccessKit reports deltas, so the colour label can be in the selection
        // frame above or in the subsequent redraw.
        let blue_label = format!("{menu_label}: {}", MarkColor::Blue.label_t());
        let swatch = mark_button(
            &chosen.tree,
            &format!("{menu_label}: {}", MarkColor::Green.label_t()),
        );
        let focused = mark_frame(
            &ctx,
            &table,
            fresh,
            vec![mark_access(swatch, Action::Focus)],
        );
        assert!(focused.action.set_marks.is_empty());
        let applied = mark_frame(&ctx, &table, fresh, vec![key(Key::Enter, Modifiers::NONE)]);
        assert_eq!(
            applied.action.set_marks,
            vec![(MarkKey::Cell(1, 1), MarkColor::Blue)],
            "{blue_label}"
        );
    }

    #[test]
    fn mark_selection_keeps_row_column_block_and_cell_precedence() {
        use super::super::ribbon::MarkSelection;
        use crate::data::MarkKey;
        let rows = [1, 0].into_iter().collect();
        let columns = [1, 0].into_iter().collect();
        let cells = [(1, 0), (0, 1)].into_iter().collect();
        let empty = Default::default();
        let empty_cells = Default::default();
        let mut selection = MarkSelection {
            cell: Some((1, 1)),
            rows: &rows,
            columns: &columns,
            cells: &cells,
        };
        assert_eq!(selection.keys(), vec![MarkKey::Row(0), MarkKey::Row(1)]);
        selection.rows = &empty;
        assert_eq!(
            selection.keys(),
            vec![MarkKey::Column(0), MarkKey::Column(1)]
        );
        selection.columns = &empty;
        assert_eq!(
            selection.keys(),
            vec![MarkKey::Cell(0, 1), MarkKey::Cell(1, 0)]
        );
        selection.cells = &empty_cells;
        assert_eq!(selection.keys(), vec![MarkKey::Cell(1, 1)]);
        selection.cell = None;
        assert!(selection.keys().is_empty());
    }
}

#[test]
fn column_letters_follow_spreadsheet_naming() {
    assert_eq!(column_letters(0), "A");
    assert_eq!(column_letters(25), "Z");
    assert_eq!(column_letters(26), "AA");
    assert_eq!(column_letters(51), "AZ");
    assert_eq!(column_letters(52), "BA");
    assert_eq!(column_letters(701), "ZZ");
    assert_eq!(column_letters(702), "AAA");
}

#[test]
fn cell_reference_round_trips_with_column_letters() {
    assert_eq!(parse_cell_ref("A1"), Some((0, 0)));
    assert_eq!(parse_cell_ref(" b12 "), Some((11, 1)));
    for col in [0, 1, 25, 26, 51, 701, 702, 16383] {
        let text = format!("{}7", column_letters(col));
        assert_eq!(parse_cell_ref(&text), Some((6, col)), "{text}");
    }
}

#[test]
fn malformed_cell_references_are_rejected() {
    for bad in ["", "12", "A", "A0", "A-1", "1A", "A1B", "A 1", "$A$1"] {
        assert_eq!(parse_cell_ref(bad), None, "{bad:?}");
    }
}

fn grid() -> DataTable {
    DataTable {
        columns: ["units", "price"]
            .map(|name| ColumnInfo {
                name: name.into(),
                data_type: "Int64".into(),
            })
            .to_vec(),
        rows: vec![vec![CellValue::Int(10); 2]; 2],
        ..DataTable::empty()
    }
}

#[test]
fn name_box_maps_only_the_visible_source_row_numbers() {
    let mut table = grid();
    table.row_offset = 100;
    assert_eq!(loaded_cell_ref("A101", &table), Some((0, 0)));
    assert_eq!(loaded_cell_ref(" b102 ", &table), Some((1, 1)));
    for address in ["A100", "B103", "C101", "A1"] {
        assert_eq!(loaded_cell_ref(address, &table), None, "{address}");
    }
}

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

fn editor_frame(
    ctx: &egui::Context,
    table: &DataTable,
    target: (usize, usize),
    editable: bool,
    editor: Id,
    events: Vec<Event>,
) -> (ToolbarAction, (Rect, Rect)) {
    let mut action = ToolbarAction::default();
    let mut buttons = (Rect::NOTHING, Rect::NOTHING);
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 300.0))),
            events,
            ..Default::default()
        },
        |ui| {
            crate::ui::control_row::control_line(ui, |ui| {
                buttons =
                    draw_formula_editor(ui, table, Some(target), editable, editor, &mut action);
            });
        },
    );
    output.textures_delta.clear();
    (action, buttons)
}

fn draft(ctx: &egui::Context, table: &DataTable, editor: Id) -> (Rect, Rect) {
    editor_frame(ctx, table, (0, 0), true, editor, vec![]);
    ctx.memory_mut(|m| m.request_focus(editor));
    let (action, buttons) = editor_frame(
        ctx,
        table,
        (0, 0),
        true,
        editor,
        vec![
            key(Key::A, Modifiers::COMMAND),
            Event::Paste("=A1*2".into()),
        ],
    );
    assert!(action.commit_cell_text.is_none());
    buttons
}

#[test]
fn formula_draft_survives_pointer_down_and_commits_on_apply_release() {
    let ctx = egui::Context::default();
    let table = grid();
    let editor = Id::new("tab 1");
    let point = draft(&ctx, &table, editor).0.center();
    let (moved, _) = editor_frame(
        &ctx,
        &table,
        (0, 0),
        true,
        editor,
        vec![Event::PointerMoved(point)],
    );
    assert!(moved.commit_cell_text.is_none());
    let pointer = |pressed| Event::PointerButton {
        pos: point,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let (down, _) = editor_frame(&ctx, &table, (0, 0), true, editor, vec![pointer(true)]);
    assert!(down.commit_cell_text.is_none());
    let (up, _) = editor_frame(&ctx, &table, (0, 0), true, editor, vec![pointer(false)]);
    assert_eq!(up.commit_cell_text, Some((0, 0, "=A1*2".into())));
    let (after, _) = editor_frame(&ctx, &table, (0, 0), true, editor, vec![]);
    assert!(after.commit_cell_text.is_none());
}

#[test]
fn formula_enter_applies_once_and_does_not_reach_the_grid() {
    let ctx = egui::Context::default();
    let table = grid();
    let editor = Id::new("tab 1");
    draft(&ctx, &table, editor);
    let (action, _) = editor_frame(
        &ctx,
        &table,
        (0, 0),
        true,
        editor,
        vec![key(Key::Enter, Modifiers::NONE)],
    );
    assert_eq!(action.commit_cell_text, Some((0, 0, "=A1*2".into())));
    assert!(!ctx.input(|i| i.key_pressed(Key::Enter)));
}

#[test]
fn formula_escape_discards_draft_and_returns_focus() {
    let ctx = egui::Context::default();
    let table = grid();
    let editor = Id::new("tab 1");
    draft(&ctx, &table, editor);
    let (action, _) = editor_frame(
        &ctx,
        &table,
        (0, 0),
        true,
        editor,
        vec![key(Key::Escape, Modifiers::NONE)],
    );
    assert!(action.commit_cell_text.is_none());
    assert!(!ctx.memory(|m| m.has_focus(editor)));
    ctx.memory_mut(|m| m.request_focus(editor));
    let (action, _) = editor_frame(
        &ctx,
        &table,
        (0, 0),
        true,
        editor,
        vec![key(Key::Enter, Modifiers::NONE)],
    );
    assert!(action.commit_cell_text.is_none());
}

#[test]
fn ribbon_draft_cannot_cross_cell_tab_reload_or_readonly_boundaries() {
    let editor = Id::new("tab 1");
    for (scope, cell, editable, change_base) in [
        (editor, (0, 1), true, false),
        (Id::new("tab 2"), (0, 0), true, false),
        (editor, (0, 0), true, true),
        (editor, (0, 0), false, false),
    ] {
        let ctx = egui::Context::default();
        let mut table = grid();
        draft(&ctx, &table, editor);
        if change_base {
            table.set(0, 0, CellValue::Int(50));
        }
        let (action, _) = editor_frame(
            &ctx,
            &table,
            cell,
            editable,
            scope,
            vec![key(Key::Enter, Modifiers::NONE)],
        );
        assert!(action.commit_cell_text.is_none(), "{scope:?}, {cell:?}");
        ctx.memory_mut(|m| m.request_focus(editor));
        let (later, _) = editor_frame(
            &ctx,
            &table,
            (0, 0),
            true,
            editor,
            vec![key(Key::Enter, Modifiers::NONE)],
        );
        assert!(later.commit_cell_text.is_none(), "discarded draft returned");
    }
}

#[test]
fn formula_draft_cannot_move_to_an_equal_valued_column_after_reorder() {
    let ctx = egui::Context::default();
    let mut table = grid();
    let editor = Id::new("tab 1");
    draft(&ctx, &table, editor);
    table.columns.swap(0, 1);
    for row in &mut table.rows {
        row.swap(0, 1);
    }
    assert_eq!(table.get(0, 0), Some(&CellValue::Int(10)));
    let (action, _) = editor_frame(
        &ctx,
        &table,
        (0, 0),
        true,
        editor,
        vec![key(Key::Enter, Modifiers::NONE)],
    );
    assert!(action.commit_cell_text.is_none());
}
