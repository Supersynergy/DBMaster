use super::super::{
    Control, FieldScope, Hit, OctaApp, Role, contact, mapping, origin, run_scoped, run_search,
};
use super::*;
use dbmaster::data::CellValue;
use std::{path::PathBuf, time::Instant};

fn scope() -> FieldScope {
    FieldScope {
        email_domain: true,
        ..Default::default()
    }
}

fn check_domain_hits(hits: &[Hit]) {
    assert!(!hits.is_empty());
    assert!(hits.iter().all(|hit| {
        hit.role == Role::EmailDomain
            && hit.origin.is_some()
            && hit.distance == 0
            && super::super::evidence_label(hit, false).starts_with("Same email domain")
    }));
}

#[test]
fn email_domain_validation_requires_one_bare_exact_dns_name() {
    for s in [
        "example.com",
        "Example.Invalid",
        "xn--bcher-kva.example",
        "a-1.example",
    ] {
        assert!(valid(s), "{s}");
    }
    for s in [
        "@example.com",
        "x@example.com",
        "https://example.com",
        "example.com/",
        "example",
        "example..com",
        "example.com.",
        "-a.example",
        "a_.example",
        "ex ämple.com",
        &format!("{}.com", "a".repeat(64)),
    ] {
        assert!(!valid(s), "{s}");
    }
    assert!(super::super::Query::for_scope("  Example.Invalid ", &scope()).is_ok());
    assert!(super::super::Query::for_scope("a@b.invalid", &scope()).is_err());
    let json = serde_json::to_value(scope()).unwrap();
    assert!(json.get("email_domain").is_none());
}

#[test]
fn email_domain_retains_exact_scope_and_witnesses_across_native_and_projected_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let duck = root.join("crm.duckdb");
    let csv = root.join("list.csv");
    let json = root.join("latest.ndjson");
    let conn = super::super::Connection::open(&duck).unwrap();
    conn.execute_batch(
        "CREATE TABLE leads(id VARCHAR, email VARCHAR, city VARCHAR);
         INSERT INTO leads VALUES ('example.invalid','chosen@Example.Invalid','Berlin'),
          ('leading','not@sub.example.invalid','Berlin'),
          ('suffix','not@example.invalid.net','Berlin'),
          ('prefix','not@otherexample.invalid','Berlin'),
          ('invalid','bad@@example.invalid','Berlin'),
          ('dots','a..b@example.invalid','Berlin'),
          ('colon','a:b@example.invalid','Berlin'),
          ('nbsp','a b@example.invalid','Berlin'),
          ('list','old@example.com;chosen@example.invalid','Berlin'),
          ('wrong city','other@example.invalid','Bonn');",
    )
    .unwrap();
    drop(conn);
    std::fs::write(
        &csv,
        concat!(
            "email,city\n",
            "müller@example.invalid,Berlin\n",
            "not@sub.example.invalid,Berlin\n",
            "not@example.invalid.net,Berlin\n",
        ),
    )
    .unwrap();
    std::fs::write(
        &json,
        r#"{"email":" JSON@EXAMPLE.INVALID ","city":"Berlin"}"#,
    )
    .unwrap();
    let paths = vec![duck.clone(), csv.clone(), json.clone()];
    let mut scoped = scope();
    scoped.criteria.city = "Berlin".into();
    let snapshot = run_scoped(
        paths.clone(),
        "Example.Invalid",
        &Control::default(),
        &scoped,
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert!(snapshot.errors.is_empty());
    check_domain_hits(&snapshot.hits);
    let mut actual = snapshot
        .hits
        .iter()
        .map(|h| h.value.as_str())
        .collect::<Vec<_>>();
    actual.sort_unstable();
    assert_eq!(
        actual,
        [
            "JSON@EXAMPLE.INVALID",
            "chosen@Example.Invalid",
            "müller@example.invalid"
        ]
    );
    assert!(snapshot.decision_context.is_none());
    assert!(contact::Offer::single(&snapshot, "chosen@example.invalid").is_none());
    assert!(snapshot.hits.iter().any(
        |h| h.path == duck && matches!(h.origin.as_ref(), Some(origin::Anchor::Native { .. }))
    ));
    assert!(
        snapshot
            .hits
            .iter()
            .any(|h| h.path == json && matches!(h.origin.as_ref(), Some(origin::Anchor::Jsonl(_))))
    );
    let usual = run_search(paths, "example.invalid", &Control::default(), |_| {}).unwrap();
    assert_eq!(usual.hits[0].role, Role::Id);
    assert!(!usual.hits.iter().any(|hit| hit.role == Role::EmailDomain));
}

#[test]
fn email_domain_uses_loaded_edits_and_never_activates_batch_or_contact() {
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let ctx = egui::Context::default();
    app.open_new_table_tab(2, 1);
    let tab = &mut app.tabs[app.active_tab];
    tab.table.columns[0].name = "email".into();
    tab.table.columns[1].name = "city".into();
    tab.table.rows[0][0] = CellValue::String("new@example.invalid".into());
    tab.table.rows[0][1] = CellValue::String("Berlin".into());
    app.open_lead_email_domain(&ctx);
    assert!(app.multi_search.lead.scope.email_domain);
    assert!(!app.multi_search.lead.batch_mode);
    app.multi_search.query = "example.invalid".into();
    app.multi_search.lead.scope.criteria.city = "Berlin".into();
    super::super::tests::submit_from_panel(&mut app, &ctx);
    super::super::tests::wait_lead(&mut app, &ctx);
    let hits = &app.multi_search.lead.snapshot.hits;
    assert_eq!(hits.len(), 1);
    check_domain_hits(hits);
    assert_eq!(hits[0].value, "new@example.invalid");
    assert!(matches!(
        hits[0].origin.as_ref(),
        Some(origin::Anchor::Loaded(_))
    ));
    assert!(contact::Offer::single(&app.multi_search.lead.snapshot, &hits[0].value).is_none());
    app.open_lead_batch(&ctx);
    assert!(app.multi_search.lead.batch.draft.is_empty());
}

#[test]
#[ignore = "read-only domain search benchmark on the real DuckDB fixture; counts and timings only"]
fn benchmark_real_email_domain_leads() {
    let path = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").expect("benchmark fixture"));
    let path = path.canonicalize().expect("benchmark fixture must exist");
    let conn = super::super::open(&path).expect("benchmark source read-only");
    let domain: String = conn
        .query_row(
            r"SELECT lower(split_part(trim(email), '@', 2)) FROM main.leads
          WHERE rowid < 100000 AND regexp_full_match(trim(email),
              '[a-zA-Z0-9_%+-]+([.][a-zA-Z0-9_%+-]+)*@[a-zA-Z0-9-]+[.][a-zA-Z0-9.-]+')
          ORDER BY rowid LIMIT 1",
            [],
            |r| r.get(0),
        )
        .expect("read-only domain sample");
    assert!(valid(&domain), "benchmark domain fixture");
    let expected = conn.prepare(
        r#"SELECT rowid, trim(email) FROM main.leads
           WHERE regexp_full_match(trim(email), '[\p{L}\p{M}\p{N}!#$%&''*+/=?^_`{|}~-]+([.][\p{L}\p{M}\p{N}!#$%&''*+/=?^_`{|}~-]+)*@[a-zA-Z0-9.-]+')
              AND lower(split_part(trim(email), '@', 2)) COLLATE "binary" = lower(?) COLLATE "binary"
           ORDER BY trim(email) COLLATE "binary", rowid LIMIT 60"#)
        .expect("prepare independent domain oracle")
        .query_map([&domain], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        .expect("read-only domain oracle").collect::<duckdb::Result<Vec<_>>>().expect("domain oracle output");
    drop(conn);
    let mut domain_scope = scope();
    domain_scope.schema = "main".into();
    domain_scope.table = "leads".into();
    domain_scope.column = "email".into();
    let start = Instant::now();
    let out = run_scoped(
        vec![path.clone()],
        &domain,
        &Control::default(),
        &domain_scope,
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .expect("domain search");
    let ms = start.elapsed().as_millis();
    assert!(out.errors.is_empty() && out.finished);
    check_domain_hits(&out.hits);
    let mut actual = out
        .hits
        .iter()
        .map(|hit| {
            let Some(origin::Anchor::Native { rowid, .. }) = &hit.origin else {
                panic!("native domain proof");
            };
            (*rowid, hit.value.clone())
        })
        .collect::<Vec<_>>();
    let mut expected = expected;
    expected.sort_unstable();
    actual.sort_unstable();
    assert!(
        actual == expected,
        "domain search differs from strict SQL oracle"
    );
    let hit = &out.hits[0];
    let Some(origin::Anchor::Native {
        rowid,
        digest,
        version,
    }) = hit.origin.clone()
    else {
        panic!("native proof");
    };
    let (_, page, row, column) = origin::open_native(
        path,
        hit.table.clone(),
        hit.column.clone(),
        rowid,
        digest,
        version,
    )
    .expect("read-only original email row");
    assert!(maybe_matches(
        &page.get(row, column).expect("original email").to_string(),
        &domain
    ));
    println!(
        "real_email_domain elapsed_ms={ms} checked_results={} exact_oracle=true original_reread=1",
        actual.len()
    );
}
