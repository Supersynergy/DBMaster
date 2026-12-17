use super::*;

#[test]
fn whole_database_opens_every_table_without_writing_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("whole.sqlite");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE customers (name TEXT); INSERT INTO customers VALUES ('Berlin'); CREATE TABLE orders (amount INTEGER); INSERT INTO orders VALUES (42);").unwrap();
    }
    let before = std::fs::read(&path).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(path.clone());
    assert_eq!(app.pending_table_picker.as_ref().unwrap().tables.len(), 2);
    let ctx = egui::Context::default();
    let mut out = ctx.run_ui(
        egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::CTRL,
            }],
            ..Default::default()
        },
        |_ui| render_table_picker(&mut app, &ctx),
    );
    out.textures_delta.clear();
    assert!(app.pending_table_picker.is_none());
    let tabs: Vec<_> = app
        .tabs
        .iter()
        .filter(|t| t.table.source_path.as_deref() == path.to_str())
        .collect();
    assert_eq!(tabs.len(), 2);
    assert!(
        tabs.iter()
            .any(|t| t.sheet_name.as_deref() == Some("customers"))
    );
    assert!(
        tabs.iter()
            .any(|t| t.sheet_name.as_deref() == Some("orders"))
    );
    assert!(tabs.iter().all(|t| t.table.row_count() == 1));
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[test]
fn large_duckdb_picker_and_pages_keep_data_on_disk_and_clear_old_selection() {
    use std::time::{Duration, Instant};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("book.ddb");
    {
        let conn = duckdb::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE customers AS SELECT i AS id FROM range(250) r(i);
             CREATE TABLE orders AS SELECT i AS id FROM range(280) r(i);",
        )
        .unwrap();
    }
    let before = std::fs::read(&path).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.settings.large_file_min_bytes = 1;
    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(8);
    app.load_file(path.clone());
    assert!(app.large_open_job.is_some(), "catalogue runs on a worker");
    assert!(app.pending_large_file_notice.is_none());
    assert!(app.large_convert_job.is_none());
    while app.large_open_job.is_some() && Instant::now() < deadline {
        app.poll_large_open(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    let picker = app.pending_table_picker.as_ref().unwrap();
    assert_eq!(picker.tables.len(), 2);
    assert!(picker.tables.iter().all(|t| t.row_count.is_none()));
    let mut out = ctx.run_ui(
        egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::CTRL,
            }],
            ..Default::default()
        },
        |_ui| render_table_picker(&mut app, &ctx),
    );
    out.textures_delta.clear();
    assert!(app.pending_table_picker.is_none());
    // An overlapping direct scan must not discard the selected tables.
    let queued = dir.path().join("queued.csv");
    std::fs::write(&queued, "id\n1\n").unwrap();
    app.open_large_file(queued.clone());
    assert_eq!(app.pending_open_queue.front(), Some(&queued));
    while app.large_open_job.is_some() && Instant::now() < deadline {
        app.poll_large_open(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.large_open_job.is_none(), "both tables finished loading");
    assert_eq!(app.tabs.len(), 2);
    for (idx, name, total) in [(0, "customers", 250), (1, "orders", 280)] {
        let tab = &app.tabs[idx];
        assert_eq!(tab.sheet_name.as_deref(), Some(name));
        assert_eq!(tab.table.source_path.as_deref(), path.to_str());
        assert_eq!(tab.table.row_count(), 100);
        assert_eq!(tab.table.total_rows, Some(total));
        assert!(app.tab_is_readonly(idx));
    }
    let index = app.active_tab;
    let state = &mut app.tabs[index].table_state;
    state.selected_cell = Some((0, 0));
    state.selected_rows.insert(0);
    state.selected_cells.insert((0, 0));
    state.selection_anchor_display = Some(0);
    app.large_page_step(1);
    while app.tabs[index].large_fetch.is_some() && Instant::now() < deadline {
        app.poll_large_fetches(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    let tab = &app.tabs[index];
    assert_eq!(tab.table.row_offset, 75);
    assert_eq!(tab.table.source_path.as_deref(), path.to_str());
    assert_eq!(tab.table.get(0, 0).unwrap().to_string(), "75");
    assert!(tab.table_state.selected_cell.is_none());
    assert!(tab.table_state.selected_rows.is_empty());
    assert!(tab.table_state.selected_cells.is_empty());
    assert!(tab.table_state.selection_anchor_display.is_none());

    app.large_apply_view(Some((0, false)), "id >= 250".into());
    while app.tabs[index].large_fetch.is_some() && Instant::now() < deadline {
        app.poll_large_fetches(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    let tab = &app.tabs[index];
    assert_eq!(tab.table.row_offset, 0);
    assert_eq!(tab.table.total_rows, Some(30));
    assert_eq!(tab.table.get(0, 0).unwrap().to_string(), "279");
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[test]
fn filtered_table_picker_opens_only_the_qualified_visible_match() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("filtered.duckdb");
    {
        let conn = duckdb::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE SCHEMA sales;
             CREATE TABLE sales.leads AS SELECT 42 AS id;
             CREATE TABLE sales.leads_archive AS SELECT 17 AS id;
             CREATE TABLE main.unrelated AS SELECT 99 AS id;",
        )
        .unwrap();
    }
    let before = std::fs::read(&path).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.settings.large_file_min_bytes = usize::MAX;
    app.load_file(path.clone());
    let picker = app.pending_table_picker.as_mut().unwrap();
    let hidden = picker
        .tables
        .iter()
        .position(|t| t.name == "unrelated")
        .unwrap();
    let archive = picker
        .tables
        .iter()
        .position(|t| t.name == "leads_archive")
        .unwrap();
    picker.selected = hidden;
    picker.ticked.extend([hidden, archive]);
    let ctx = egui::Context::default();
    let frame = |app: &mut OctaApp, events| {
        let mut out = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |_| {
                render_table_picker(app, &ctx);
            },
        );
        out.textures_delta.clear();
    };
    let key = |key, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let selected = |app: &OctaApp| {
        let picker = app.pending_table_picker.as_ref().unwrap();
        picker.tables[picker.selected].qualified_name()
    };
    frame(&mut app, vec![]);
    frame(&mut app, vec![egui::Event::Text("missing".into())]);
    frame(&mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    assert!(
        app.tabs.iter().all(|t| t.table.col_count() == 0),
        "a filter with no matches cannot open a hidden tick"
    );
    frame(
        &mut app,
        vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
    );
    assert!(
        app.pending_table_picker.is_some(),
        "first Escape only clears the filter"
    );
    frame(&mut app, vec![egui::Event::Text("saels laeds".into())]);
    assert!(
        selected(&app).starts_with("sales."),
        "finds misspelled schema and table"
    );
    frame(
        &mut app,
        vec![key(egui::Key::Escape, egui::Modifiers::NONE)],
    );
    frame(&mut app, vec![egui::Event::Text("sales leads".into())]);
    assert_eq!(
        selected(&app),
        "sales.leads",
        "literal exact name outranks the archive"
    );
    frame(
        &mut app,
        vec![key(egui::Key::ArrowDown, egui::Modifiers::NONE)],
    );
    assert_eq!(selected(&app), "sales.leads_archive");
    frame(
        &mut app,
        vec![key(egui::Key::ArrowUp, egui::Modifiers::NONE)],
    );
    assert_eq!(selected(&app), "sales.leads");
    frame(&mut app, vec![key(egui::Key::Enter, egui::Modifiers::CTRL)]);
    assert!(
        app.tabs.iter().all(|t| t.table.col_count() == 0),
        "bulk shortcut is disabled while filtering"
    );
    frame(&mut app, vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
    assert!(app.pending_table_picker.is_none());
    assert_eq!(app.tabs.len(), 1);
    assert_eq!(app.tabs[0].sheet_name.as_deref(), Some("sales.leads"));
    assert_eq!(app.tabs[0].table.get(0, 0).unwrap().to_string(), "42");
    assert_eq!(std::fs::read(path).unwrap(), before);
}
