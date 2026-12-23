use super::*;

/// A text field elsewhere in the window, like the SQL editor.
fn other_field() -> egui::Id {
    egui::Id::new("a_field_elsewhere")
}

fn pointer(at: egui::Pos2, pressed: bool) -> Vec<egui::Event> {
    vec![
        egui::Event::PointerMoved(at),
        egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}

fn key(key: egui::Key) -> Vec<egui::Event> {
    vec![egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]
}

/// One frame in the app's own order: fire what was queued, read the shortcuts,
/// draw what lies under the box, then the box.
fn step(app: &mut OctaApp, ctx: &egui::Context, events: Vec<egui::Event>) {
    step_at_width(app, ctx, events, 1000.0);
}

fn step_at_width(app: &mut OctaApp, ctx: &egui::Context, events: Vec<egui::Event>, width: f32) {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(width, 800.0),
        )),
        events,
        ..Default::default()
    };
    let mut text = String::new();
    let mut out = ctx.run_ui(input, |ui| {
        dbmaster::ui::shortcuts::begin_frame();
        app.handle_shortcuts(ui.ctx());
        ui.add(egui::TextEdit::singleline(&mut text).id(other_field()));
        app.render_command_search(ui.ctx());
    });
    out.textures_delta.clear();
}

fn settle(app: &mut OctaApp, ctx: &egui::Context) {
    for _ in 0..3 {
        step(app, ctx, vec![]);
    }
}

/// Press, release, and the frame a queued command fires in.
fn click(app: &mut OctaApp, ctx: &egui::Context, at: egui::Pos2) {
    step(app, ctx, pointer(at, true));
    step(app, ctx, pointer(at, false));
    settle(app, ctx);
}

/// The box open with `query` typed and laid out.
fn opened(query: &str) -> (OctaApp, egui::Context) {
    let mut app = OctaApp::new(
        vec![],
        dbmaster::ui::settings::AppSettings::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let ctx = egui::Context::default();
    app.open_command_search(&ctx);
    app.command_search.as_mut().unwrap().query = query.into();
    settle(&mut app, &ctx);
    (app, ctx)
}

fn window_rect(ctx: &egui::Context) -> egui::Rect {
    ctx.memory(|m| m.area_rect(window_id()))
        .expect("the box was drawn")
}

const OUTSIDE: egui::Pos2 = egui::pos2(950.0, 750.0);

/// Every text egui paints in a frame, with where it starts.
fn painted_texts(app: &mut OctaApp, ctx: &egui::Context) -> Vec<(String, egui::Pos2)> {
    fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Pos2)>) {
        match shape {
            egui::Shape::Text(t) => out.push((t.galley.text().to_owned(), t.pos)),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        app.render_command_search(ui.ctx());
    });
    output.textures_delta.clear();
    let mut texts = Vec::new();
    output
        .shapes
        .iter()
        .for_each(|c| walk(&c.shape, &mut texts));
    texts
}

/// A row now fills the width, and a centred label would read badly in a list.
#[test]
fn it_shows_its_title_and_row_text_starts_at_the_left() {
    let (mut app, ctx) = opened("new table");
    let window = window_rect(&ctx);
    let texts = painted_texts(&mut app, &ctx);

    assert!(
        texts.iter().any(|(t, _)| t == "Find a command"),
        "no title in {texts:?}"
    );
    let (_, row) = texts
        .iter()
        .find(|(t, _)| t.starts_with("New table"))
        .expect("the row's text");
    assert!(
        row.x < window.min.x + 40.0,
        "row text at {row:?} in {window:?}"
    );
}

#[test]
fn the_click_that_opens_it_from_the_help_menu_does_not_close_it() {
    let mut app = OctaApp::new(
        vec![],
        dbmaster::ui::settings::AppSettings::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let ctx = egui::Context::default();
    step(&mut app, &ctx, pointer(OUTSIDE, true));
    app.open_command_search(&ctx);
    step(&mut app, &ctx, pointer(OUTSIDE, false));
    settle(&mut app, &ctx);
    assert!(app.command_search.is_some());
}

/// The box has a close button and can be minimised, so like any other dialog it
/// stays until it is closed.
#[test]
fn a_click_outside_leaves_it_open() {
    let (mut app, ctx) = opened("");
    click(&mut app, &ctx, OUTSIDE);
    assert!(app.command_search.is_some());
}

/// The user's report: rows were only as wide as their words, so a click beside
/// the words hit nothing at all.
#[test]
fn a_click_anywhere_on_a_row_runs_it() {
    let (_, ctx) = opened("new table");
    let window = window_rect(&ctx);
    let ran = (0..160).step_by(8).any(|dy| {
        let (mut app, ctx) = opened("new table");
        // Far to the right of the row's few words.
        click(
            &mut app,
            &ctx,
            egui::pos2(window.max.x - 40.0, window.min.y + dy as f32),
        );
        app.new_table_dialog.is_some()
    });
    assert!(ran);
}

/// With the SQL editor or the search box focused, focus went back to it and
/// `text_edit_focused` then swallowed every command opening a dialog.
#[test]
fn a_picked_command_runs_though_a_text_field_had_focus() {
    let (mut app, ctx) = opened("");
    app.command_search = None;
    step(&mut app, &ctx, vec![]);
    ctx.memory_mut(|m| m.request_focus(other_field()));
    step(&mut app, &ctx, vec![]);

    app.open_command_search(&ctx);
    app.command_search.as_mut().unwrap().query = "open url".into();
    settle(&mut app, &ctx);
    step(&mut app, &ctx, key(egui::Key::Enter));
    settle(&mut app, &ctx);

    assert!(app.command_search.is_none());
    assert!(app.open_url_dialog.is_some());
    assert!(
        ctx.memory(|m| m.has_focus(other_field())),
        "typing can go on where it was"
    );
}

#[test]
fn escape_gives_focus_back_to_the_field_it_came_from() {
    let (mut app, ctx) = opened("");
    app.command_search = None;
    step(&mut app, &ctx, vec![]);
    ctx.memory_mut(|m| m.request_focus(other_field()));
    step(&mut app, &ctx, vec![]);

    app.open_command_search(&ctx);
    settle(&mut app, &ctx);
    assert!(ctx.memory(|m| m.has_focus(field_id())));
    step(&mut app, &ctx, key(egui::Key::Escape));
    settle(&mut app, &ctx);

    assert!(app.command_search.is_none());
    assert!(ctx.memory(|m| m.has_focus(other_field())));
}

#[test]
fn its_title_bar_closes_minimises_and_maximises() {
    let (_, ctx) = opened("");
    let normal = window_rect(&ctx);
    let (mut closed, mut minimised, mut maximised) = (false, false, false);
    // Along the title bar, from the top right corner where the buttons sit.
    for dx in (8..130).step_by(8) {
        let (mut app, ctx) = opened("");
        let at = egui::pos2(normal.max.x - dx as f32, normal.min.y + 27.0);
        click(&mut app, &ctx, at);
        if app.command_search.is_none() {
            closed = true;
        } else {
            let rect = window_rect(&ctx);
            minimised |= rect.height() < normal.height() * 0.5;
            maximised |= rect.width() > normal.width() + 100.0;
        }
    }
    assert!(closed, "no close button");
    assert!(minimised, "no minimise button");
    assert!(maximised, "no maximise button");
}

#[test]
fn it_can_be_resized_by_dragging_its_corner() {
    let (mut app, ctx) = opened("");
    let before = window_rect(&ctx);
    let corner = before.max - egui::vec2(2.0, 2.0);
    let moved = corner + egui::vec2(120.0, 90.0);

    step(&mut app, &ctx, vec![egui::Event::PointerMoved(corner)]);
    step(&mut app, &ctx, pointer(corner, true));
    for t in 1..=6 {
        let at = corner + (moved - corner) * (t as f32 / 6.0);
        step(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
    }
    step(&mut app, &ctx, pointer(moved, false));
    settle(&mut app, &ctx);

    let after = window_rect(&ctx);
    assert!(
        after.width() > before.width() + 60.0,
        "{before:?} {after:?}"
    );
    assert!(
        after.height() > before.height() + 40.0,
        "{before:?} {after:?}"
    );
}

#[test]
fn the_keyboard_drives_the_box_while_its_field_has_focus() {
    let (mut app, ctx) = opened("");
    step(&mut app, &ctx, key(egui::Key::ArrowDown));
    assert_eq!(app.command_search.as_ref().unwrap().selected, 1);
    step(&mut app, &ctx, key(egui::Key::ArrowUp));
    assert_eq!(app.command_search.as_ref().unwrap().selected, 0);
    step(&mut app, &ctx, key(egui::Key::Escape));
    assert!(app.command_search.is_none());
}

#[test]
fn text_and_enter_use_the_new_results_in_the_same_frame() {
    let (mut app, ctx) = opened("new table");
    let mut events = vec![egui::Event::Text("no-such-command-38".into())];
    events.extend(key(egui::Key::Enter));
    step(&mut app, &ctx, events);
    settle(&mut app, &ctx);
    assert!(app.new_table_dialog.is_none(), "Enter ran the old match");
    assert_eq!(
        app.command_search.as_ref().unwrap().query,
        "new tableno-such-command-38"
    );
    assert!(
        painted_texts(&mut app, &ctx)
            .iter()
            .any(|(t, _)| t == "No command matches.")
    );

    let (mut app, ctx) = opened("new tabl");
    let mut events = vec![egui::Event::Text("e".into())];
    events.extend(key(egui::Key::Enter));
    step(&mut app, &ctx, events);
    settle(&mut app, &ctx);
    assert!(
        app.new_table_dialog.is_some(),
        "Enter ignored the new match"
    );
}

#[test]
fn keyboard_scrolls_to_the_highlighted_result_and_typing_resets_the_list() {
    let (mut app, ctx) = opened("");
    for _ in 0..24 {
        step(&mut app, &ctx, key(egui::Key::ArrowDown));
    }
    let st = app.command_search.as_ref().unwrap();
    assert_eq!(st.selected, 24);
    assert!(
        st.scroll_y > 0.0,
        "the highlighted row is below the first screen"
    );
    let label = app.command_rows("")[st.selected].name.clone();
    assert!(
        painted_texts(&mut app, &ctx)
            .iter()
            .any(|(t, _)| t.starts_with(&label))
    );
    step(&mut app, &ctx, vec![egui::Event::Text("new table".into())]);
    let st = app.command_search.as_ref().unwrap();
    assert_eq!((st.selected, st.scroll_y), (0, 0.0));
    assert!(
        painted_texts(&mut app, &ctx)
            .iter()
            .any(|(t, _)| t.starts_with("New table"))
    );
}

#[test]
fn narrow_palette_keeps_the_window_and_shortcut_inside_the_viewport() {
    let (mut app, _) = opened("open file");
    // A fresh context exercises the initial default width on a narrow host.
    let ctx = egui::Context::default();
    app.command_search.as_mut().unwrap().focus_set = false;
    for width in [320.0, 375.0, 414.0, 768.0, 1440.0] {
        for _ in 0..3 {
            step_at_width(&mut app, &ctx, vec![], width);
        }
        let rect = window_rect(&ctx);
        assert!(
            rect.left() >= -1.0 && rect.right() <= width + 1.0,
            "{width}: {rect:?}"
        );
        let rows = app.command_rows("open file");
        let open = rows.iter().find(|row| row.action == SA::OpenFile).unwrap();
        let texts = painted_texts(&mut app, &ctx);
        let title = texts
            .iter()
            .find(|(t, _)| t.starts_with(&open.name))
            .expect("Open File row")
            .1;
        let shortcut = texts
            .iter()
            .find(|(t, _)| t == &open.keys)
            .expect("Shortcut text")
            .1;
        assert!(
            shortcut.x > title.x + 12.0,
            "{width}: {title:?} vs {shortcut:?}"
        );
        assert!(shortcut.x < rect.right());
    }
}

#[test]
fn a_long_command_keeps_a_full_width_button_and_accessible_name_at_large_text_size() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let row = Row {
        action: SA::OpenFile,
        example: None,
        hint_of: "command.open_file",
        name: "Vollständige Datenbankverbindungseinstellungen zur Arbeitsmappe öffnen".into(),
        place: "Datenbankverbindungen und Arbeitsmappen".into(),
        keys: "Ctrl+Shift+O".into(),
        why: None,
    };
    ctx.global_style_mut(|style| {
        style
            .text_styles
            .insert(egui::TextStyle::Button, egui::FontId::proportional(26.0));
        style
            .text_styles
            .insert(egui::TextStyle::Small, egui::FontId::proportional(20.0));
    });
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(320.0, 240.0),
            )),
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let width = ui.available_width();
                ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                    let style = RowStyle::new(ui);
                    let response = style.show(ui, &row, false);
                    assert!(
                        (response.rect.width() - width).abs() <= 2.0,
                        "{:?}",
                        response.rect
                    );
                    assert!(
                        (response.rect.height() - style.height).abs() <= 2.0,
                        "{:?}",
                        response.rect
                    );
                });
            });
        },
    );
    out.textures_delta.clear();
    let tree = out.platform_output.accesskit_update.unwrap();
    assert!(
        tree.nodes
            .iter()
            .any(|(_, n)| n.label().is_some_and(|label| label.contains(&row.name)))
    );
}

/// It can stay open now, so it must not eat the table's arrow keys meanwhile.
#[test]
fn keys_stay_with_the_app_once_the_box_lost_focus() {
    let (mut app, ctx) = opened("");
    click(&mut app, &ctx, OUTSIDE);
    assert!(!ctx.memory(|m| m.has_focus(field_id())));

    step(&mut app, &ctx, key(egui::Key::ArrowDown));
    assert_eq!(app.command_search.as_ref().unwrap().selected, 0);
    step(&mut app, &ctx, key(egui::Key::Enter));
    assert!(app.command_search.is_some(), "Enter ran a command");
    step(&mut app, &ctx, key(egui::Key::Escape));
    assert!(app.command_search.is_some(), "Escape closed it");
}

#[test]
fn opening_it_again_brings_it_back_with_what_was_typed() {
    let (mut app, ctx) = opened("new");
    ctx.data_mut(|d| d.insert_temp(size_key(), DialogSize::Minimized));
    click(&mut app, &ctx, OUTSIDE);
    assert!(!ctx.memory(|m| m.has_focus(field_id())));

    app.open_command_search(&ctx);
    settle(&mut app, &ctx);

    assert_eq!(app.command_search.as_ref().unwrap().query, "new");
    assert!(ctx.memory(|m| m.has_focus(field_id())));
    assert!(matches!(
        ctx.data(|d| d.get_temp::<DialogSize>(size_key())),
        Some(DialogSize::Normal)
    ));
}

/// A feature inside a dialog is found by its own name, in the active language
/// and in English, and says which command opens it.
#[test]
fn a_feature_inside_a_dialog_is_listed_under_its_own_name() {
    let (app, _) = opened("");
    for (query, action) in [
        ("seasonality", SA::OpenChart),
        ("chosen places", SA::MultiSearch),
        ("pareto", SA::OpenChart),
        ("working days", SA::OpenTimeCalc),
        ("word pairs", SA::ColumnValueFrequency),
        ("neighbours", SA::OpenOutliers),
        ("abc class", SA::OpenCalculatedColumn),
        ("visit number", SA::OpenCalculatedColumn),
        ("previous row", SA::OpenCalculatedColumn),
        ("currency", SA::OpenReferenceData),
        ("inflation", SA::OpenReferenceData),
        ("colour entire row", SA::OpenConditionalFormat),
        ("load row rules", SA::OpenConditionalFormat),
        ("save row rules", SA::OpenConditionalFormat),
        ("add condition", SA::OpenConditionalFormat),
        ("colour overview", SA::OpenColumnFilter),
        ("join preview", SA::OpenJoin),
        ("postcode", SA::OpenReferenceData),
        ("NUTS", SA::OpenReferenceData),
        ("Kreisschlüssel", SA::OpenReferenceData),
        ("ticked tables", SA::OpenFile),
        ("before the assistant uses", SA::OpenSettings),
        ("change the order", SA::OpenSettings),
        ("copy hidden columns", SA::OpenSettings),
        ("matching rows", SA::SaveTableToDb),
        ("test connection", SA::OpenSettings),
        ("subfolders", SA::Libraries),
        ("objects listed in a cloud folder", SA::OpenSettings),
        ("one source", SA::OpenSettings),
        ("keep a fetched table", SA::OpenSettings),
        ("size limit for fetched tables", SA::OpenSettings),
        ("folder for fetched tables", SA::OpenSettings),
        ("keep fetched tables when DBMaster closes", SA::OpenSettings),
        ("example values", SA::OpenSettings),
        ("questions ask remembers", SA::OpenSettings),
        ("hmac", SA::OpenSettings),
        ("mark problems", SA::OpenSettings),
        ("open as table", SA::CompareSelectedTabs),
        ("excel pivot", SA::OpenPivot),
        ("hugging face", SA::OpenSettings),
        ("text recognition", SA::OpenSettings),
        ("ocr", SA::OpenSettings),
        ("xrechnung", SA::OpenFile),
        ("zugferd", SA::OpenFile),
        ("e-invoice", SA::OpenFile),
        ("custom order", SA::OpenMultiSort),
        ("add as library", SA::Libraries),
        ("several tables", SA::OpenFile),
        ("merged cells", SA::OpenFile),
        ("run on", SA::ToggleSqlPanel),
        ("nosql", SA::ToggleSqlPanel),
        ("mongodb", SA::ToggleSqlPanel),
        ("hide", SA::ToggleDbBrowser),
        ("hide", SA::ToggleCloudBrowser),
        ("hide", SA::ToggleSqlPanel),
        ("billing project", SA::OpenSettings),
        ("password over plain http", SA::OpenSettings),
    ] {
        let rows = app.command_rows(query);
        let row = rows
            .iter()
            .find(|r| r.action == action)
            .unwrap_or_else(|| panic!("{query} finds nothing"));
        assert_eq!(row.place, action.display_name(), "{query}");
    }
}

/// Every database engine is found by its name, as Settings, where its
/// connection is made (the five added 2026-11-30 and the five of 0.23.0
/// among them).
#[test]
fn every_database_engine_is_found_by_name() {
    let (app, _) = opened("");
    for engine in dbmaster::db::DbEngine::ALL {
        let rows = app.command_rows(engine.label());
        let row = rows
            .iter()
            .find(|r| r.action == SA::OpenSettings && r.name == engine.label())
            .unwrap_or_else(|| panic!("{} finds nothing", engine.label()));
        assert_eq!(row.place, SA::OpenSettings.display_name());
    }
    for query in [
        "cockroach",
        "yugabyte",
        "hana",
        "mongodb",
        "cassandra",
        "elasticsearch",
        "opensearch",
        "dynamodb",
        "cosmos",
        "firestore",
    ] {
        assert!(
            app.command_rows(query)
                .iter()
                .any(|r| r.action == SA::OpenSettings),
            "{query} finds nothing"
        );
    }
}

/// A typo in `INSIDE` would list the raw key as a command name: `t` hands
/// back the key itself when no catalogue has it. (Not "contains a dot": a
/// name like "Open as table..." has dots of its own.)
#[test]
fn every_inside_name_is_a_real_key() {
    // A missing key comes back as itself; a real name may end in "...".
    for &(key, _) in INSIDE {
        assert_ne!(t(key), key, "{key} does not resolve");
    }
}

/// Typing the name of a feature added on 2026-11-18 finds its command.
#[test]
fn fit_columns_and_tab_colour_are_found_by_name() {
    let (app, _) = opened("");
    for (query, action) in [
        ("fit columns", SA::FitSqlResultColumns),
        ("tab colour", SA::NextTabColour),
        ("clear recent files", SA::ClearRecentFiles),
        ("kev", SA::OpenSettings),
        ("laya", SA::OpenSettings),
    ] {
        assert!(
            app.command_rows(query).iter().any(|r| r.action == action),
            "{query} finds nothing"
        );
    }
}

#[test]
fn fill_down_is_discoverable_and_runs_on_an_editable_visible_selection() {
    let (mut app, ctx) = opened("fill down values");
    let row = |app: &OctaApp| {
        app.command_rows("fill down values")
            .into_iter()
            .find(|row| row.action == SA::FillDown)
            .expect("Fill down values is findable")
    };
    assert!(row(&app).why.is_some());
    app.open_new_table_tab(1, 3);
    let tab = &mut app.tabs[app.active_tab];
    tab.table.rows[0][0] = dbmaster::data::CellValue::Int(23);
    tab.table_state.selected_cells.extend([(0, 0), (2, 0)]);
    app.recompute_filter();
    assert!(row(&app).why.is_none());
    app.readonly_mode = true;
    assert!(row(&app).why.is_some());
    app.readonly_mode = false;
    settle(&mut app, &ctx);
    step(&mut app, &ctx, key(egui::Key::Enter));
    settle(&mut app, &ctx);
    let table = &app.tabs[app.active_tab].table;
    assert_eq!(table.get(1, 0), Some(&dbmaster::data::CellValue::Null));
    assert_eq!(table.get(2, 0), Some(&dbmaster::data::CellValue::Int(23)));
    assert_eq!(table.undo_stack.len(), 1);
    assert!(SA::FillDown.default_combo().key.is_none());
    assert_eq!(SA::DuplicateRow.default_combo().key, Some(egui::Key::D));
}

#[test]
fn fill_right_command_is_discoverable_and_keeps_reload_bound() {
    let (mut app, ctx) = opened("fill right values");
    let row = |app: &OctaApp| {
        app.command_rows("fill right values")
            .into_iter()
            .find(|item| item.action == SA::FillRight)
            .expect("Fill right values is findable")
    };
    assert!(row(&app).why.is_some());
    app.open_new_table_tab(3, 1);
    let tab = &mut app.tabs[app.active_tab];
    let value = dbmaster::data::CellValue::Int(42);
    tab.table.rows[0][0] = value.clone();
    tab.table_state.selected_cells.extend([(0, 0), (0, 2)]);
    app.recompute_filter();
    assert!(row(&app).why.is_none());
    app.readonly_mode = true;
    assert!(row(&app).why.is_some());
    app.readonly_mode = false;
    settle(&mut app, &ctx);
    step(&mut app, &ctx, key(egui::Key::Enter));
    settle(&mut app, &ctx);
    let table = &app.tabs[app.active_tab].table;
    assert_eq!(table.get(0, 1), Some(&dbmaster::data::CellValue::Null));
    assert_eq!(table.get(0, 2), Some(&value));
    assert_eq!(table.undo_stack.len(), 1);
    assert!(SA::FillRight.default_combo().key.is_none());
    assert_eq!(SA::ReloadFile.default_combo().key, Some(egui::Key::R));
}

#[test]
fn formula_examples_command_opens_the_picker_without_writing_cells() {
    let (mut app, ctx) = opened("formula examples");
    let row = |app: &OctaApp| {
        app.command_rows("formula examples")
            .into_iter()
            .find(|item| item.action == SA::OpenFormulaExamples)
            .expect("examples action must be findable")
    };
    assert!(row(&app).why.is_some());
    app.open_new_table_tab(2, 3);
    assert!(row(&app).why.is_none());
    app.readonly_mode = true;
    assert!(row(&app).why.is_some());
    app.readonly_mode = false;
    settle(&mut app, &ctx);
    step(&mut app, &ctx, key(egui::Key::Enter));
    settle(&mut app, &ctx);
    let tab = &app.tabs[app.active_tab];
    assert!(tab.show_add_column_dialog);
    assert!(tab.new_col_examples.is_some());
    assert_eq!(tab.table.col_count(), 2);
    assert!(tab.table.edits.is_empty());
    assert!(tab.table.undo_stack.is_empty());
}

#[test]
fn focus_guides_command_toggles_in_read_only_and_is_local_to_one_tab() {
    let (mut app, ctx) = opened("focus cell guides");
    let checked_command = |app: &OctaApp| {
        app.command_rows("focus cell guides")
            .into_iter()
            .find(|item| item.action == SA::ToggleFocusGuides)
            .expect("Focus cell guides command")
    };
    assert_eq!(checked_command(&app).why, Some(t("greyed.need_table")));
    assert_eq!(SA::ToggleFocusGuides.place_key(), "menu.view");
    assert!(SA::ToggleFocusGuides.default_combo().key.is_none());
    app.open_new_table_tab(3, 4);
    let focused_tab = app.active_tab;
    app.tabs[focused_tab].table_state.selected_cell = Some((2, 1));
    app.readonly_mode = true;
    assert!(checked_command(&app).why.is_none());
    settle(&mut app, &ctx);
    step(&mut app, &ctx, key(egui::Key::Enter));
    settle(&mut app, &ctx);
    let tab = &app.tabs[focused_tab];
    assert!(tab.table_state.focus_guides);
    assert_eq!(tab.table_state.selected_cell, Some((2, 1)));
    assert!(tab.table.edits.is_empty() && tab.table.undo_stack.is_empty());
    assert!(app.command_search.is_none());

    app.open_new_table_tab(3, 4);
    assert_ne!(app.active_tab, focused_tab);
    assert!(!app.tabs[app.active_tab].table_state.focus_guides);
    assert!(app.tabs[focused_tab].table_state.focus_guides);
    app.active_tab = focused_tab;
    app.open_command_search(&ctx);
    app.command_search.as_mut().unwrap().query = t("view_menu.focus_guides");
    settle(&mut app, &ctx);
    step(&mut app, &ctx, key(egui::Key::Enter));
    settle(&mut app, &ctx);
    assert!(!app.tabs[focused_tab].table_state.focus_guides);
}

#[test]
fn focus_guides_menu_dispatch_refuses_non_table_views_without_changing_state() {
    use egui::accesskit::Toggled;
    use dbmaster::data::ViewMode;
    let (mut app, _) = opened("focus cell guides");
    app.command_search = None;
    app.open_new_table_tab(3, 4);
    let active = app.active_tab;
    app.readonly_mode = true;
    let frame = |app: &mut OctaApp, ctx: &egui::Context, events| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1400.0, 900.0),
                )),
                events,
                ..Default::default()
            },
            |ui| app.render_toolbar(ui),
        );
        output.textures_delta.clear();
        output
    };
    let position = |frame: &egui::FullOutput, name: &str| {
        frame.shapes.iter().find_map(|item| match &item.shape {
            egui::Shape::Text(text) if text.galley.text() == name => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
    };
    let label = t("view_menu.focus_guides");
    for (mode, expected_enabled, checked) in [
        (ViewMode::Raw, false, false),
        (ViewMode::Table, true, false),
        (ViewMode::Table, true, true),
    ] {
        app.tabs[active].view_mode = mode;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        frame(&mut app, &ctx, vec![]);
        frame(&mut app, &ctx, vec![]);
        let toolbar = frame(&mut app, &ctx, vec![]);
        let Some(at) = position(&toolbar, &t("menu.view")) else {
            panic!("view menu button must be painted");
        };
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
        frame(&mut app, &ctx, pointer(at, true));
        let released = frame(&mut app, &ctx, pointer(at, false));
        let laying_out = frame(&mut app, &ctx, vec![]);
        let settled = frame(&mut app, &ctx, vec![]);
        // The popup is inert in its first layout pass. AccessKit sends
        // deltas, so read the most recent node, not the first report.
        let check = [&settled, &laying_out, &released]
            .iter()
            .filter_map(|frame| frame.platform_output.accesskit_update.as_ref())
            .flat_map(|tree| &tree.nodes)
            .find(|(_, node)| node.label() == Some(label.as_str()))
            .expect("Focus cell guides checkbox present in View");
        assert_eq!(
            !check.1.is_disabled(),
            expected_enabled,
            "{mode:?}, checked {checked}"
        );
        assert_eq!(
            check.1.toggled(),
            Some(if checked {
                Toggled::True
            } else {
                Toggled::False
            })
        );
        let entry = position(&settled, &label).expect("Focus cell guides label painted");
        frame(&mut app, &ctx, vec![egui::Event::PointerMoved(entry)]);
        frame(&mut app, &ctx, pointer(entry, true));
        frame(&mut app, &ctx, pointer(entry, false));
        assert_eq!(
            app.tabs[active].table_state.focus_guides,
            expected_enabled && !checked
        );
        if !expected_enabled {
            // A disabled menu row must remain visible; dismiss the menu
            // before the next View state is tested.
            frame(&mut app, &ctx, key(egui::Key::Escape));
            assert_eq!(
                app.command_unavailable(SA::ToggleFocusGuides),
                Some(t("greyed.need_table_view"))
            );
        }
    }
    assert!(app.tabs[active].table.undo_stack.is_empty());
}

#[test]
fn keyboard_quick_filter_preserves_focus_and_only_replaces_the_active_column() {
    use dbmaster::data::{CellValue as Cell, ColumnInfo};
    let (mut app, ctx) = opened("");
    app.command_search = None;
    app.readonly_mode = true;
    let tab = &mut app.tabs[0];
    tab.table.columns = ["item", "warehouse"]
        .map(|name| ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        })
        .into();
    tab.table.rows = [
        ("A.01", "East"),
        ("A.01", "West"),
        ("A-01", "West"),
        ("A.01", "West"),
    ]
    .map(|(sku, warehouse)| vec![Cell::String(sku.into()), Cell::String(warehouse.into())])
    .into();
    let original = tab.table.rows.clone();
    tab.table_state.selected_cell = Some((1, 0));
    tab.column_filters
        .insert(0, ["A.01".into(), "A-01".into()].into());
    tab.column_filters.insert(1, ["West".into()].into());
    app.recompute_filter();
    assert_eq!(app.tabs[0].filtered_rows, [1, 2, 3]);
    ctx.memory_mut(|m| m.request_focus(other_field()));
    app.open_command_search(&ctx);
    let label = t("dialog.vf_filter_to_value");
    app.command_search.as_mut().unwrap().query = label.clone();
    settle(&mut app, &ctx);
    let rows = app.command_rows(&label);
    assert_eq!(rows[0].action, SA::FilterToCellValue);
    assert!(rows[0].why.is_none());
    step(&mut app, &ctx, key(egui::Key::Enter));
    settle(&mut app, &ctx);
    assert!(app.command_search.is_none());
    assert!(ctx.memory(|m| m.has_focus(other_field())));
    assert_eq!(app.tabs[0].column_filters[&0], ["A.01".into()].into());
    assert_eq!(app.tabs[0].column_filters[&1], ["West".into()].into());
    app.recompute_filter();
    assert_eq!(app.tabs[0].filtered_rows, [1, 3]);
    assert_eq!(app.tabs[0].table.rows, original);
    assert!(app.tabs[0].table.edits.is_empty() && app.tabs[0].table.undo_stack.is_empty());
    app.filter_to_selected_cell();
    assert!(
        !app.tabs[0].filter_dirty,
        "reapplying the same value must not repeat the filter"
    );
}

#[test]
fn quick_filter_does_not_use_a_hidden_or_non_table_selection() {
    use dbmaster::data::ViewMode;
    let (mut app, _) = opened("");
    app.tabs[0] = crate::app::db_view::tests::db_tab();
    app.tabs[0].db_origin = None;
    app.recompute_filter();
    assert!(app.command_unavailable(SA::FilterToCellValue).is_some());
    app.tabs[0].table_state.selected_cell = Some((0, 1));
    app.tabs[0].hidden_columns.insert(1);
    assert!(app.command_unavailable(SA::FilterToCellValue).is_some());
    app.filter_to_selected_cell();
    assert!(app.tabs[0].column_filters.is_empty());
    app.tabs[0].hidden_columns.clear();
    app.tabs[0].filtered_rows.clear();
    assert!(app.command_unavailable(SA::FilterToCellValue).is_some());
    app.recompute_filter();
    assert!(app.command_unavailable(SA::FilterToCellValue).is_none());
    app.tabs[0].view_mode = ViewMode::Raw;
    assert_eq!(
        app.command_unavailable(SA::FilterToCellValue),
        Some(t("greyed.need_table_view"))
    );
    app.filter_to_selected_cell();
    assert!(app.tabs[0].column_filters.is_empty());
}

#[test]
fn database_quick_filter_uses_the_existing_exact_value_route_and_preserves_typed_fallback() {
    use dbmaster::data::CellValue;
    use dbmaster::db::pushdown::view::ViewFilter;
    let (mut app, _) = opened("");
    app.tabs[0] = crate::app::db_view::tests::db_tab();
    app.settings.db_connections = vec![crate::app::db_view::tests::conn()];
    app.settings.db_pushdown = true;
    app.tabs[0].table.total_rows = Some(10_000);
    app.tabs[0].table.rows[0][0] = CellValue::String("D'Azur".into());
    app.tabs[0].filtered_rows = vec![0];
    app.tabs[0].table_state.selected_cell = Some((0, 1));
    assert_eq!(
        app.command_unavailable(SA::FilterToCellValue),
        Some(t("facet.from_cell_list_hint"))
    );
    app.filter_to_selected_cell();
    assert!(app.tabs[0].column_filters.is_empty());
    app.tabs[0].table_state.selected_cell = Some((0, 0));
    app.filter_to_selected_cell();
    let (view, _) = crate::app::db_view::wanted_view(&app.tabs[0], false);
    assert_eq!(
        view.filters,
        vec![ViewFilter::Values {
            column: "name".into(),
            values: vec!["D'Azur".into()]
        }]
    );
    let condition = view.where_sql(dbmaster::db::DbEngine::Postgres).unwrap();
    assert!(condition.contains("D''Azur"), "{condition}");
    assert!(app.tabs[0].table.edits.is_empty());
}

#[test]
fn keyboard_select_blanks_returns_focus_and_leaves_other_tabs_unchanged() {
    use dbmaster::data::CellValue;
    let (mut app, ctx) = opened("");
    app.command_search = None;
    app.tabs[0] = crate::app::db_view::tests::db_tab();
    app.tabs[0].db_origin = None;
    app.tabs[0].table.rows[0][0] = CellValue::Null;
    let mut other = crate::app::db_view::tests::db_tab();
    other.db_origin = None;
    other.table_state.selected_cell = Some((0, 1));
    app.tabs.push(other);
    app.recompute_filter();
    ctx.memory_mut(|m| m.request_focus(other_field()));
    app.open_command_search(&ctx);
    let command = t("search_menu.select_blanks");
    app.command_search.as_mut().unwrap().query = command.clone();
    settle(&mut app, &ctx);
    assert_eq!(app.command_rows(&command)[0].action, SA::SelectBlanks);
    assert!(app.command_unavailable(SA::SelectBlanks).is_none());
    step(&mut app, &ctx, key(egui::Key::Enter));
    settle(&mut app, &ctx);
    assert!(app.command_search.is_none());
    assert!(ctx.memory(|m| m.has_focus(other_field())));
    assert_eq!(app.tabs[0].table_state.selected_cells, [(0, 0)].into());
    assert_eq!(app.tabs[1].table_state.selected_cell, Some((0, 1)));
    assert!(app.tabs[1].table_state.selected_cells.is_empty());
    assert!(app.tabs[0].table.edits.is_empty());
    app.tabs[0].view_mode = dbmaster::data::ViewMode::Raw;
    assert_eq!(
        app.command_unavailable(SA::SelectBlanks),
        Some(t("greyed.need_table_view"))
    );
}

#[test]
fn frequency_result_table_is_discoverable() {
    let (app, _) = opened("");
    let rows = app.command_rows("frequency report as table");
    assert!(
        rows.iter()
            .any(|row| row.action == SA::ColumnValueFrequency)
    );
}

#[test]
fn pivot_source_rows_are_findable_and_say_why_they_are_unavailable() {
    let (app, _) = opened("");
    let rows = app.command_rows("pivot source");
    let row = rows
        .iter()
        .find(|row| row.action == SA::ShowPivotSource)
        .expect("listed");
    // An ordinary table is no pivot result: listed, but greyed with a reason.
    assert!(row.why.is_some());
    assert!(app.selected_pivot_source().is_err());
}

#[test]
fn reduce_motion_is_findable_in_settings() {
    let (app, _) = opened("");
    assert!(
        app.command_rows("reduce motion")
            .iter()
            .any(|row| row.action == SA::OpenSettings)
    );
}

#[test]
fn a_recipe_without_data_is_findable_in_the_recipe_panel() {
    let (app, _) = opened("");
    let label = t("recipe.save_shared");
    for query in [label.as_str(), "without data"] {
        assert!(
            app.command_rows(query)
                .iter()
                .any(|row| row.action == SA::ToggleRecipePanel),
            "{query}"
        );
    }
}

#[test]
fn rule_priority_is_findable_in_conditional_formatting() {
    let (app, _) = opened("");
    let label = t("dialog.cnf_priority");
    for query in [label.as_str(), "rule priority"] {
        assert!(
            app.command_rows(query)
                .iter()
                .any(|row| row.action == SA::OpenConditionalFormat),
            "{query}"
        );
    }
}

#[test]
fn target_line_is_findable_in_chart_controls() {
    let (app, _) = opened("");
    let label = t("chart.target_line");
    for query in [label.as_str(), "target line"] {
        assert!(
            app.command_rows(query)
                .iter()
                .any(|row| row.action == SA::OpenChart),
            "{query}"
        );
    }
}

#[test]
fn split_column_is_findable_in_transform() {
    let (app, _) = opened("");
    assert!(
        app.command_rows("split column")
            .iter()
            .any(|row| row.action == SA::OpenTransform)
    );
}

#[test]
fn fill_selection_command_opens_the_review_and_is_disabled_in_readonly() {
    let (mut app, ctx) = opened("");
    app.tabs[0] = crate::app::db_view::tests::db_tab();
    app.tabs[0].db_origin = None;
    app.tabs[0].table_state.selected_cell = Some((0, 0));
    app.recompute_filter();
    let label = t("edit_menu.fill_value");
    app.command_search.as_mut().unwrap().query = label.clone();
    settle(&mut app, &ctx);
    assert_eq!(app.command_rows(&label)[0].action, SA::FillSelectedValue);
    app.readonly_mode = true;
    assert!(app.command_unavailable(SA::FillSelectedValue).is_some());
    app.readonly_mode = false;
    step(&mut app, &ctx, key(egui::Key::Enter));
    settle(&mut app, &ctx);
    assert!(app.command_search.is_none());
    assert!(app.value_fill.is_some());
    assert!(app.tabs[0].table.edits.is_empty());
}

#[test]
fn exact_formula_names_open_the_matched_example_without_overwriting_the_draft() {
    let (mut app, ctx) = opened("");
    assert!(app.command_rows("").iter().all(|row| row.example.is_none()));
    assert!(
        app.command_rows("rm")
            .iter()
            .all(|row| row.example.is_none())
    );
    for (query, expected) in [
        ("pmt", "PMT"),
        ("=rmz", "PMT"),
        ("bw", "PV"),
        ("FV", "FV"),
        ("zw", "FV"),
        (" länge ", "LEN"),
    ] {
        let rows = app.command_rows(query);
        let row = rows.first().expect("exact recipe is advertised");
        assert_eq!(row.action, SA::OpenFormulaExamples);
        assert_eq!(row.example, Some(expected));
        assert!(row.why.is_some());
    }
    app.open_new_table_tab(2, 3);
    app.tabs[app.active_tab].show_add_column_dialog = true;
    app.tabs[app.active_tab].new_col_formula = "=7".into();
    app.readonly_mode = true;
    assert!(app.command_rows("=rmz")[0].why.is_some());
    app.readonly_mode = false;
    assert!(app.command_rows("=rmz")[0].why.is_none());
    settle(&mut app, &ctx);
    step(&mut app, &ctx, vec![egui::Event::Text("=rmz".into())]);
    step(&mut app, &ctx, key(egui::Key::Enter));
    settle(&mut app, &ctx);
    assert!(app.command_search.is_none());
    let tab = &app.tabs[app.active_tab];
    assert_eq!(tab.new_col_formula, "=7");
    assert!(tab.new_col_examples.is_some());
    let mut frame = || {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 800.0),
            )),
            ..Default::default()
        };
        let mut result = ctx.run_ui(input, |ui| {
            super::super::dialogs::add_column::render_add_column_dialog(&mut app, ui.ctx())
        });
        result.textures_delta.clear();
        result
    };
    // Both the Insert Column window and its nested modal need a sizing pass.
    frame();
    frame();
    let result = frame();
    let text: Vec<_> = result
        .shapes
        .iter()
        .filter_map(|item| match &item.shape {
            egui::Shape::Text(text) if item.clip_rect.intersects(text.visual_bounding_rect()) => {
                Some(text.galley.text())
            }
            _ => None,
        })
        .collect();
    assert!(text.contains(&"PMT / RMZ"), "{text:?}");
    assert!(!text.contains(&"PV / BW"), "{text:?}");
    let tab = &app.tabs[app.active_tab];
    let search = egui::Id::new(("dbviewy_formula_examples", tab.id)).with("query");
    assert!(ctx.memory(|memory| memory.has_focus(search)));
    assert_eq!(tab.new_col_formula, "=7");
    assert_eq!(tab.table.col_count(), 2);
    assert!(tab.table.edits.is_empty());
    assert!(tab.table.undo_stack.is_empty());
}

#[test]
fn keyboard_colour_filter_uses_the_selected_sample_and_preserves_the_value_filter() {
    use dbmaster::data::{CellValue as Cell, ColumnInfo, MarkColor, MarkKey};
    let (mut app, ctx) = opened("");
    app.command_search = None;
    app.readonly_mode = true;
    let tab = &mut app.tabs[0];
    tab.table.columns = ["Status", "Team"]
        .map(|name| ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        })
        .into();
    tab.table.rows = [("Overdue", "A"), ("Overdue", "B"), ("Paid", "A")]
        .map(|(status, team)| vec![Cell::String(status.into()), Cell::String(team.into())])
        .into();
    tab.table.set_mark(MarkKey::Row(0), MarkColor::Red);
    tab.table.set_mark(MarkKey::Row(1), MarkColor::Red);
    tab.table.set_mark(MarkKey::Cell(2, 1), MarkColor::Red);
    tab.column_filters.insert(1, ["A".into()].into());
    tab.table_state.selected_cell = Some((0, 0));
    let original = tab.table.rows.clone();
    let marks = tab.table.marks.clone();
    app.recompute_filter();
    assert_eq!(app.tabs[0].filtered_rows, [0, 2]);

    ctx.memory_mut(|m| m.request_focus(other_field()));
    app.open_command_search(&ctx);
    let label = t("facet.by_colour");
    app.command_search.as_mut().unwrap().query = label.clone();
    settle(&mut app, &ctx);
    let rows = app.command_rows(&label);
    assert_eq!(rows[0].action, SA::FilterByCellColour);
    assert!(rows[0].why.is_none());
    step(&mut app, &ctx, key(egui::Key::Enter));
    settle(&mut app, &ctx);
    assert!(ctx.memory(|m| m.has_focus(other_field())));
    app.recompute_filter();
    let tab = &app.tabs[0];
    assert_eq!(tab.colour_filters.get(&0), Some(&MarkColor::Red));
    assert_eq!(tab.column_filters.get(&1), Some(&["A".into()].into()));
    assert_eq!(tab.filtered_rows, [0]);
    assert_eq!(tab.table.rows, original);
    assert_eq!(tab.table.marks, marks);
    app.filter_to_selected_cell_colour();
    assert!(!app.tabs[0].filter_dirty);
}

#[test]
fn named_views_are_findable_and_explain_when_they_are_unavailable() {
    let (mut app, _) = opened("named views");
    let row = |app: &OctaApp| {
        app.command_rows("named views")
            .into_iter()
            .find(|item| item.action == SA::OpenNamedViews)
            .expect("named views in Find a command")
    };
    assert_eq!(row(&app).why, Some(t("greyed.need_table")));
    app.open_new_table_tab(2, 2);
    assert_eq!(row(&app).why, Some(t("greyed.named_views_local_only")));
    app.tabs[app.active_tab].table.source_path = Some("cases.csv".into());
    assert!(row(&app).why.is_none());
    assert!(SA::OpenNamedViews.default_combo().key.is_none());
}

fn lead_app() -> (OctaApp, egui::Context) {
    use dbmaster::data::{CellValue, ColumnInfo, DataTable};
    let (mut app, ctx) = opened("lead contacts");
    app.command_search = None;
    ctx.enable_accesskit();
    app.settings.show_row_numbers = false;
    app.readonly_mode = true;
    let tab = &mut app.tabs[0];
    let mut table = DataTable::empty();
    table.columns = ["company", "website", "notes"]
        .map(|name| ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        })
        .to_vec();
    table.rows = [
        ["wrong", "https://wrong.example.org", ""],
        ["wanted", "HTTPS://right.example.org", "ignored@example.org"],
    ]
    .map(|row| row.map(|value| CellValue::String(value.into())).to_vec())
    .to_vec();
    tab.table = table;
    tab.filtered_rows = vec![1];
    tab.table_state.selected_cell = Some((1, 0));
    (app, ctx)
}

fn lead_frame(
    app: &mut OctaApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(900.0, 650.0),
        )),
        events,
        ..Default::default()
    };
    let mut text = String::new();
    let mut output = ctx.run_ui(input, |ui| {
        dbmaster::ui::shortcuts::begin_frame();
        app.handle_shortcuts(ui.ctx());
        ui.add(egui::TextEdit::singleline(&mut text).id(other_field()));
        app.render_row_links(ui.ctx());
        app.render_command_search(ui.ctx());
    });
    output.textures_delta.clear();
    output
}

fn urls(output: &egui::FullOutput) -> Vec<&str> {
    output
        .platform_output
        .commands
        .iter()
        .filter_map(|cmd| match cmd {
            egui::OutputCommand::OpenUrl(url) => Some(url.url.as_str()),
            _ => None,
        })
        .collect()
}

fn lead_picker_from_palette(app: &mut OctaApp, ctx: &egui::Context) -> egui::FullOutput {
    ctx.memory_mut(|m| m.request_focus(other_field()));
    app.open_command_search(ctx);
    app.command_search.as_mut().unwrap().query = "lead contacts".into();
    for _ in 0..3 {
        assert!(urls(&lead_frame(app, ctx, vec![])).is_empty());
    }
    let found = app.command_rows("lead contacts");
    assert_eq!(found[0].action, SA::OpenRowLinks);
    assert!(found[0].why.is_none());
    assert!(urls(&lead_frame(app, ctx, key(egui::Key::Enter))).is_empty());
    assert!(app.command_search.is_none());
    let out = lead_frame(app, ctx, vec![]);
    assert!(crate::app::lead_row_links::picker_open(ctx));
    assert!(urls(&out).is_empty());
    out
}

#[test]
fn lead_contacts_command_chooses_filtered_row_without_numbers_via_tab_and_enter() {
    let (mut app, ctx) = lead_app();
    let opened = lead_picker_from_palette(&mut app, &ctx);
    let nodes = &opened
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    assert!(
        nodes
            .iter()
            .any(|(_, node)| node.label() == Some("HTTPS://right.example.org"))
    );
    assert!(!nodes.iter().any(|(_, node)| {
        ["https://wrong.example.org", "ignored@example.org"]
            .contains(&node.label().unwrap_or_default())
    }));
    assert!(urls(&lead_frame(&mut app, &ctx, key(egui::Key::Tab))).is_empty());
    let out = lead_frame(&mut app, &ctx, key(egui::Key::Enter));
    assert_eq!(urls(&out), ["HTTPS://right.example.org"]);
    assert!(!crate::app::lead_row_links::picker_open(&ctx));
    assert!(ctx.memory(|m| m.has_focus(other_field())));
    assert!(app.tabs[0].table.edits.is_empty());
}

#[test]
fn lead_contacts_command_rejects_ambiguous_or_stale_rows_and_restores_focus() {
    let (mut app, ctx) = lead_app();
    app.tabs[0].table_state.selected_rows = [0, 1].into_iter().collect();
    assert_eq!(
        app.command_unavailable(SA::OpenRowLinks),
        Some(t("row_links.select_one"))
    );
    app.tabs[0].table_state.selected_rows.clear();
    lead_picker_from_palette(&mut app, &ctx);
    assert!(urls(&lead_frame(&mut app, &ctx, key(egui::Key::Escape))).is_empty());
    assert!(!crate::app::lead_row_links::picker_open(&ctx));
    assert!(ctx.memory(|m| m.has_focus(other_field())));

    app.open_row_links(&ctx);
    assert!(urls(&lead_frame(&mut app, &ctx, vec![])).is_empty());
    assert!(urls(&lead_frame(&mut app, &ctx, key(egui::Key::Tab))).is_empty());
    app.tabs[0].table.row_offset = 200;
    let out = lead_frame(&mut app, &ctx, key(egui::Key::Enter));
    assert!(urls(&out).is_empty());
    assert!(!crate::app::lead_row_links::picker_open(&ctx));
}

/// The cell menu's File entries (2026-11-26), found by what they do.
#[test]
fn the_cell_file_entries_are_found_by_name() {
    let (app, _) = opened("");
    for (query, action) in [
        ("open file", SA::OpenCellFile),
        ("file manager", SA::RevealCellFile),
        ("file in new tab", SA::OpenCellFileInTab),
        ("file path", SA::CopyCellFilePath),
    ] {
        assert!(
            app.command_rows(query).iter().any(|r| r.action == action),
            "{query} finds nothing"
        );
    }
}

/// Libraries (2026-11-27), found by its name and by what it is for.
#[test]
fn libraries_are_found_by_name() {
    let (app, _) = opened("");
    for query in ["libraries", "library"] {
        assert!(
            app.command_rows(query)
                .iter()
                .any(|r| r.action == SA::Libraries),
            "{query} finds nothing"
        );
    }
}

/// The SQL panel's Libraries button (2026-11-27) is found by its name.
#[test]
fn the_libraries_button_is_found_by_name() {
    let (app, _) = opened("");
    assert!(
        app.command_rows("libraries")
            .iter()
            .any(|r| r.action == SA::ToggleSqlLibraries),
        "libraries finds nothing"
    );
}

#[test]
fn relationship_refresh_is_searchable_but_explains_when_there_is_no_recipe() {
    let (mut app, _ctx) = opened("check relationship changes");
    app.open_new_table_tab(2, 3);
    let row = app
        .command_rows("check relationship changes")
        .into_iter()
        .find(|row| row.action == SA::OpenRelatedRefresh)
        .expect("related refresh must appear in Find a command");
    assert_eq!(row.why, Some(t("related_refresh.need_recipe")));
    assert!(!app.tabs[app.active_tab].show_add_column_dialog);
}

#[test]
fn verified_lead_contact_is_findable_without_opening_a_mail_app() {
    let (mut app, _) = opened("");
    app.open_new_table_tab(2, 3);
    let name = t("lead_contact.title");
    assert!(
        app.command_rows(&name)
            .iter()
            .any(|row| row.action == SA::OpenLeadBatch && row.why.is_none())
    );
}

#[test]
fn more_lead_name_suggestions_are_findable_in_the_batch_panel() {
    let (mut app, _) = opened("");
    app.open_new_table_tab(2, 3);
    let name = t("lead_batch.more_names");
    assert!(
        app.command_rows(&name)
            .iter()
            .any(|row| row.action == SA::OpenLeadBatch && row.why.is_none())
    );
}

#[test]
fn lead_batch_status_filter_is_findable_in_the_batch_panel() {
    let (mut app, _) = opened("");
    app.open_new_table_tab(2, 3);
    let name = t("lead_batch.status_filter");
    assert!(
        app.command_rows(&name)
            .iter()
            .any(|row| row.action == SA::OpenLeadBatch && row.why.is_none())
    );
}

#[test]
fn lead_table_coverage_is_findable_in_the_lead_batch_panel() {
    let (mut app, _) = opened("");
    app.open_new_table_tab(2, 3);
    assert!(
        app.command_rows("search coverage")
            .iter()
            .any(|row| row.action == SA::OpenLeadBatch && row.why.is_none())
    );
}

#[test]
fn parquet_original_rows_are_findable_in_the_lead_batch_panel() {
    let (mut app, _) = opened("");
    app.open_new_table_tab(2, 3);
    app.readonly_mode = true;
    let hint = t("lead_parquet.title");
    assert!(
        app.command_rows(&hint)
            .iter()
            .any(|row| row.action == SA::OpenLeadBatch && row.why.is_none())
    );
}

#[test]
fn sqlite_original_rows_are_findable_in_the_lead_batch_panel() {
    let (mut app, _) = opened("");
    app.open_new_table_tab(2, 3);
    app.readonly_mode = true;
    let hint = t("lead_original.sqlite_title");
    assert!(
        app.command_rows(&hint)
            .iter()
            .any(|row| row.action == SA::OpenLeadBatch && row.why.is_none())
    );
    assert!(
        app.command_rows("sqlite original row")
            .iter()
            .any(|row| row.action == SA::OpenLeadBatch)
    );
    assert!(app.tabs[app.active_tab].table.edits.is_empty());
}

#[test]
fn lead_catalogue_scope_command_opens_the_editor_without_creating_a_table() {
    let query = t("lead_catalogue.use_scope");
    let (mut app, ctx) = opened(&query);
    assert!(app.command_rows(&query).iter().any(|row|
        row.hint_of == "lead_catalogue.use_scope" && row.why.is_none()));
    settle(&mut app, &ctx);
    step(&mut app, &ctx, key(egui::Key::Enter));
    settle(&mut app, &ctx);
    assert!(app.multi_search.visible);
    assert_eq!(app.tabs[app.active_tab].table.col_count(), 0);
}

#[test]
fn result_source_command_opens_lead_panel_without_starting_search() {
    let query = t("lead_result_source.title");
    let (mut app, ctx) = opened(&query);
    assert!(app.command_rows(&query).iter().any(|row|
        row.hint_of == "lead_result_source.title" && row.why.is_none()));
    settle(&mut app, &ctx);
    step(&mut app, &ctx, key(egui::Key::Enter));
    settle(&mut app, &ctx);
    assert!(app.multi_search.visible);
    assert_eq!(app.tabs[app.active_tab].table.col_count(), 0);
    let cancel = start_search_plan(&mut app);
    assert!(app.command_rows(&query).iter().any(|row|
        row.hint_of == "lead_result_source.title" && row.why.is_some()));
    app.open_lead_result_sources(&ctx);
    assert!(app.multi_search_running());
    assert!(!cancel.load(std::sync::atomic::Ordering::Relaxed));
    app.run_flow = None;
}

#[test]
fn lead_email_domain_command_opens_search_without_creating_a_tab() {
    let query = t("lead_email_domain.title");
    let (mut app, ctx) = opened(&query);
    assert!(app.command_rows(&query).iter().any(|row|
        row.hint_of == "lead_email_domain.title" && row.why.is_none()));
    settle(&mut app, &ctx);
    step(&mut app, &ctx, key(egui::Key::Enter));
    settle(&mut app, &ctx);
    assert!(app.multi_search.visible);
    assert_eq!(app.tabs[app.active_tab].table.col_count(), 0);
}

#[test]
fn lead_lookup_command_is_available_on_start_but_never_cancels_a_directory_scan() {
    let query = t("start.lead_lookup");
    let (mut app, ctx) = opened(&query);
    let lookup = |app: &OctaApp| {
        app.command_rows(&query).into_iter()
            .find(|row| row.hint_of == "start.lead_lookup")
            .expect("Lead lookup should be findable")
    };
    assert!(lookup(&app).why.is_none());
    assert!(lookup(&app).keys.is_empty());
    let cancel = start_search_plan(&mut app);
    assert!(lookup(&app).why.is_some());
    app.open_lead_search(&ctx);
    assert!(!app.multi_search.visible);
    assert!(app.multi_search_running());
    assert!(!cancel.load(std::sync::atomic::Ordering::Relaxed));
    app.run_flow = None;
    settle(&mut app, &ctx);
    step(&mut app, &ctx, key(egui::Key::Enter));
    settle(&mut app, &ctx);
    assert!(app.multi_search.visible);
    assert!(app.multi_search.focus_query);
    assert_eq!(app.tabs.len(), 1);
    assert_eq!(app.tabs[0].table.col_count(), 0);
    assert!(app.pending_open_queue.is_empty());

    app.open_lead_batch(&ctx);
    app.open_lead_search(&ctx);
    assert!(app.multi_search.visible);
    assert!(!app.multi_search.focus_query, "keep the existing batch form");
    assert!(app.pending_open_queue.is_empty());
}

#[test]
fn lead_batch_search_command_is_findable_without_enabling_editing() {
    let (mut app, ctx) = opened("lead batch search");
    let row = |app: &OctaApp| {
        app.command_rows("lead batch search")
            .into_iter()
            .find(|row| row.action == SA::OpenLeadBatch)
            .expect("batch lead search must be findable")
    };
    assert!(row(&app).why.is_none());
    assert!(app.command_rows(&t("lead_delimited.add_sources")).iter().any(|row| {
        row.action == SA::OpenLeadBatch && row.why.is_none()
    }));
    assert_eq!(app.tabs[app.active_tab].table.col_count(), 0);
    app.readonly_mode = true;
    assert!(row(&app).why.is_none());
    settle(&mut app, &ctx);
    step(&mut app, &ctx, key(egui::Key::Enter));
    settle(&mut app, &ctx);
    assert!(app.multi_search.visible);
    assert!(app.readonly_mode);
    assert!(app.tabs[app.active_tab].table.edits.is_empty());
    assert_eq!(app.tabs[app.active_tab].table.col_count(), 0);
}

#[test]
fn lead_review_export_command_opens_search_without_creating_a_tab() {
    let (mut app, ctx) = opened("lead review export");
    let row = |app: &OctaApp| {
        app.command_rows("lead review export")
            .into_iter()
            .find(|row| row.action == SA::OpenLeadReview)
            .expect("review export must be discoverable")
    };
    assert!(row(&app).why.is_some());
    app.open_new_table_tab(2, 3);
    let tabs_before = app.tabs.len();
    assert!(row(&app).why.is_none());
    settle(&mut app, &ctx);
    step(&mut app, &ctx, key(egui::Key::Enter));
    settle(&mut app, &ctx);
    assert!(app.multi_search.visible);
    assert_eq!(app.tabs.len(), tabs_before);
    assert!(app.tabs[app.active_tab].table.source_path.is_none());
}

#[test]
fn lead_candidate_comparison_command_opens_the_lead_search() {
    let (mut app, ctx) = opened("compare lead candidates");
    let row = |app: &OctaApp| {
        app.command_rows(&t("lead_compare.title"))
            .into_iter()
            .find(|row| row.action == SA::OpenLeadCompare)
            .expect("candidate comparison must be discoverable")
    };
    assert!(row(&app).why.is_none());
    let before = app.tabs.len();
    settle(&mut app, &ctx);
    step(&mut app, &ctx, key(egui::Key::Enter));
    settle(&mut app, &ctx);
    assert!(app.multi_search.visible);
    assert_eq!(app.tabs.len(), before);
}

#[test]
fn saved_lead_decisions_are_discoverable_without_a_source_open() {
    let (app, _) = opened("");
    for key in ["lead_decisions.save", "lead_decisions.manage"] {
        let rows = app.command_rows(&t(key));
        assert!(rows.iter().any(|row| row.action == SA::OpenLeadCompare
            && row.hint_of == key
            && row.why.is_none()));
    }
}

#[test]
fn compound_keys_are_discoverable_in_the_relationship_map() {
    let (app, _) = opened("");
    let key = "relmap_composite.command";
    assert!(
        app.command_rows(&t(key))
            .iter()
            .any(|r| r.action == SA::OpenRelMap && r.hint_of == key)
    );
}

#[test]
fn verified_path_diagram_is_discoverable_in_the_relationship_map() {
    let (app, _) = opened("");
    let key = "relmap_verified.show";
    assert!(
        app.command_rows(&t(key))
            .iter()
            .any(|r| r.action == SA::OpenRelMap && r.hint_of == key)
    );
}

#[test]
fn unassigned_relationship_rows_are_discoverable_in_the_map() {
    let (app, _) = opened("");
    let key = "relmap_unassigned.inspect";
    assert!(
        app.command_rows(&t(key))
            .iter()
            .any(|r| r.action == SA::OpenRelMap && r.hint_of == key)
    );
}

#[test]
fn native_relationship_diagnosis_is_discoverable_in_the_map() {
    let (app, _) = opened("");
    let key = "relmap_native.title";
    assert!(
        app.command_rows(&t(key))
            .iter()
            .any(|r| r.action == SA::OpenRelMap && r.hint_of == key)
    );
}

#[test]
fn saved_native_relationships_are_discoverable_in_the_map() {
    let (app, _) = opened("");
    for key in ["relmap_binding.load", "relmap_binding.save"] {
        assert!(
            app.command_rows(&t(key))
                .iter()
                .any(|r| r.action == SA::OpenRelMap && r.hint_of == key)
        );
    }
}

#[test]
fn native_key_uniqueness_is_discoverable_in_the_relationship_map() {
    let (app, _) = opened("");
    let key = "relmap_uniq.measure";
    assert!(
        app.command_rows(&t(key))
            .iter()
            .any(|r| r.action == SA::OpenRelMap && r.hint_of == key)
    );
}

#[test]
fn relationship_snapshot_comparison_is_discoverable_by_name() {
    let (mut app, _) = opened("");
    app.open_new_table_tab(2, 1);
    let query = t("refint.compare");
    let rows = app.command_rows(&query);
    assert!(
        rows.iter()
            .any(|r| r.action == SA::OpenReferential && r.why.is_none())
    );
}

#[test]
fn formula_lineage_is_discoverable_by_name() {
    let (mut app, _) = opened("");
    app.open_new_table_tab(2, 1);
    app.readonly_mode = true;
    let query = t("related_refresh.lineage");
    let rows = app.command_rows(&query);
    assert!(rows.iter().any(|r| r.action == SA::OpenRelatedRefresh
        && r.why.as_deref() == Some(t("related_refresh.need_recipe").as_str())));
}

#[test]
fn follow_relationship_path_is_discoverable_by_name() {
    let (app, _) = opened("");
    let rows = app.command_rows(&t("relmap.trail"));
    assert!(rows.iter().any(|r| r.action == SA::OpenRelMap));
}

#[test]
fn relationship_path_compare_is_discoverable_by_name() {
    let (app, _) = opened("");
    let rows = app.command_rows(&t("relmap.trail_compare"));
    assert!(rows.iter().any(|r| r.action == SA::OpenRelMap));
}

#[test]
fn formula_row_scope_is_discoverable_and_respects_read_only() {
    let (mut app, _) = opened("");
    app.open_new_table_tab(2, 1);
    let query = t("formula_scope.title");
    let rows = app.command_rows(&query);
    assert!(
        rows.iter()
            .any(|r| r.action == SA::OpenFormulaScope && r.why.is_none())
    );
    app.readonly_mode = true;
    let rows = app.command_rows(&query);
    assert!(
        rows.iter()
            .any(|r| r.action == SA::OpenFormulaScope && r.why.is_some())
    );
}

#[test]
fn decimal_threshold_command_opens_grouped_formula_draft() {
    let query = t(DECIMAL_RELATIONSHIP);
    let (mut app, ctx) = opened(&query);
    app.open_new_table_tab(2, 1);
    app.open_new_table_tab(2, 1);
    let row = app
        .command_rows(&query)
        .into_iter()
        .find(|row| row.hint_of == DECIMAL_RELATIONSHIP)
        .expect("decimal formula command by name");
    assert_eq!(row.place, t("dialog.add_column_title"));
    assert!(row.why.is_none());
    step(&mut app, &ctx, key(egui::Key::Enter));
    assert!(app.command_search.is_none());
    assert!(app.tabs[app.active_tab].show_add_column_dialog);
    assert_eq!(
        app.grouped_relationship_unavailable(),
        Some(t("related_group.finish_draft"))
    );
}

#[test]
fn date_threshold_command_opens_grouped_formula_draft() {
    let query = t(DATE_RELATIONSHIP);
    let (mut app, ctx) = opened(&query);
    app.open_new_table_tab(2, 1);
    app.open_new_table_tab(2, 1);
    let row = app
        .command_rows(&query)
        .into_iter()
        .find(|row| row.hint_of == DATE_RELATIONSHIP)
        .expect("date formula command by name");
    assert_eq!(row.place, t("dialog.add_column_title"));
    assert!(row.why.is_none());
    step(&mut app, &ctx, key(egui::Key::Enter));
    assert!(app.command_search.is_none());
    assert!(app.tabs[app.active_tab].show_add_column_dialog);
    assert_eq!(
        app.grouped_relationship_unavailable(),
        Some(t("related_group.finish_draft"))
    );
}
#[test]
fn clock_threshold_command_opens_grouped_formula_draft() {
    let query = t(CLOCK_RELATIONSHIP);
    let (mut app, ctx) = opened(&query);
    app.open_new_table_tab(2, 1);
    app.open_new_table_tab(2, 1);
    let row = app
        .command_rows(&query)
        .into_iter()
        .find(|row| row.hint_of == CLOCK_RELATIONSHIP)
        .expect("clock formula command by name");
    assert_eq!(row.place, t("dialog.add_column_title"));
    assert!(row.why.is_none());
    step(&mut app, &ctx, key(egui::Key::Enter));
    assert!(app.command_search.is_none());
    assert!(app.tabs[app.active_tab].show_add_column_dialog);
    assert_eq!(
        app.grouped_relationship_unavailable(),
        Some(t("related_group.finish_draft"))
    );
}
#[test]
fn timestamp_threshold_command_opens_grouped_formula_draft() {
    let query = t(TIMESTAMP_RELATIONSHIP);
    let (mut app, ctx) = opened(&query);
    app.open_new_table_tab(2, 1);
    app.open_new_table_tab(2, 1);
    let row = app
        .command_rows(&query)
        .into_iter()
        .find(|row| row.hint_of == TIMESTAMP_RELATIONSHIP)
        .expect("timestamp formula command by name");
    assert_eq!(row.place, t("dialog.add_column_title"));
    assert!(row.why.is_none());
    step(&mut app, &ctx, key(egui::Key::Enter));
    assert!(app.command_search.is_none());
    assert!(app.tabs[app.active_tab].show_add_column_dialog);
    assert_eq!(
        app.grouped_relationship_unavailable(),
        Some(t("related_group.finish_draft"))
    );
}

#[test]
fn grouped_relationship_command_opens_the_ready_draft_by_keyboard_without_editing() {
    use egui::accesskit::Role;
    let query = t(GROUPED_RELATIONSHIP);
    let (mut app, ctx) = opened(&query);
    let reason = |app: &OctaApp| {
        let row = app
            .command_rows(&query)
            .into_iter()
            .find(|row| row.hint_of == GROUPED_RELATIONSHIP)
            .expect("grouped relationship command by name");
        assert_eq!(row.place, t("dialog.add_column_title"));
        assert!(row.keys.is_empty());
        row.why
    };
    assert_eq!(reason(&app), Some(t("related_group.need_tables")));

    app.open_new_table_tab(2, 1);
    let reference = app.active_tab;
    app.tabs[reference].custom_tab_label = Some("Reference fixture".into());
    app.open_new_table_tab(2, 1);
    let target = app.active_tab;
    assert_ne!(target, reference);
    assert_eq!(reason(&app), None);
    app.tabs[reference].table.row_offset = 7;
    assert_eq!(reason(&app), Some(t("related_group.need_tables")));
    app.tabs[reference].table.row_offset = 0;
    app.readonly_mode = true;
    assert_eq!(reason(&app), Some(t("context_menu.header_row_readonly")));
    app.readonly_mode = false;

    let widths: Vec<_> = app.tabs.iter().map(|tab| tab.table.col_count()).collect();
    ctx.enable_accesskit();
    assert_eq!(ctx.memory(|m| m.focused()), Some(field_id()));
    step(&mut app, &ctx, key(egui::Key::Enter));
    assert!(app.command_search.is_none());
    assert_eq!(app.active_tab, target);
    assert!(app.tabs[target].show_add_column_dialog);
    assert!(!app.tabs[reference].show_add_column_dialog);
    assert!(app.tabs[target].new_col_name.is_empty());

    let draw = |app: &mut OctaApp, events: Vec<egui::Event>| {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 1000.0),
                )),
                events,
                ..Default::default()
            },
            |ui| super::super::dialogs::add_column::render_add_column_dialog(app, ui.ctx()),
        )
    };
    draw(&mut app, vec![]).textures_delta.clear();
    let mut frame = draw(&mut app, vec![]);
    let name = egui::Id::new("octa_add_column_dialog").with(("name", app.tabs[target].id));
    assert_eq!(ctx.memory(|m| m.focused()), Some(name));
    frame.textures_delta.clear();
    let nodes = &frame
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    assert!(nodes.iter().any(|(_, node)| {
        node.role() == Role::CheckBox
            && node
                .label()
                .is_some_and(|s| ["AND/OR groups", "UND-/ODER-Gruppen"].contains(&s))
            && node.toggled() == Some(egui::accesskit::Toggled::True)
    }));
    assert_eq!(reason(&app), Some(t("related_group.finish_draft")));
    draw(
        &mut app,
        vec![egui::Event::Text("Preserve the draft".into())],
    )
    .textures_delta
    .clear();
    app.open_grouped_relationship(&ctx);
    assert_eq!(app.tabs[target].new_col_name, "Preserve the draft");
    assert_eq!(
        app.tabs
            .iter()
            .map(|tab| tab.table.col_count())
            .collect::<Vec<_>>(),
        widths
    );
}

#[test]
fn full_table_formula_distinct_count_is_findable_by_name() {
    let (app, _) = opened("");
    let rows = app.command_rows(&t("summary_stat.unique_count"));
    assert!(rows.iter().any(|row| row.action == SA::OpenFullTableFormula
        && row.why.as_deref() == Some(t("duckdb_formula.need_source").as_str())));
}

#[test]
fn full_table_formula_is_findable_with_a_reason_when_no_local_source_is_open() {
    let (app, _) = opened("");
    let rows = app.command_rows(&t("duckdb_formula.title"));
    let row = rows
        .iter()
        .find(|r| r.action == SA::OpenFullTableFormula)
        .expect("find full-table formula");
    assert_eq!(
        row.why.as_deref(),
        Some(t("duckdb_formula.need_source").as_str())
    );
}

#[test]
fn temporal_relationship_is_discoverable_with_a_reason_when_inputs_are_missing() {
    let (app, _) = opened("");
    let rows = app.command_rows(&t("temporal_rel.title"));
    let item = rows
        .iter()
        .find(|item| item.action == SA::OpenTemporalRelationship)
        .expect("find time-valid relationship by name");
    assert_eq!(
        item.why.as_deref(),
        Some(t("temporal_rel.need_tabs").as_str())
    );
}

#[test]
fn merge_priority_can_be_found_by_name() {
    let (app, _) = opened("");
    let rows = app.command_rows(&t("merge_priority.title"));
    assert!(rows.iter().any(|row| row.action == SA::OpenMergePriority));
}

#[test]
fn formula_dependencies_command_is_findable_with_a_reason_if_no_recipe_exists() {
    let (app, _) = opened("");
    let rows = app.command_rows(&t("formula_deps.title"));
    let row = rows
        .iter()
        .find(|r| r.action == SA::OpenFormulaDependencies)
        .expect("find graph command");
    assert_eq!(
        row.why.as_deref(),
        Some(t("formula_deps.need_recipe").as_str())
    );
}

#[test]
fn formula_versions_command_is_findable_with_a_reason_if_no_recipe_exists() {
    let (app, _) = opened("");
    let rows = app.command_rows(&t("formula_versions.title"));
    let row = rows
        .iter()
        .find(|r| r.action == SA::OpenFormulaVersions)
        .expect("find versions command");
    assert_eq!(
        row.why.as_deref(),
        Some(t("formula_versions.need_recipe").as_str())
    );
}

#[test]
fn table_picker_filter_command_is_findable() {
    let (app, _) = opened("");
    let key = "table_picker.filter";
    assert!(
        app.command_rows(&t(key))
            .iter()
            .any(|row| row.action == SA::OpenFile && row.hint_of == key)
    );
}

#[test]
fn model_package_command_is_findable() {
    let (app, _) = opened("");
    let rows = app.command_rows(&t("model_package.title"));
    assert!(rows.iter().any(|row| row.action == SA::OpenModelPackage));
}

#[test]
fn named_parameter_templates_are_findable_in_the_model_export() {
    let (app, _) = opened("");
    let key = "model_names.enable";
    assert!(
        app.command_rows(&t(key))
            .iter()
            .any(|r| r.action == SA::OpenModelPackage && r.hint_of == key)
    );
}

#[test]
fn model_import_command_is_findable() {
    let (app, _) = opened("");
    let rows = app.command_rows(&t("model_import.title"));
    assert!(rows.iter().any(|row| row.action == SA::OpenModelImport));
}

#[test]
fn native_folder_command_is_available_without_the_directory_sidebar() {
    let (mut app, _) = opened("");
    let name = t("start.open_folder_external");
    let why = |app: &OctaApp| {
        app.command_rows(&name)
            .into_iter()
            .find(|row| row.action == SA::OpenDirectoryInManager)
            .expect("the native folder command must be discoverable")
            .why
    };
    assert_eq!(why(&app), None);
    let dir = tempfile::tempdir().unwrap();
    app.directory_tree = Some(dbmaster::ui::directory_tree::DirectoryTreeState::new(
        dir.path().to_path_buf(),
    ));
    assert_eq!(why(&app), None);
}

#[test]
#[cfg(unix)]
fn delimited_original_rows_are_findable_in_the_lead_batch_panel() {
    let (mut app, _) = opened("");
    app.open_new_table_tab(2, 3);
    app.readonly_mode = true;
    let hint = t("lead_delimited.title");
    assert!(
        app.command_rows(&hint)
            .iter()
            .any(|row| row.action == SA::OpenLeadBatch && row.why.is_none())
    );
}

#[test]
#[cfg(unix)]
fn xlsx_original_rows_are_findable_in_the_lead_batch_panel() {
    let (mut app, _) = opened("");
    app.open_new_table_tab(2, 3);
    app.readonly_mode = true;
    let hint = t("lead_xlsx_original.title");
    assert!(
        app.command_rows(&hint)
            .iter()
            .any(|row| row.action == SA::OpenLeadBatch && row.why.is_none())
    );
}

/// Earlier versions, which on a cloud tab lists the versions its bucket keeps
/// (2026-12-02), is found by its name.
#[test]
fn earlier_versions_are_found_by_name() {
    let (app, _) = opened("");
    for query in ["earlier versions", "versions"] {
        assert!(
            app.command_rows(query)
                .iter()
                .any(|r| r.action == SA::OpenFileVersions),
            "{query} finds nothing"
        );
    }
}

/// Convert units (2026-12-03) is found by its name and by what it converts.
#[test]
fn convert_units_is_found_by_name() {
    let (app, _) = opened("");
    for query in ["convert units", "units"] {
        assert!(
            app.command_rows(query)
                .iter()
                .any(|r| r.action == SA::OpenConvertUnits),
            "{query} finds nothing"
        );
    }
}

/// Pseudonymise and its way back (2026-12-15) are found by their names.
#[test]
fn pseudonymise_and_its_way_back_are_found_by_name() {
    let (app, _) = opened("");
    for (query, action) in [
        ("pseudonymise", SA::OpenPseudonymise),
        ("real values", SA::OpenRestoreValues),
    ] {
        assert!(
            app.command_rows(query).iter().any(|r| r.action == action),
            "{query} finds nothing"
        );
    }
}

/// Show rows behind this number (2026-12-15) is found by its name, and greyed
/// on a table that is no analysis.
#[test]
fn rows_behind_a_number_is_found_by_name() {
    let (app, _) = opened("");
    for query in ["rows behind", "behind this number"] {
        assert!(
            app.command_rows(query)
                .iter()
                .any(|r| r.action == SA::ShowRowsBehind),
            "{query} finds nothing"
        );
    }
    assert!(app.command_unavailable(SA::ShowRowsBehind).is_some());
}

/// The SEPA transfer file (2026-12-03) is found by its name and by what it is.
#[test]
fn sepa_transfer_file_is_found_by_name() {
    let (app, _) = opened("");
    for query in ["sepa", "transfer file"] {
        assert!(
            app.command_rows(query)
                .iter()
                .any(|r| r.action == SA::OpenSepa),
            "{query} finds nothing"
        );
    }
}

/// The 2026-12-04 batch: features inside dialogs, found by their names.
#[test]
fn the_save_formats_batch_is_found_by_name() {
    let (app, _) = opened("");
    for (query, action) in [
        ("merge duplicate", SA::FindDuplicates),
        ("merge each group", SA::OpenFuzzyDuplicates),
        ("character set", SA::SaveFileAs),
        ("fixed width", SA::SaveFileAs),
        ("sheet per value", SA::OpenPartition),
        ("word tables", SA::OpenFile),
        ("writer tables", SA::OpenSettings),
    ] {
        assert!(
            app.command_rows(query).iter().any(|r| r.action == action),
            "{query} finds nothing"
        );
    }
}

/// Database overview is found by its name, and greyed with its reason when
/// no database connection is saved.
#[test]
fn database_overview_is_found_and_greyed_without_a_connection() {
    let (mut app, _) = opened("");
    let rows = app.command_rows("database overview");
    assert!(
        rows.iter().any(|r| r.action == SA::OpenDbOverview),
        "not found"
    );
    assert_eq!(
        app.command_unavailable(SA::OpenDbOverview),
        Some(t("greyed.need_db_connection"))
    );
    app.settings
        .db_connections
        .push(dbmaster::db::DbConnection::file(
            "a".into(),
            "a",
            dbmaster::db::DbEngine::DuckDb,
            "/nowhere",
            false,
        ));
    assert_eq!(app.command_unavailable(SA::OpenDbOverview), None);
}

#[test]
fn the_personal_data_map_is_found_by_name() {
    let (app, _) = opened("");
    assert!(
        app.command_rows("personal data map")
            .iter()
            .any(|r| r.action == SA::OpenPiiMap),
        "not listed"
    );
}

/// Typing "time zone" finds Change type, where mixed zones are settled.
#[test]
fn time_zones_find_change_type_and_the_saving_setting() {
    let (app, _) = opened("");
    for action in [SA::OpenRetypeColumn, SA::OpenSettings] {
        assert!(
            app.command_rows("time zone")
                .iter()
                .any(|r| r.action == action),
            "time zone does not find {action:?}"
        );
    }
}

fn start_search_plan(app: &mut OctaApp) -> std::sync::Arc<std::sync::atomic::AtomicBool> {
    use crate::app::dialogs::run_flow::{RunFlow, Stage};
    let mut flow = RunFlow::new(dbmaster::data::sources::Work::Search);
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    flow.stage = Stage::Planning {
        cancel: cancel.clone(),
        task: crate::app::pushdown::spawn_local_fallible(|| anyhow::bail!("fixture")),
    };
    app.run_flow = Some(flow);
    cancel
}

/// The two switches for dates in two time zones, under Settings > SQL.
#[test]
fn comparing_dates_by_the_moment_is_found_by_name() {
    let (app, _) = opened("");
    for query in ["sql moment", "joins moment"] {
        assert!(
            app.command_rows(query)
                .iter()
                .any(|r| r.action == SA::OpenSettings),
            "{query}"
        );
    }
}

#[test]
fn the_json_graph_is_found_and_greyed_without_a_document() {
    let (mut app, _) = opened("");
    for query in ["graph", "json graph", "yaml"] {
        let rows = app.command_rows(query);
        assert!(
            rows.iter().any(|r| r.action == SA::OpenJsonGraph),
            "{query} does not find it"
        );
    }
    assert_eq!(
        app.command_unavailable(SA::OpenJsonGraph),
        Some(t("greyed.view_graph"))
    );
    app.tabs[0].show_documents(serde_json::json!({"a": 1}));
    assert_eq!(app.command_unavailable(SA::OpenJsonGraph), None);
}

/// What the graph does inside its own view is found by the name it shows.
#[test]
fn the_graphs_own_tools_are_found_by_their_names() {
    let (app, _) = opened("");
    for query in [
        "only this branch",
        "hide this branch",
        "zoom to area",
        "reset layout",
    ] {
        let rows = app.command_rows(query);
        assert!(
            rows.iter().any(|r| r.action == SA::OpenJsonGraph),
            "{query} does not find the graph"
        );
    }
}
