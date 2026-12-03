use super::{join_path, split_path};

#[test]
fn path_roundtrip() {
    assert_eq!(split_path(""), Vec::<&str>::new());
    assert_eq!(split_path("main"), vec!["main"]);
    assert_eq!(split_path("main\u{1f}sales"), vec!["main", "sales"]);
    assert_eq!(join_path(&["main", "sales"]), "main\u{1f}sales");
    assert_eq!(join_path(&["public"]), "public");
}

fn catalogue_query(app: &mut super::OctaApp, query: &str) -> Vec<(String, String, String)> {
    use super::{TreeSearch, egui};
    use std::time::{Duration, Instant};
    app.db_browser.search_query = query.into();
    app.start_db_search(&egui::Context::default());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        {
            let slot = app.db_browser.search.lock().unwrap();
            match &slot.state {
                TreeSearch::Done { hits, stopped_at } => {
                    assert_eq!(*stopped_at, None);
                    return hits
                        .iter()
                        .map(|h| (h.conn_id.clone(), h.schema.clone(), h.table.clone()))
                        .collect();
                }
                TreeSearch::Running => {}
                state => panic!("Unexpected search state: {state:?}"),
            }
        }
        assert!(Instant::now() < deadline, "Search did not finish");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn catalogue_context_searches_two_real_sqlite_connections_and_keeps_sources() {
    use super::*;
    use octa::db::DbEngine;
    use octa::ui::settings::{AppSettings, IconVariant};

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
        let _cap = octa::formats::ThreadRowCap::new(2);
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
    use octa::ui::settings::{AppSettings, IconVariant};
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
