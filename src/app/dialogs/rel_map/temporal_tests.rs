use std::sync::atomic::AtomicBool;

use super::*;

fn col(name: &str, data_type: &str) -> ColumnInfo {
    ColumnInfo {
        name: name.into(),
        data_type: data_type.into(),
    }
}

fn txt(s: &str) -> CellValue {
    CellValue::String(s.into())
}

fn date(s: &str) -> CellValue {
    CellValue::Date(s.into())
}

fn setup() -> OctaApp {
    use CellValue::Null;
    let mut app = OctaApp::new(
        vec![],
        dbmaster::ui::settings::AppSettings::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let event = &mut app.tabs[0];
    event.custom_tab_label = Some("Events".into());
    event.table = DataTable {
        columns: vec![
            col("Tenant", "Utf8"),
            col("Lead", "Utf8"),
            col("On", "Date32"),
        ],
        rows: vec![
            vec![txt("A"), txt("001"), date("2024-06-01")],
            vec![txt("A"), txt("002"), date("2024-06-01")],
            vec![txt("A"), txt("001"), date("2023-12-31")],
            vec![txt("A"), txt("003"), date("2024-06-01")],
            vec![txt("A"), txt("1"), date("2024-06-01")],
            vec![txt("A"), txt("001"), date("2024-02-30")],
            vec![txt("B"), txt("001"), date("2024-06-01")],
        ],
        ..DataTable::empty()
    };
    event.table_state.selected_cell = Some((1, 0));
    event.filtered_rows = vec![1, 5]; // Scope::Complete deliberately includes hidden events.
    event.filter_dirty = false;
    let mut history = TabState::new(app.settings.default_search_mode);
    history.custom_tab_label = Some("History".into());
    history.table = DataTable {
        columns: vec![
            col("Org", "Utf8"),
            col("ID", "Utf8"),
            col("Since", "Date32"),
            col("Until", "Date32"),
            col("Company", "Utf8"),
        ],
        rows: vec![
            vec![
                txt("A"),
                txt("001"),
                date("2024-01-01"),
                date("2024-06-01"),
                txt("Old"),
            ],
            vec![txt("A"), txt("001"), date("2024-06-01"), Null, txt("New")],
            vec![
                txt("A"),
                txt("002"),
                date("2024-01-01"),
                Null,
                txt("Do not pick"),
            ],
            vec![
                txt("A"),
                txt("002"),
                date("2024-05-01"),
                date("2025-01-01"),
                txt("Ambiguous"),
            ],
            vec![
                txt("A"),
                txt("003"),
                date("2024-01-01"),
                Null,
                txt("Blocked"),
            ],
            vec![
                txt("A"),
                txt("003"),
                date("2024-01-02"),
                date("2024-01-01"),
                txt("Reversed"),
            ],
            vec![
                txt("B"),
                txt("001"),
                date("2024-06-01"),
                date("2024-07-01"),
                txt("Other tenant"),
            ],
        ],
        ..DataTable::empty()
    };
    app.tabs.push(history);
    app
}

fn configured(app: &OctaApp, scope: Scope) -> State {
    let source = &app.tabs[0];
    let history = &app.tabs[1];
    let mut state = State::new(source);
    state.history_change(Some(history.id));
    state.scope = scope;
    for i in [0, 1] {
        let pair = (
            Some(Field::new(&source.table.columns[i])),
            Some(Field::new(&history.table.columns[i])),
        );
        if i == 0 {
            state.pairs[0] = pair;
        } else {
            state.pairs.push(pair);
        }
    }
    state.event_date = Some(Field::new(&source.table.columns[2]));
    state.from = Some(Field::new(&history.table.columns[2]));
    state.until = Some(Field::new(&history.table.columns[3]));
    state.value = Some(Field::new(&history.table.columns[4]));
    state
}

fn result(state: &mut State, app: &OctaApp) -> Detached {
    let wait = Instant::now() + Duration::from_secs(8);
    while Instant::now() < wait {
        if let Some(result) = state.advance(&app.tabs[0], app.tabs.get(1)) {
            return result;
        }
        assert!(state.job.is_some(), "{:?}", state.error);
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("temporal result not ready")
}

#[test]
fn temporal_relationship_matches_independent_duckdb_interval_oracle_and_never_chooses_conflicts() {
    let app = setup();
    let mut state = configured(&app, Scope::Complete);
    state.start(&app.tabs[0], &app.tabs[1]).unwrap();
    let report = result(&mut state, &app);
    let out = report.table;
    assert_eq!(out.row_count(), 7);
    let expected = [
        (Status::Matched, txt("New")),
        (Status::Overlap, CellValue::Null),
        (Status::OutsideValidity, CellValue::Null),
        (Status::InvalidHistory, CellValue::Null),
        (Status::NoHistory, CellValue::Null),
        (Status::InvalidDate, CellValue::Null),
        (Status::Matched, txt("Other tenant")),
    ];
    for (row, (status, value)) in expected.into_iter().enumerate() {
        assert_eq!(out.get(row, 3), Some(&txt(&t(status_key(status)))));
        assert_eq!(out.get(row, 12), Some(&value));
    }
    assert_eq!(out.get(0, 6), Some(&CellValue::Int(2)));
    assert_eq!(out.get(0, 7), Some(&date("2024-06-01")));
    assert_eq!(out.get(0, 8), Some(&CellValue::Null));
    assert_ne!(out.get(1, 6), out.get(1, 9));
    assert_eq!(out.get(3, 6), Some(&CellValue::Int(6)));

    let duckdb = duckdb::Connection::open_in_memory().unwrap();
    duckdb.execute_batch(r#"
        CREATE TABLE events(seq INT, tenant VARCHAR, id VARCHAR, on_day DATE);
        INSERT INTO events VALUES (1,'A','001','2024-06-01'),(2,'A','002','2024-06-01'),
            (3,'A','001','2023-12-31'),(4,'A','003','2024-06-01'),(5,'A','1','2024-06-01'),
            (6,'A','001',NULL),(7,'B','001','2024-06-01');
        CREATE TABLE periods(tenant VARCHAR, id VARCHAR, since DATE, until DATE);
        INSERT INTO periods VALUES ('A','001','2024-01-01','2024-06-01'),('A','001','2024-06-01',NULL),
            ('A','002','2024-01-01',NULL),('A','002','2024-05-01','2025-01-01'),('A','003','2024-01-01',NULL),
            ('A','003','2024-01-02','2024-01-01'),('B','001','2024-06-01','2024-07-01');
    "#).unwrap();
    let mut stmt = duckdb.prepare(
        "SELECT COUNT(p.since) FROM events e LEFT JOIN periods p ON e.tenant=p.tenant AND e.id=p.id
         AND e.on_day>=p.since AND (p.until IS NULL OR e.on_day<p.until) GROUP BY e.seq ORDER BY e.seq"
    ).unwrap();
    let counts = stmt
        .query_map([], |r| r.get::<_, i64>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    for (row, n) in counts.into_iter().enumerate() {
        assert_eq!(out.get(row, 4), Some(&CellValue::Int(n)));
    }
}

#[test]
fn temporal_relationship_disallows_partial_sources_and_drops_changed_capture() {
    let mut app = setup();
    let mut state = configured(&app, Scope::Current);
    app.tabs[1].table.total_rows = Some(8);
    assert_eq!(
        state.start(&app.tabs[0], &app.tabs[1]),
        Err("temporal_rel.incomplete")
    );
    app.tabs[1].table.total_rows = None;
    state.start(&app.tabs[0], &app.tabs[1]).unwrap();
    app.tabs[1].table.set(0, 3, date("2024-07-01"));
    assert!(state.advance(&app.tabs[0], app.tabs.get(1)).is_none());
    assert_eq!(
        state.error.as_deref(),
        Some(t("temporal_rel.stale").as_str())
    );
    assert!(state.job.is_none());
    assert_eq!(app.tabs.len(), 2);

    app.tabs[0].filtered_rows.clear();
    assert_eq!(
        state.start(&app.tabs[0], &app.tabs[1]),
        Err("temporal_rel.need_selection")
    );
}

#[test]
fn temporal_relationship_only_null_means_open_end() {
    let mut app = setup();
    // A structural hole must stay invalid, even if an edit says NULL.
    app.tabs[1].table.rows[3].truncate(3);
    app.tabs[1].table.edits.insert((3, 3), CellValue::Null);
    let mut state = configured(&app, Scope::Current);
    state.start(&app.tabs[0], &app.tabs[1]).unwrap();
    let out = result(&mut state, &app).table;
    assert_eq!(out.get(0, 3), Some(&txt(&t("temporal_rel.bad_history"))));
    assert_eq!(out.get(0, 4), Some(&CellValue::Int(1)));
    assert_eq!(out.get(0, 6), Some(&CellValue::Int(4)));
    assert_eq!(out.get(0, 12), Some(&CellValue::Null));
}

#[test]
fn temporal_relationship_keyboard_opens_detached_report_and_keeps_model_in_session() {
    use egui::accesskit::{Action, ActionRequest, TreeId};

    fn frame(app: &mut OctaApp, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(920.0, 720.0),
                )),
                events,
                ..Default::default()
            },
            |ui| render(app, ui.ctx()),
        );
        out.textures_delta.clear();
        out
    }

    let mut app = setup();
    let mut model = configured(&app, Scope::Current);
    model.open = false;
    app.temporal_relationship_dialog = Some(model);
    app.readonly_mode = true;
    app.open_temporal_relationship();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    frame(&mut app, &ctx, vec![]);
    let settled = frame(&mut app, &ctx, vec![]);
    let name = t("temporal_rel.run");
    let target = settled
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(name.as_str()) && n.supports_action(Action::Focus))
        .expect("focusable temporal relationship check")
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
    let until = Instant::now() + Duration::from_secs(8);
    while app.tabs.len() == 2 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
        frame(&mut app, &ctx, vec![]);
    }
    assert_eq!(app.tabs.len(), 3);
    assert!(app.tabs[0].table.undo_stack.is_empty());
    assert!(app.tabs[1].table.undo_stack.is_empty());
    assert!(app.tabs[2].table.source_path.is_none());
    assert_eq!(app.tabs[2].table.row_count(), 1);
    assert_eq!(app.tabs[2].table.get(0, 1), Some(&CellValue::Int(2)));
    assert_eq!(
        app.tabs[2].table.get(0, 3),
        Some(&txt(&t("temporal_rel.overlap")))
    );
    assert_eq!(app.tabs[2].table.get(0, 4), Some(&CellValue::Int(2)));
    app.active_tab = 0;
    app.open_temporal_relationship();
    let config = app.temporal_relationship_dialog.as_ref().unwrap();
    assert!(config.open && config.scope == Scope::Current && config.pairs.len() == 2);
}

#[test]
#[ignore = "opt-in read-only benchmark; reads real lead keys, constructs intervals, prints no values"]
fn benchmark_temporal_relationship_with_real_lead_keys() {
    let path =
        std::path::PathBuf::from(std::env::var_os("DBMASTER_TEMPORAL_BENCH_DB").expect("path"));
    let stamp = crate::app::file_io::file_stamp(&path);
    let conn = duckdb::Connection::open_with_flags(
        &path,
        duckdb::Config::default()
            .access_mode(duckdb::AccessMode::ReadOnly)
            .unwrap(),
    )
    .unwrap();
    conn.execute_batch("SET enable_external_access = false; SET threads = 2")
        .unwrap();
    let mut stmt = conn
        .prepare("SELECT id FROM main.leads WHERE id IS NOT NULL AND trim(id) <> '' LIMIT 200000")
        .unwrap();
    let started = Instant::now();
    let ids = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let read = started.elapsed().as_millis();
    assert_eq!(ids.len(), 200_000);
    let day = |month, day| NaiveDate::from_ymd_opt(2024, month, day).unwrap();
    let mut seen = HashSet::new();
    let mut events = Vec::new();
    let mut history = Vec::new();
    let mut expected = Vec::new();
    for id in ids {
        if !seen.insert(id.clone()) {
            continue;
        }
        let row = events.len();
        let key = Key::Exact(vec![Part::Text(id)]);
        let event_day = if row % 2 == 0 { day(6, 1) } else { day(7, 1) };
        let second_from = if row % 4 == 0 { day(5, 1) } else { day(6, 1) };
        let first_until = if row % 4 == 0 { day(6, 2) } else { day(6, 1) };
        expected.push(if row % 4 == 0 {
            Status::Overlap
        } else {
            Status::Matched
        });
        events.push(Event {
            row,
            key: key.clone(),
            date: Some(event_day),
        });
        history.push(History {
            row: row * 2,
            key: key.clone(),
            from: Some(day(1, 1)),
            end: End::Until(first_until),
            value: CellValue::Null,
        });
        history.push(History {
            row: row * 2 + 1,
            key,
            from: Some(second_from),
            end: End::Unbounded,
            value: CellValue::Null,
        });
    }
    assert!(events.len() >= 190_000);
    let start = Instant::now();
    let report = engine::analyze(&events, &history, &AtomicBool::new(false)).unwrap();
    let scan_ms = start.elapsed().as_millis();
    assert_eq!(
        report.results.iter().map(|d| d.status).collect::<Vec<_>>(),
        expected
    );
    assert_eq!(crate::app::file_io::file_stamp(&path), stamp);
    println!(
        "events={} history={} read_ms={read} scan_ms={scan_ms} valid=true",
        events.len(),
        history.len()
    );
}

#[test]
fn temporal_relationship_refuses_a_capture_after_trim_dismissed_in_place() {
    let mut app = setup();
    let mut state = configured(&app, Scope::Current);
    state.start(&app.tabs[0], &app.tabs[1]).unwrap();
    let unchanged_shape = RowsStamp::of(&app.tabs[1].table);
    let unchanged_undo = app.tabs[1].table.undo_stack.len();
    app.pending_trim_warning = Some(crate::app::state::TrimWarning {
        tab_idx: 1,
        columns: vec!["ID".into()],
        undo: dbmaster::data::trim::TrimUndo {
            titles: vec![],
            cells: vec![(1, vec![(2, " 002 ".into())])],
        },
    });
    app.revert_trimmed_columns();
    assert!(RowsStamp::of(&app.tabs[1].table) == unchanged_shape);
    assert_eq!(app.tabs[1].table.undo_stack.len(), unchanged_undo);
    assert_eq!(app.tabs[1].table.get(2, 1), Some(&txt(" 002 ")));
    assert!(state.advance(&app.tabs[0], app.tabs.get(1)).is_none());
    assert!(state.job.is_none());
    assert_eq!(
        state.error.as_deref(),
        Some(t("temporal_rel.stale").as_str())
    );
}

#[test]
fn temporal_relationship_matches_full_uint64_keys_without_text_coercion() {
    let mut app = setup();
    let wide = u64::MAX.to_string();
    app.tabs[0].table.columns[1].data_type = "UInt64".into();
    app.tabs[1].table.columns[1].data_type = "UInt64".into();
    app.tabs[0].table.rows[1][1] = txt(&wide);
    app.tabs[1].table.rows[2][1] = txt(&wide);
    app.tabs[1].table.rows[2][4] = txt("Wide evidence");
    let mut state = configured(&app, Scope::Current);
    state.start(&app.tabs[0], &app.tabs[1]).unwrap();
    let out = result(&mut state, &app).table;
    assert_eq!(out.get(0, 3), Some(&txt(&t("temporal_rel.matched"))));
    assert_eq!(out.get(0, 12), Some(&txt("Wide evidence")));

    app.tabs[0].table.columns[1].data_type = "Utf8".into();
    let mut state = configured(&app, Scope::Current);
    assert_eq!(
        state.start(&app.tabs[0], &app.tabs[1]),
        Err("temporal_rel.invalid_bindings")
    );
}
