use super::{join_path, split_path};

#[test]
fn path_roundtrip() {
    assert_eq!(split_path(""), Vec::<&str>::new());
    assert_eq!(split_path("main"), vec!["main"]);
    assert_eq!(split_path("main\u{1f}sales"), vec!["main", "sales"]);
    assert_eq!(join_path(&["main", "sales"]), "main\u{1f}sales");
    assert_eq!(join_path(&["public"]), "public");
}

fn catalogue_state(
    app: &mut super::OctaApp,
    query: &str,
) -> (super::TreeSearch<super::DbHit>, Option<String>) {
    use super::{TreeSearch, egui};
    use std::time::{Duration, Instant};
    app.db_browser.search_query = query.into();
    app.start_db_search(&egui::Context::default());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        {
            let slot = app.db_browser.search.lock().unwrap();
            if !matches!(slot.state(), TreeSearch::Running) {
                return (slot.state().clone(), slot.warning().map(str::to_owned));
            }
        }
        assert!(Instant::now() < deadline, "Search did not finish");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn catalogue_query(app: &mut super::OctaApp, query: &str) -> Vec<(String, String, String)> {
    use super::TreeSearch;
    let (state, warning) = catalogue_state(app, query);
    let TreeSearch::Done { hits, stopped_at } = state else {
        panic!("Unexpected search state: {state:?}");
    };
    assert_eq!(stopped_at, None);
    assert_eq!(warning, None);
    hits.into_iter()
        .map(|hit| (hit.conn_id, hit.schema, hit.table))
        .collect()
}

#[test]
fn catalogue_context_searches_two_real_sqlite_connections_and_keeps_sources() {
    use super::*;
    use dbmaster::db::DbEngine;
    use dbmaster::ui::settings::{AppSettings, IconVariant};

    let dir = tempfile::tempdir().unwrap();
    let mut app = OctaApp::new(vec![], AppSettings::default(), IconVariant::Rose);
    let mut original = Vec::new();
    for (id, name) in [
        ("w", "ERP West"),
        ("e", "ERP East"),
        ("closed", "ERP Closed"),
    ] {
        let p = dir.path().join(format!("{id}.sqlite"));
        let db = rusqlite::Connection::open(&p).unwrap();
        db.execute_batch("CREATE TABLE Kelvin(id); CREATE TABLE preorder(id); CREATE TABLE orders(id); CREATE TABLE z_orders(id); CREATE TABLE \"größe_%\"(id)").unwrap();
        drop(db);
        original.push((p.clone(), std::fs::read(&p).unwrap()));
        app.settings.db_connections.push(DbConnection::file(
            id.into(),
            name,
            DbEngine::Sqlite,
            p.to_str().unwrap(),
            false,
        ));
        if id != "closed" {
            app.db_browser.expanded.insert((id.into(), String::new()));
        }
    }
    let keys = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(id, t)| (id.to_string(), "main".to_owned(), t.to_string()))
            .collect::<Vec<_>>()
    };
    // Exact table names outrank partial names in the other connection;
    // connection, schema, table order breaks ties, never insertion order.
    assert_eq!(
        catalogue_query(&mut app, "ORDERS"),
        keys(&[
            ("e", "orders"),
            ("w", "orders"),
            ("e", "z_orders"),
            ("w", "z_orders")
        ])
    );
    assert_eq!(
        catalogue_query(&mut app, "orders WEST main"),
        keys(&[("w", "orders"), ("w", "z_orders")])
    );
    assert_eq!(catalogue_query(&mut app, "west east"), vec![]);
    // Schema-only match comes through the SQL catalogue, no table contains "main".
    assert_eq!(catalogue_query(&mut app, "main East").len(), 5);
    // The ASCII query must match a Unicode name even on SQLite, whose built-in
    // UPPER does not fold the Kelvin sign like the sidebar's Rust matcher.
    assert_eq!(
        catalogue_query(&mut app, "kelvin west"),
        keys(&[("w", "Kelvin")])
    );
    // Unicode plus literal SQL wildcard characters.
    assert_eq!(
        catalogue_query(&mut app, "GRÖßE_% west"),
        keys(&[("w", "größe_%")])
    );
    assert_eq!(catalogue_query(&mut app, "WEST").len(), 5);
    for (p, bytes) in original {
        assert_eq!(std::fs::read(p).unwrap(), bytes);
    }
}

#[test]
fn catalogue_context_pages_past_the_row_cap_and_honours_the_fallback_budget() {
    use super::*;
    use std::sync::atomic::AtomicBool;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("page.sqlite");
    let file = rusqlite::Connection::open(&path).unwrap();
    file.execute_batch("CREATE TABLE a0(id); CREATE TABLE a1(id); CREATE TABLE a2(id); CREATE VIEW z_last AS SELECT 1").unwrap();
    drop(file);
    let west = DbConnection::file(
        "w".into(),
        "West",
        DbEngine::Sqlite,
        path.to_str().unwrap(),
        false,
    );
    let mut c = db::connect(&west, None, None).unwrap();
    let stop = AtomicBool::new(false);
    {
        let _cap = dbmaster::formats::ThreadRowCap::new(2);
        let s = catalog_search::scan(
            c.as_mut(),
            &west,
            &catalog_match::Term::parse("west main last"),
            &stop,
            0,
        )
        .unwrap();
        assert_eq!(s.schemas, 0);
        assert!(!s.capped);
        assert_eq!(
            s.hits.iter().map(|h| h.table.as_str()).collect::<Vec<_>>(),
            ["z_last"]
        );
    }
    // Exercise the connector-owned list path against the same real SQLite
    // metadata; this is not a test of a live SQL Server.
    let mut walk = west;
    walk.engine = DbEngine::Mssql;
    let s = catalog_search::scan(
        c.as_mut(),
        &walk,
        &catalog_match::Term::parse("west last"),
        &stop,
        1,
    )
    .unwrap();
    assert_eq!((s.schemas, s.capped), (1, false));
    assert_eq!(
        s.hits
            .iter()
            .map(|h| (&*h.conn_id, &*h.schema, &*h.table))
            .collect::<Vec<_>>(),
        [("w", "main", "z_last")]
    );
    let capped = catalog_search::scan(
        c.as_mut(),
        &walk,
        &catalog_match::Term::parse("last"),
        &stop,
        0,
    )
    .unwrap();
    assert!(capped.capped && capped.hits.is_empty());
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let cancelled = catalog_search::scan(
        c.as_mut(),
        &walk,
        &catalog_match::Term::parse("a0"),
        &stop,
        1,
    )
    .unwrap();
    assert!(cancelled.hits.is_empty() && !cancelled.capped && cancelled.schemas == 0);
}

#[test]
fn catalogue_typo_real_sqlite_ranks_by_evidence_and_respects_ids_and_quotes() {
    use super::*;
    use dbmaster::ui::settings::{AppSettings, IconVariant};
    let dir = tempfile::tempdir().unwrap();
    let mut app = OctaApp::new(vec![], AppSettings::default(), IconVariant::Rose);
    let mut before = Vec::new();
    for (id, name) in [("m", "ERP München"), ("z", "ERP Zürich")] {
        let p = dir.path().join(format!("{id}.sqlite"));
        let db = rusqlite::Connection::open(&p).unwrap();
        db.execute_batch("CREATE TABLE Rechnung(id); CREATE TABLE Archiv_rechunng(id); CREATE TABLE Buchung_2026(id)").unwrap();
        drop(db);
        before.push((p.clone(), std::fs::read(&p).unwrap()));
        app.settings.db_connections.push(DbConnection::file(
            id.into(),
            name,
            DbEngine::Sqlite,
            p.to_str().unwrap(),
            false,
        ));
        app.db_browser.expanded.insert((id.into(), String::new()));
    }
    let names = |a: &mut OctaApp, q: &str| {
        catalogue_query(a, q)
            .into_iter()
            .map(|(id, _, name)| (id, name))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(&mut app, "muenchen rechunng"),
        [
            ("m".into(), "Archiv_rechunng".into()),
            ("m".into(), "Rechnung".into())
        ]
    );
    assert_eq!(
        names(&mut app, "\"ERP München\" \"rechunng\""),
        [("m".into(), "Archiv_rechunng".into())]
    );
    assert!(names(&mut app, "muenchen buchung_2025").is_empty());
    assert!(names(&mut app, "muenchen zuerich rechunng").is_empty());
    assert!(names(&mut app, "\"\"").is_empty());
    for (p, bytes) in before {
        assert_eq!(std::fs::read(p).unwrap(), bytes);
    }
}

#[test]
fn partial_catalogue_keeps_real_sqlite_hit_visible_and_openable_without_leaking_path() {
    use super::super::db_tree::{DbTreeAction, DbTreeSearch, render_db_tree};
    use super::*;
    use egui::accesskit::{Action, ActionRequest, Role, TreeId};
    use dbmaster::ui::settings::{AppSettings, IconVariant};

    let dir = tempfile::tempdir().unwrap();
    let good = dir.path().join("private-good.sqlite");
    let bad = dir.path().join("private-unreadable.sqlite");
    rusqlite::Connection::open(&good)
        .unwrap()
        .execute_batch("CREATE TABLE orders(id); INSERT INTO orders VALUES (42);")
        .unwrap();
    std::fs::write(&bad, "this is not a SQLite file").unwrap();
    let good_bytes = std::fs::read(&good).unwrap();
    let bad_bytes = std::fs::read(&bad).unwrap();
    let mut app = OctaApp::new(vec![], AppSettings::default(), IconVariant::Rose);
    for (id, name, path) in [
        ("ok", "Orders", &good),
        ("bad", "private-credential@example.invalid", &bad),
    ] {
        app.settings.db_connections.push(DbConnection::file(
            id.into(),
            name,
            DbEngine::Sqlite,
            path.to_str().unwrap(),
            false,
        ));
        app.db_browser.expanded.insert((id.into(), String::new()));
    }
    let (state, warning) = catalogue_state(&mut app, "orders");
    let TreeSearch::Done { hits, stopped_at } = &state else {
        panic!("A broken database must not hide the readable table: {state:?}");
    };
    assert_eq!(*stopped_at, None);
    assert_eq!(hits.len(), 1);
    assert_eq!((&*hits[0].conn_id, &*hits[0].table), ("ok", "orders"));
    let warning = warning.as_deref().unwrap();
    assert_eq!(
        warning,
        format!("{}: #2", dbmaster::i18n::t("search.scan_failed"))
    );

    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let frame = |events, state: &TreeSearch<DbHit>, warning| {
        let mut action = DbTreeAction::default();
        let mut query = "orders".to_owned();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(420., 640.),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                action = render_db_tree(
                    ui,
                    &app.settings.db_connections,
                    &[],
                    &HashMap::new(),
                    &app.db_browser.expanded,
                    &HashMap::new(),
                    DbTreeSearch {
                        query: &mut query,
                        results: state,
                        warning,
                    },
                );
            },
        );
        out.textures_delta.clear(); // The headless harness paints no graphics.
        let text = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if s.clip_rect.intersects(t.visual_bounding_rect()) => {
                    Some(t.galley.text().to_owned())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        (action, out.platform_output.accesskit_update.unwrap(), text)
    };
    frame(vec![], &state, Some(warning));
    let (_, accessibility, paint) = frame(vec![], &state, Some(warning));
    assert!(paint.contains(warning), "{paint:?}");
    assert!(!paint.contains("private-unreadable.sqlite"));
    // The ordinary connection row displays its configured name. No other
    // painted text (in particular, no diagnostic) may repeat that name.
    assert_eq!(
        paint
            .lines()
            .filter(|s| s.contains("private-credential"))
            .collect::<Vec<_>>(),
        ["▼ private-credential@example.invalid (SQLite)"]
    );
    assert!(!paint.contains("not a database"));
    let hit = accessibility
        .nodes
        .iter()
        .find(|(_, n)| {
            n.role() == Role::Button
                && n.label() == Some("orders")
                && n.supports_action(Action::Focus)
        })
        .unwrap()
        .0;
    let (_, focused, _) = frame(
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: hit,
            data: None,
        })],
        &state,
        Some(warning),
    );
    assert_eq!(focused.focus, hit);
    let (action, _, _) = frame(
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
        &state,
        Some(warning),
    );
    assert_eq!(
        action.open,
        Some(("ok".into(), None, "main".into(), "orders".into()))
    );
    assert_eq!(std::fs::read(&good).unwrap(), good_bytes);
    assert_eq!(std::fs::read(&bad).unwrap(), bad_bytes);

    // No matches does not turn an incomplete search into a claim of absence.
    let (empty, warning) = catalogue_state(&mut app, "zebra");
    assert!(
        matches!(empty, TreeSearch::Failed(ref msg) if msg.ends_with(": #2") && !msg.contains("private"))
    );
    assert_eq!(warning, None);

    // Repair only the test fixture, then repeat the exact original query.
    std::fs::write(&bad, good_bytes).unwrap();
    let (healthy, warning) = catalogue_state(&mut app, "orders");
    assert!(matches!(healthy, TreeSearch::Done { hits, .. } if hits.len() == 2));
    assert_eq!(warning, None);
}

#[test]
fn partial_catalogue_rejects_a_late_warning_after_cancellation_or_replacement() {
    use super::*;
    let mut slot = DbSearchSlot::default();
    let run = slot.start("orders");
    slot.finish(
        &run,
        vec![DbHit {
            conn_id: "ok".into(),
            conn_name: "Orders".into(),
            catalog: None,
            schema: "main".into(),
            table: "orders".into(),
        }],
        None,
        vec![2],
    );
    assert!(slot.warning().is_some());
    let stale = slot.start("orders");
    assert!(matches!(slot.state(), TreeSearch::Running));
    assert_eq!(slot.warning(), None);
    slot.cancel();
    slot.finish(&stale, vec![], None, vec![2]);
    assert!(matches!(slot.state(), TreeSearch::Idle));
    assert_eq!(slot.warning(), None);
    slot.start("orders");
    slot.finish(&stale, vec![], None, vec![2]);
    assert!(matches!(slot.state(), TreeSearch::Running));
    assert_eq!(slot.warning(), None);
}

#[test]
fn partial_catalogue_empty_and_capped_reports_both_reasons() {
    use super::*;
    let mut slot = DbSearchSlot::default();
    let run = slot.start("absent");
    slot.finish(&run, vec![], Some(500), vec![3]);
    let TreeSearch::Failed(message) = slot.state() else {
        panic!("An incomplete search must not claim there were no matches");
    };
    assert!(message.contains(&format!("{}: #3", dbmaster::i18n::t("search.scan_failed"))));
    assert!(message.contains(&dbmaster::i18n::t("treesearch.truncated").replace("{n}", "500")));
}

#[test]
fn partial_catalogue_fallback_keeps_tables_after_catalogue_and_schema_errors() {
    use super::*;
    use dbmaster::data::DataTable;
    use dbmaster::db::{DbConnector, DbWriteMode, DbWriteReport};

    struct SelectiveListings {
        fail_catalogue: bool,
    }
    impl DbConnector for SelectiveListings {
        fn list_catalogs(&mut self) -> anyhow::Result<Vec<String>> {
            Ok(vec!["denied".into(), "catalogue".into()])
        }
        fn list_schemas(&mut self, catalog: Option<&str>) -> anyhow::Result<Vec<String>> {
            match catalog {
                Some("denied") if self.fail_catalogue => anyhow::bail!("private catalogue error"),
                Some("denied") => Ok(Vec::new()),
                Some("catalogue") => Ok(vec!["unreadable".into(), "main".into()]),
                _ => panic!("unexpected catalogue"),
            }
        }
        fn list_tables(&mut self, _: Option<&str>, schema: &str) -> anyhow::Result<Vec<String>> {
            match schema {
                "unreadable" if !self.fail_catalogue => anyhow::bail!("private schema error"),
                "unreadable" => Ok(Vec::new()),
                "main" => Ok(vec!["orders".into()]),
                _ => panic!("unexpected schema"),
            }
        }
        fn query(&mut self, _: &str) -> anyhow::Result<DataTable> {
            panic!("Snowflake walks metadata without a query")
        }
        fn engine(&self) -> DbEngine {
            DbEngine::Snowflake
        }
        fn execute(&mut self, _: &str) -> anyhow::Result<u64> {
            panic!("the search must not write")
        }
        fn write_table(
            &mut self,
            _: Option<&str>,
            _: &str,
            _: &str,
            _: DbWriteMode,
            _: &DataTable,
        ) -> anyhow::Result<DbWriteReport> {
            panic!("the search must not write")
        }
    }

    let mut conn = DbConnection::file("db".into(), "Warehouse", DbEngine::Sqlite, "fixture", false);
    conn.engine = DbEngine::Snowflake;
    for fail_catalogue in [true, false] {
        let scan = catalog_search::scan(
            &mut SelectiveListings { fail_catalogue },
            &conn,
            &catalog_match::Term::parse("orders"),
            &AtomicBool::new(false),
            2,
        )
        .unwrap();
        assert!(scan.incomplete, "failed catalogue: {fail_catalogue}");
        assert!(!scan.capped);
        assert_eq!(scan.schemas, 2);
        assert_eq!(scan.hits.len(), 1);
        let hit = &scan.hits[0];
        assert_eq!(
            (hit.catalog.as_deref(), &*hit.schema, &*hit.table),
            (Some("catalogue"), "main", "orders")
        );
    }
}
