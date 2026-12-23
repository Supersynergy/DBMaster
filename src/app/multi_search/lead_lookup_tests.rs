use super::*;
use std::time::{Duration, Instant};

fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("crm.duckdb");
    let second = dir.path().join("names.ddb");
    let conn = Connection::open(&first).unwrap();
    conn.execute_batch(
        r#"CREATE SCHEMA "crm";
           CREATE TABLE "crm"."crm"."outreach" (id VARCHAR, email VARCHAR, "company name" VARCHAR, notes VARCHAR);
           INSERT INTO "crm"."crm"."outreach" VALUES
             ('00077', 'A@EXAMPLE.ORG ', 'Martha', 'Marhta'),
             ('77', 'other@example.org', 'Müller', 'A@EXAMPLE.ORG');
           CREATE TABLE main."hidden""table" AS
                SELECT 'Marhta' AS id, 'none' AS company_name, 'none@example.org' AS email;
           CREATE TABLE main.deep AS SELECT i AS id, 'bulk' AS company_name FROM range(600) r(i);
           CREATE VIEW main.ignored AS SELECT 'Marhta' AS company_name;"#,
    )
    .unwrap();
    drop(conn);
    let conn = Connection::open(&second).unwrap();
    conn.execute_batch(
        "CREATE TABLE people (record_id VARCHAR, full_name VARCHAR, email VARCHAR);
         INSERT INTO people VALUES ('RE-01', 'MarhTa', 'duplicate@example.org'),
              ('RE-02', 'Marta', 'second@example.org'),
              ('sales@eu', 'Li', 'li@example.org'),
              ('lead_001234_89ab88def', 'lead_001234_89ab88def', 'machine@example.org'),
              ('U-03', 'C3M', 'c3m@example.org'),
              ('U-04', 'acbdfegh', 'two-swaps@example.org'),
              ('U-05', 'Jo—Hn', 'multipiece@example.org');",
    )
    .unwrap();
    drop(conn);
    (dir, first, second)
}

#[cfg(unix)]
#[test]
fn spreadsheet_separator_keeps_mixed_source_order_and_reopens_original() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let csv = root.join("from-spreadsheet.csv");
    let duck = root.join("crm.duckdb");
    let input = "\u{feff}sep=;\r\nid;company_name;email\r\n0007;North Ridge;exact@example.invalid\r\n0008;Northbidge;other@example.invalid\r\n";
    std::fs::write(&csv, input.as_bytes()).unwrap();
    Connection::open(&duck).unwrap().execute_batch(
        "CREATE TABLE leads AS SELECT 'Northridge' AS id, 'Exact CRM' AS company_name"
    ).unwrap();
    let paths = vec![csv.clone(), duck.clone()];
    let control = Control::default();
    let names = run_search(paths.clone(), "Northridge", &control, |_| {}).unwrap();
    assert!(names.errors.is_empty());
    assert_eq!(names.hits[0].role, Role::Id);
    assert_eq!(names.hits[0].path, duck);
    let csv_hit = names.hits.iter().find(|h| h.path == csv && h.distance == 1 && h.value == "Northbidge").unwrap();
    assert_eq!(csv_hit.column, "company_name");
    let Some(origin::Anchor::Delimited(bookmark)) = &csv_hit.origin else {
        panic!("CSV original position must carry a verified locator");
    };
    let original = bookmark.read_checked(&control, "company_name").unwrap();
    assert_eq!(original.table.get(0, original.column).unwrap().to_string(), "Northbidge");

    let out = run_search(paths, "EXACT@example.invalid", &control, |_| {}).unwrap();
    assert_eq!(out.hits.len(), 1);
    assert_eq!(out.hits[0].role, Role::Email);
    assert_eq!(out.hits[0].path, csv);
    assert_eq!(std::fs::read(&csv).unwrap(), input.as_bytes());
}

#[test]
fn catalogue_scope_choice_limits_source_table_and_field_without_starting_search() {
    let (_dir, one, two) = fixture();
    let one = one.canonicalize().unwrap();
    let two = two.canonicalize().unwrap();
    let source = SourceKey::Native(one.clone());
    let other = SourceKey::Native(two.clone());
    let sources = BTreeMap::from([
        (source.clone(), ("crm".into(), one.clone())),
        (other.clone(), ("people".into(), two.clone())),
    ]);
    let mut lead = LeadLookup::default();
    lead.scope.criteria.city = "Berlin".into();
    lead.adopt_catalogue_scope(
        mapping::ScopeChoice {
            source,
            schema: "crm".into(),
            table: "outreach".into(),
            column: "id".into(),
            append: false,
            binding: None,
        },
        &sources,
    );
    assert_eq!(lead.excluded, BTreeSet::from([other]));
    assert_eq!(lead.scope.criteria.city, "Berlin");
    assert!(lead.rx.is_none());
    assert!(lead.submitted_scope.table.is_empty());
    assert_eq!(lead.scope.table, "outreach");
    assert_eq!(lead.scope.column, "id");
    // Run the same table and field filter without the unrelated city operand.
    lead.scope.criteria.city.clear();
    let result = run_scoped(
        vec![one],
        "00077",
        &Control::default(),
        &lead.scope,
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.hits[0].table, r#""crm"."outreach""#);
    assert_eq!(result.hits[0].column, "id");
}

#[test]
fn catalogue_ranges_union_sources_tables_and_columns_in_single_and_batch_search() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let crm = root.join("crm.duckdb");
    let people = root.join("people.duckdb");
    let extra = root.join("omitted.csv");
    {
        let c = Connection::open(&crm).unwrap();
        c.execute_batch(
            "CREATE TABLE accounts(id VARCHAR, email VARCHAR, company_name VARCHAR);
             INSERT INTO accounts VALUES ('Nortbridge Partners','selected@example.invalid','Northbridge Partners');
             CREATE TABLE do_not_search(id VARCHAR, email VARCHAR);
             INSERT INTO do_not_search VALUES ('Nortbridge Partners','excluded@example.invalid');"
        ).unwrap();
        let p = Connection::open(&people).unwrap();
        p.execute_batch(
            "CREATE TABLE contacts(id VARCHAR, full_name VARCHAR, email VARCHAR);
             INSERT INTO contacts VALUES ('Nortbridge Partners','Northbridge Partners','excluded@example.invalid');"
        ).unwrap();
        std::fs::write(
            &extra,
            "id,email\nNortbridge Partners,excluded@example.invalid\n",
        )
        .unwrap();
    }
    let crm_key = SourceKey::Native(crm.clone());
    let people_key = SourceKey::Native(people.clone());
    let sources = BTreeMap::from([
        (crm_key.clone(), ("crm".into(), crm.clone())),
        (people_key.clone(), ("people".into(), people.clone())),
        (
            SourceKey::Native(extra.clone()),
            ("extra".into(), extra.clone()),
        ),
    ]);
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let ctx = egui::Context::default();
    let lead = &mut app.multi_search.lead;
    lead.scope.table = "old-table".into();
    for (source, table, column) in [
        (crm_key.clone(), "accounts", "id"),
        (people_key.clone(), "contacts", "full_name"),
        (crm_key.clone(), "accounts", "email"),
        (crm_key.clone(), "accounts", "email"), // duplicate is idempotent
    ] {
        let SourceKey::Native(path) = &source else {
            unreachable!()
        };
        let binding = CheckedNative {
            source: NativeBinding::DuckDb(DuckBinding::capture(path, None).unwrap()),
            aliases: vec![],
        };
        lead.adopt_catalogue_scope(
            mapping::ScopeChoice {
                source,
                schema: "main".into(),
                table: table.into(),
                column: column.into(),
                append: true,
                binding: Some(binding),
            },
            &sources,
        );
    }
    assert!(lead.scope.table.is_empty());
    assert_eq!(lead.scope.ranges.as_ref().unwrap().len(), 3);
    assert!(lead.rx.is_none());
    let scope = lead.scope.clone();
    let paths = vec![crm.clone(), people.clone(), extra.clone()];
    let result = run_scoped(
        paths.clone(),
        "Nortbridge Partners",
        &Control::default(),
        &scope,
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert_eq!(result.hits.len(), 2);
    assert_eq!(
        (
            &result.hits[0].path,
            result.hits[0].role,
            result.hits[0].column.as_str()
        ),
        (&crm, Role::Id, "id")
    );
    assert_eq!(
        (
            &result.hits[1].path,
            result.hits[1].role,
            result.hits[1].distance
        ),
        (&people, Role::Person, 1)
    );
    assert!(result.hits.iter().all(|hit| hit.origin.is_some()));

    let mut intersect = scope.clone();
    intersect.column = "full_name".into();
    let result = run_scoped(
        paths.clone(),
        "Nortbridge Partners",
        &Control::default(),
        &intersect,
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert_eq!(
        result.hits.iter().map(|hit| &hit.path).collect::<Vec<_>>(),
        vec![&people]
    );

    app.open_lead_batch(&ctx);
    let lead = &mut app.multi_search.lead;
    lead.batch.draft =
        "Nortbridge Partners\nselected@example.invalid\nexcluded@example.invalid".into();
    lead.batch.mode = batch::Mode::Mixed;
    lead.start_batch_request(
        paths,
        vec![],
        scope.clone(),
        BTreeSet::from([crm_key, people_key]),
        &app.tabs,
        ctx.clone(),
    )
    .unwrap();
    wait_lead(&mut app, &ctx);
    let batch = app.multi_search.lead.batch.result.as_ref().unwrap();
    assert_eq!(batch.lanes.len(), 2);
    assert_eq!(batch.summary(0).hits[0].role, Role::Id);
    assert!(
        batch
            .summary(0)
            .suggestions
            .iter()
            .any(|hit| hit.path == people)
    );
    assert_eq!(batch.summary(1).hits[0].role, Role::Email);
    assert!(batch.summary(2).hits.is_empty());

    let empty = FieldScope {
        ranges: Some(vec![]),
        ..Default::default()
    };
    assert!(
        run_scoped(
            vec![crm.clone()],
            "Nortbridge Partners",
            &Control::default(),
            &empty,
            &mapping::Mappings::default(),
            None,
            |_| {}
        )
        .is_err()
    );
    let serialized = serde_json::to_value(&scope).unwrap();
    assert!(serialized.get("ranges").is_none());
    Connection::open(&crm)
        .unwrap()
        .execute_batch("ALTER TABLE accounts ADD COLUMN changed INTEGER")
        .unwrap();
    assert!(
        run_scoped(
            vec![crm],
            "Nortbridge Partners",
            &Control::default(),
            &scope,
            &mapping::Mappings::default(),
            None,
            |_| {}
        )
        .is_err()
    );
}



#[cfg(unix)]
#[test]
fn changed_range_binding_withdraws_provisional_and_final_hits() {
    let (dir, crm, other) = fixture();
    let path = crm.canonicalize().unwrap();
    let alias = dir.path().join("catalogue.ddb");
    std::os::unix::fs::symlink(&path, &alias).unwrap();
    let key = SourceKey::Native(path.clone());
    let scope = FieldScope {
        ranges: Some(vec![RangePick {
            source: key, schema: "crm".into(), table: "outreach".into(), column: "id".into(),
            binding: Some(Arc::new(CheckedNative {
                source: NativeBinding::DuckDb(DuckBinding::capture(&path, None).unwrap()),
                aliases: vec![NativeBinding::DuckDb(DuckBinding::capture(&alias, Some(&path)).unwrap())],
            })),
        }]),
        ..FieldScope::default()
    };
    // This worker opens the pinned physical path. Leave this binding valid
    // but move the alias originally selected in the catalogue.
    let input = NativeInputs {
        paths: vec![path.clone()],
        native_aliases: BTreeMap::from([(path.clone(), (NativeKind::DuckDb, [path.clone()].into()))]),
    };
    let initial = run_scoped(input.clone(), "00077", &Control::default(), &scope,
        &mapping::Mappings::default(), None, |_| {}).unwrap();
    assert_eq!(initial.hits.len(), 1);
    let control = Control::default();
    *control.after_native_scan.lock().unwrap() = Some(Box::new(move |_| {
        std::fs::remove_file(&alias).unwrap();
        std::os::unix::fs::symlink(other, alias).unwrap();
    }));
    let result = run_scoped(input, "00077", &control, &scope, &mapping::Mappings::default(), None,
        |preliminary| assert!(preliminary.hits.is_empty())).unwrap();
    assert!(result.hits.is_empty());
    assert!(result.native_files_failed.contains(&path));

    let (_send, receive) = mpsc::channel();
    let mut lead = LeadLookup::default();
    lead.rx = Some(receive);
    lead.submitted_scope = scope;
    lead.snapshot = initial;
    lead.refresh_coverage(&[], &egui::Context::default());
    assert!(lead.snapshot.hits.is_empty(), "the UI also drops an already published preview");
}

#[cfg(unix)]
#[test]
fn literal_catalogue_ranges_do_not_fall_through_to_trimmed_lookalikes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let duck = root.join("crm.duckdb");
    let sqlite = root.join("people.sqlite");
    let seed = r#"CREATE TABLE " leads " (" id " VARCHAR, id VARCHAR, email VARCHAR);
        INSERT INTO " leads " VALUES ('key-007','key-007','included@example.invalid');
        CREATE TABLE leads (" id " VARCHAR, id VARCHAR, email VARCHAR);
        INSERT INTO leads VALUES ('key-007','key-007','excluded@example.invalid');"#;
    Connection::open(&duck).unwrap().execute_batch(seed).unwrap();
    rusqlite::Connection::open(&sqlite).unwrap().execute_batch(seed).unwrap();
    let sources = BTreeSet::from([
        SourceKey::Native(duck.clone()),
        SourceKey::Native(sqlite.clone()),
    ]);
    let ranges: Vec<_> = sources.iter().cloned().map(|source| RangePick {
        source,
        schema: "main".into(),
        table: " leads ".into(),
        column: " id ".into(),
        binding: None,
    }).collect();
    let scope = FieldScope {
        ranges: Some(ranges),
        ..Default::default()
    };
    let paths = vec![duck, sqlite];
    let mismatched = &scope.ranges.as_ref().unwrap()[0].source;
    assert!(!scope.allows_relation(mismatched, Some("MAIN"), " leads "));
    assert!(!scope.allows_column(mismatched, Some("main"), " leads ", " ID "));
    let exact = run_scoped(
        paths.clone(),
        "key-007",
        &Control::default(),
        &scope,
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert_eq!(exact.hits.len(), 2, "{:?}", exact.errors);
    for hit in &exact.hits {
        assert_eq!(hit.role, Role::Id);
        assert!(hit.table.contains(r#"" leads ""#));
        assert_eq!(hit.column, " id ");
        assert!(hit.origin.is_some());
    }

    let mut app = OctaApp::new(vec![], Default::default(), dbmaster::ui::settings::IconVariant::Rose);
    let ctx = egui::Context::default();
    app.open_lead_batch(&ctx);
    let lead = &mut app.multi_search.lead;
    lead.batch.draft = "key-007".into();
    lead.batch.mode = batch::Mode::Mixed;
    lead.start_batch_request(paths, vec![], scope, sources, &app.tabs, ctx.clone()).unwrap();
    wait_lead(&mut app, &ctx);
    let batch = app.multi_search.lead.batch.result.as_ref().unwrap();
    let summary = batch.summary(0);
    assert_eq!(summary.hits.len(), 2);
    assert!(summary.hits.iter().all(|hit|
        hit.role == Role::Id && hit.column == " id " && hit.table.contains(r#"" leads ""#)
            && hit.origin.is_some()
    ));
}

#[test]
fn ambiguous_loaded_field_cannot_reuse_a_range_selection() {
    let mut app = OctaApp::new(vec![], Default::default(), dbmaster::ui::settings::IconVariant::Rose);
    app.open_new_table_tab(2, 1);
    let tab = &mut app.tabs[app.active_tab];
    tab.table.columns[0].name = "id".into();
    tab.table.columns[1].name = "other".into();
    let scope = FieldScope {
        ranges: Some(vec![RangePick {
            source: SourceKey::Loaded(tab.id.0), schema: String::new(), table: String::new(),
            column: "id".into(), binding: None,
        }]),
        ..FieldScope::default()
    };
    assert!(loaded::Target::from_tab(tab, &mapping::Mappings::default()).scoped(&scope).is_some());
    tab.table.columns[1].name = "ID".into();
    assert!(loaded::Target::from_tab(tab, &mapping::Mappings::default()).scoped(&scope).is_none());
    tab.table.columns[0].name = "other".into();
    assert!(loaded::Target::from_tab(tab, &mapping::Mappings::default()).scoped(&scope).is_none(),
        "renaming the selected column does not redirect to a case variant");
}

#[test]
fn lead_exact_before_fuzzy_across_files_and_quoted_tables() {
    let (_dir, one, two) = fixture();
    let before = std::fs::read(&one).unwrap();
    let paths = vec![one.clone(), two.clone(), one.clone()];
    let control = Control::default();
    let mut intermediate = Vec::new();
    let out = run_search(paths, "Marhta", &control, |state| {
        intermediate.push(state.hits.iter().map(|h| h.role).collect::<Vec<_>>())
    })
    .unwrap();
    assert!(out.finished);
    assert!(out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!(intermediate[0], [Role::Id]);
    assert_eq!(out.hits[0].role, Role::Id);
    assert_eq!(out.hits[0].table, r#""main"."hidden""table""#);
    assert_eq!(out.hits[1].role, Role::Person);
    assert_eq!(out.hits[1].distance, 0);
    let transposed = out.hits.iter().find(|h| h.role == Role::Company).unwrap();
    assert_eq!(transposed.distance, 1);
    assert_eq!(transposed.column, "company name");
    assert_eq!(transposed.path, one.canonicalize().unwrap());
    assert!(
        !out.hits
            .iter()
            .any(|h| h.column == "notes" || h.table.contains("ignored"))
    );
    assert_eq!(std::fs::read(one).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn direct_duckdb_mixes_multiple_tables_and_other_files_without_opening_tabs() {
    let (dir, crm, names) = fixture();
    let crm = crm.canonicalize().unwrap();
    let names = names.canonicalize().unwrap();
    let alias = dir.path().join("selected.ddb");
    std::os::unix::fs::symlink(&crm, &alias).unwrap();
    let csv = dir.path().canonicalize().unwrap().join("external.csv");
    std::fs::write(
        &csv,
        "id,full_name,email\nCRM-11,Martha,shared@sample.invalid\n",
    )
    .unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.multi_search
        .lead
        .add_direct_files(vec![alias.clone(), names.clone(), csv.clone()]);
    let (sources, _, native_aliases) = lead_sources(&app);
    let paths = vec![crm.clone(), names.clone(), csv];
    assert_eq!(sources.len(), paths.len());
    let native = NativeInputs {
        paths,
        native_aliases,
    };
    let control = Control::default();
    let context = egui::Context::default();
    let found = run_scoped(
        native.clone(),
        "Marhta",
        &control,
        &FieldScope::default(),
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert!(found.finished && found.errors.is_empty());
    assert_eq!((&found.hits[0].path, found.hits[0].role), (&crm, Role::Id));
    assert!(
        found
            .hits
            .iter()
            .any(|hit| hit.path == crm && hit.role == Role::Company && hit.distance == 1)
    );
    assert!(
        found
            .hits
            .iter()
            .any(|hit| hit.path == names && hit.role == Role::Person)
    );
    assert!(
        found
            .hits
            .iter()
            .filter(|hit| hit.path == crm)
            .map(|hit| &hit.table)
            .collect::<BTreeSet<_>>()
            .len()
            >= 2
    );

    let original = found.hits[0].clone();
    app.begin_lead_origin(original.clone());
    let inspector = app
        .multi_search
        .lead
        .duckdb_origin
        .as_mut()
        .expect("direct DuckDB preview");
    let start = Instant::now();
    loop {
        inspector.advance(&context).unwrap();
        if let Some((table, col)) = &inspector.record {
            assert_eq!(table.row_count(), 1);
            assert_eq!(table.get(0, *col).unwrap().to_string(), "Marhta");
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(8));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(app.tabs.iter().all(|tab| tab.table.col_count() == 0));

    app.open_lead_batch(&context);
    let lead = &mut app.multi_search.lead;
    lead.batch.draft = "a@example.org\n00077\nMarhta".into();
    lead.batch.mode = batch::Mode::Mixed;
    lead.start_batch_request(
        native,
        vec![],
        FieldScope::default(),
        sources.keys().cloned().collect(),
        &app.tabs,
        context.clone(),
    )
    .unwrap();
    wait_lead(&mut app, &context);
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    assert_eq!(result.lanes.len(), 3);
    assert_eq!(result.summary(0).hits[0].role, Role::Email);
    assert_eq!(result.summary(1).hits[0].role, Role::Id);
    let mixed = result.summary(2);
    assert_eq!(mixed.hits[0].role, Role::Id);
    assert!(
        mixed
            .suggestions
            .iter()
            .any(|hit| hit.role == Role::Person || hit.role == Role::Company)
    );

    app.begin_lead_origin(original.clone());
    std::fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(&names, &alias).unwrap();
    app.poll_lead_origin(&context);
    assert!(app.multi_search.lead.duckdb_origin.is_none());
    assert!(app.multi_search.lead.origin_error.is_some());
    app.begin_lead_origin(original);
    assert!(app.multi_search.lead.duckdb_origin.is_none());
    assert!(app.multi_search.lead.origin_error.is_some());
}

#[cfg(unix)]
#[test]
fn direct_duckdb_alias_change_withdraws_single_and_batch_evidence() {
    let (dir, crm, names) = fixture();
    let path = crm.canonicalize().unwrap();
    let replacement = names.canonicalize().unwrap();
    let link = dir.path().join("chosen.duckdb");
    let retarget = |target: &Path| {
        if link.is_symlink() {
            std::fs::remove_file(&link).unwrap();
        }
        std::os::unix::fs::symlink(target, &link).unwrap();
    };
    retarget(&path);
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.multi_search.lead.add_direct_files(vec![link.clone()]);
    let (sources, _, native_aliases) = lead_sources(&app);
    let input = NativeInputs {
        paths: vec![path.clone()],
        native_aliases,
    };
    let control = Control::default();
    let link_hook = link.clone();
    let replacement_hook = replacement.clone();
    *control.after_native_scan.lock().unwrap() = Some(Box::new(move |_| {
        std::fs::remove_file(&link_hook).unwrap();
        std::os::unix::fs::symlink(replacement_hook, link_hook).unwrap();
    }));
    let result = run_scoped(
        input.clone(),
        "00077",
        &control,
        &FieldScope::default(),
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert!(result.hits.is_empty());
    assert!(result.native_files_failed.contains(&path));
    let split = input.clone().split();
    assert!(split.duckdb.is_empty());
    assert!(split.projected.get(&path).unwrap().is_err());

    retarget(&path);
    let ctx = egui::Context::default();
    app.open_lead_batch(&ctx);
    let lead = &mut app.multi_search.lead;
    lead.batch.draft = "00077".into();
    lead.batch.mode = batch::Mode::Exact;
    lead.start_batch_request(
        input,
        vec![],
        FieldScope::default(),
        sources.keys().cloned().collect(),
        &app.tabs,
        ctx.clone(),
    )
    .unwrap();
    // A worker delivery can wait in the channel until a later UI frame.
    // Wait for that delivery without polling; then retarget the original alias.
    let begin = Instant::now();
    let event = loop {
        let rx = app.multi_search.lead.rx.as_ref().unwrap();
        if let Ok(event) = rx.recv_timeout(Duration::from_millis(20)) {
            if matches!(event, Event::Batch(_, _)) {
                break event;
            }
        }
        assert!(begin.elapsed() < Duration::from_secs(8));
    };
    let Event::Batch(before, bindings) = event else {
        unreachable!()
    };
    assert_eq!(before.summary(0).hits[0].value, "00077");
    assert_eq!(bindings.len(), 1);
    retarget(&replacement);
    let (send, receive) = mpsc::channel();
    send.send(Event::Batch(before, bindings)).unwrap();
    app.multi_search.lead.rx = Some(receive);
    app.multi_search.lead.poll();
    let after = app.multi_search.lead.batch.result.as_ref().unwrap();
    assert!(after.summary(0).partial && after.summary(0).hits.is_empty());
}

#[cfg(unix)]
#[test]
fn utf16_lead_sources_keep_original_names_and_exact_ids() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let csv = root.join("excel.CSV");
    let zstd = root.join("people.TAB.zst");
    let csv_data = "sep=;\r\nid;email;company_name;notes\r\n0007;lead@sample.invalid;Märtha Corp;\"東京\r\n😀\"\r\n";
    let people = "id\tperson_name\temail\nlead@sample.invalid\tJörg Lenz\tother@sample.invalid\n";
    let byte_order = |text: &str, be| {
        let (bom, encode) = if be {
            ([0xfe, 0xff], u16::to_be_bytes as fn(u16) -> [u8; 2])
        } else {
            ([0xff, 0xfe], u16::to_le_bytes as fn(u16) -> [u8; 2])
        };
        bom.into_iter().chain(text.encode_utf16().flat_map(encode)).collect::<Vec<_>>()
    };
    let bytes = byte_order(csv_data, false);
    std::fs::write(&csv, &bytes).unwrap();
    let packed = zstd::stream::encode_all(byte_order(people, true).as_slice(), 1).unwrap();
    std::fs::write(&zstd, &packed).unwrap();
    let mut app = OctaApp::new(vec![], Default::default(), dbmaster::ui::settings::IconVariant::Rose);
    let ctx = egui::Context::default();
    let paths = vec![csv.clone(), zstd.clone()];
    app.multi_search.lead.add_direct_files(paths.clone());
    let (_, _, native_aliases) = lead_sources(&app);
    let inputs = NativeInputs { paths: paths.clone(), native_aliases };
    let control = Control::default();
    let search = |q| {
        let result = run_scoped(inputs.clone(), q, &control, &FieldScope::default(),
            &mapping::Mappings::default(), None, |_| {}).unwrap();
        assert!(result.finished && result.errors.is_empty() && result.native_failed.is_empty());
        result.hits
    };
    let email = search("lead@sample.invalid");
    assert_eq!(email.iter().map(|h| (h.role, &h.path)).collect::<Vec<_>>(),
        vec![(Role::Email, &csv), (Role::Id, &zstd)]);
    assert_eq!(search("0007")[0].value, "0007");
    assert!(!search("7").iter().any(|h| h.role == Role::Id));
    for (q, path, raw) in [("Marhta Corp", &csv, "Märtha Corp"), ("Jorg Lnez", &zstd, "Jörg Lenz")] {
        let hits = search(q);
        let item = hits.iter().find(|h| &h.path == path && h.distance == 1).unwrap();
        let Some(origin::Anchor::Delimited(bookmark)) = &item.origin else { panic!("Missing UTF-16 original") };
        let row = bookmark.read_checked(&control, &item.column).unwrap();
        assert_eq!(row.table.get(0, row.column).unwrap().to_string(), raw);
        if path == &csv {
            assert_eq!(row.table.get(0, 3).unwrap().to_string(), "東京\r\n😀");
        }
    }
    app.open_lead_batch(&ctx);
    let lead = &mut app.multi_search.lead;
    lead.batch.draft = "lead@sample.invalid\nMarhta Corp\nJorg Lnez".into();
    lead.batch.mode = batch::Mode::Mixed;
    lead.start_batch_request(inputs.clone(), vec![], FieldScope::default(),
        paths.into_iter().map(SourceKey::Native).collect(), &app.tabs, ctx.clone()).unwrap();
    wait_lead_for(&mut app, &ctx, Duration::from_secs(8));
    let out = app.multi_search.lead.batch.result.as_ref().unwrap();
    assert_eq!(out.summary(0).hits[0].role, Role::Email);
    assert_eq!(out.summary(1).hits[0].value, "Märtha Corp");
    assert_eq!(out.summary(2).hits[0].value, "Jörg Lenz");
    let Some(origin::Anchor::Delimited(bookmark)) = &email[1].origin else { panic!("Missing UTF-16 ID original") };
    assert_eq!(std::fs::read(&csv).unwrap(), bytes);
    assert_eq!(std::fs::read(&zstd).unwrap(), packed);
    std::fs::rename(&zstd, root.join("old.tab.zst")).unwrap();
    assert!(bookmark.read_checked(&control, &email[1].column).is_err());
    assert!(app.tabs.iter().all(|tab| tab.table.col_count() == 0));
}

#[test]
fn malformed_utf16_leads_fail_closed_without_replacement_matches() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("broken.TSV");
    let mut bytes = vec![0xff, 0xfe];
    bytes.extend("email\tcompany_name\nlead@sample.invalid\tValid Corp\n".encode_utf16().flat_map(u16::to_le_bytes));
    for _ in 0..4000 {
        bytes.extend("other@sample.invalid\tOther\n".encode_utf16().flat_map(u16::to_le_bytes));
    }
    bytes.extend(0xd800u16.to_le_bytes()); // dangling high surrogate
    std::fs::write(&path, bytes).unwrap();
    let binding = delimited::Binding::detect(&path, true, None).unwrap();
    assert_eq!(binding.headers(), ["email", "company_name"]);
    let snapshot = run_search(vec![path.clone()], "lead@sample.invalid", &Control::default(), |_| {}).unwrap();
    assert!(snapshot.finished && snapshot.native_failed.contains(&(path.clone(), "broken.TSV".into())));
    assert!(snapshot.hits.is_empty() && snapshot.decision_context.is_none());
}

#[cfg(unix)]
#[test]
fn compressed_direct_leads_rank_and_reopen_from_the_selected_archive() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let gzip = root.join("inbound.CSV.GZ");
    let zstd = root.join("people.TAB.zst");
    let unsupported = root.join("general.tar.gz");
    std::fs::write(&unsupported, b"not a single CSV").unwrap();
    let mut member = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    member.write_all(b"\xef\xbb\xbfsep=;\r\nid;email;company_name;notes\r\n").unwrap();
    let mut packed = member.finish().unwrap();
    let mut member = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    member.write_all(b"C01;lead@sample.invalid;Martha Corp;\"line one\r\nline two;extra\"\r\n").unwrap();
    packed.extend(member.finish().unwrap());
    std::fs::write(&gzip, &packed).unwrap();
    let people = b"id\tfull_name\temail\nlead@sample.invalid\tMartha Corp\tother@sample.invalid\n";
    std::fs::write(&zstd, zstd::stream::encode_all(&people[..], 1).unwrap()).unwrap();
    let duck = root.join("imports.duckdb");
    Connection::open(&duck).unwrap().execute_batch("CREATE TABLE imports AS SELECT 'Marhta Corp' AS id").unwrap();
    let mut app = OctaApp::new(vec![], Default::default(), dbmaster::ui::settings::IconVariant::Rose);
    let ctx = egui::Context::default();
    app.multi_search.lead.add_direct_files(vec![gzip.clone(), zstd.clone(), unsupported, duck.clone()]);
    let (keys, _, native_aliases) = lead_sources(&app);
    let paths = vec![duck, gzip.clone(), zstd.clone()];
    assert_eq!(keys.into_keys().collect::<BTreeSet<_>>(), paths.iter().cloned().map(SourceKey::Native).collect());
    let control = Control::default();
    let search = |q| {
        let result = run_scoped(NativeInputs { paths: paths.clone(), native_aliases: native_aliases.clone() },
            q, &control, &FieldScope::default(), &mapping::Mappings::default(), None, |_| {}).unwrap();
        assert!(result.finished && result.errors.is_empty());
        result.hits
    };
    let email = search("lead@sample.invalid");
    assert_eq!(email.iter().map(|h| (h.role, &h.path)).collect::<Vec<_>>(),
        vec![(Role::Email, &gzip), (Role::Id, &zstd)]);
    let similar = search("Marhta Corp");
    assert_eq!(similar[0].role, Role::Id);
    for (path, role) in [(&gzip, Role::Company), (&zstd, Role::Person)] {
        let hit = similar.iter().find(|h| &h.path == path && h.role == role).unwrap();
        assert_eq!((hit.distance, hit.value.as_str()), (1, "Martha Corp"));
        assert_eq!(hit.table, file_label(path));
        let Some(origin::Anchor::Delimited(bookmark)) = &hit.origin else { panic!("Compressed original missing") };
        let row = bookmark.read_checked(&control, &hit.column).unwrap();
        assert_eq!(row.table.get(0, row.column).unwrap().to_string(), "Martha Corp");
        if role == Role::Company {
            assert_eq!(row.table.get(0, 3).unwrap().to_string(), "line one\r\nline two;extra");
        }
    }
    app.open_lead_batch(&ctx);
    let lead = &mut app.multi_search.lead;
    lead.batch.draft = "lead@sample.invalid\nMarhta Corp".into();
    lead.batch.mode = batch::Mode::Mixed;
    lead.start_batch_request(NativeInputs { paths: paths.clone(), native_aliases },
        vec![], FieldScope::default(), paths.into_iter().map(SourceKey::Native).collect(), &app.tabs, ctx.clone()).unwrap();
    wait_lead_for(&mut app, &ctx, Duration::from_secs(8));
    let out = app.multi_search.lead.batch.result.as_ref().unwrap();
    assert_eq!(out.summary(0).hits[0].role, Role::Email);
    assert_eq!(out.summary(1).hits[0].role, Role::Id);
    let second = out.summary(1);
    let proposal = second.suggestions.iter().find(|h| h.path == zstd && h.role == Role::Person).unwrap();
    let Some(origin::Anchor::Delimited(bookmark)) = &proposal.origin else { panic!("Compressed batch original missing") };
    assert!(bookmark.read_checked(&control, &proposal.column).is_ok());
    std::fs::rename(&zstd, root.join("replaced.zst")).unwrap();
    assert!(bookmark.read_checked(&control, &proposal.column).is_err());
    assert_eq!(std::fs::read(gzip).unwrap(), packed);
    assert!(app.tabs.iter().all(|tab| tab.table.col_count() == 0));
}

#[test]
fn corrupt_compressed_source_does_not_confirm_a_valid_prefix() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let mut plaintext = b"email,company_name\nlead@sample.invalid,Martha Corp\n".to_vec();
    for _ in 0..50_000 {
        plaintext.extend_from_slice(b"other@sample.invalid,Other\n");
    }
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(&plaintext).unwrap();
    for (name, mut compressed) in [
        ("broken.csv.gz", encoder.finish().unwrap()),
        ("broken.csv.zst", zstd::stream::encode_all(plaintext.as_slice(), 1).unwrap()),
    ] {
        let path = root.join(name);
        compressed.truncate(compressed.len() - 3);
        std::fs::write(&path, compressed).unwrap();
        // These files have a readable header and valid leading records.
        // The failure belongs to table coverage, not file detection.
        let binding = delimited::Binding::detect(&path, false, None).unwrap();
        assert_eq!(binding.headers(), ["email", "company_name"]);
        let result = run_search(vec![path.clone()], "lead@sample.invalid", &Control::default(), |_| {}).unwrap();
        assert!(result.finished && result.native_failed.contains(&(path.clone(), name.into())));
        assert!(result.decision_context.is_none());
        assert!(!result.hits.iter().any(|h| h.path == path));
    }
}

#[test]
fn unopened_delimited_sources_rank_exact_and_similar_across_tables() {
    let (dir, duck, _) = fixture();
    Connection::open(&duck).unwrap().execute_batch(
        "CREATE TABLE main.direct_fixture AS SELECT 'Marhta Corp' AS id"
    ).unwrap();
    let root = dir.path().canonicalize().unwrap();
    let csv = root.join("inbound.CSV");
    let tsv = root.join("people.tsv");
    let csv_bytes = "\u{feff}id;email;company_name;notes\r\nC01;lead@sample.invalid;Martha Corp;\"line one\r\nline two;extra\"\r\nC02;unused@sample.invalid;No match;ok\r\n";
    let tsv_bytes = "id\tfull_name\temail\nlead@sample.invalid\tMartha Corp\tother@sample.invalid\n";
    std::fs::write(&csv, csv_bytes).unwrap();
    std::fs::write(&tsv, tsv_bytes).unwrap();
    let paths = vec![duck, tsv.clone(), csv.clone()];
    let exact = run_search(
        paths.clone(),
        "lead@sample.invalid",
        &Control::default(),
        |_| {},
    )
    .unwrap();
    assert!(exact.finished && exact.errors.is_empty());
    assert_eq!(exact.hits[0].role, Role::Email);
    assert_eq!(
        (&exact.hits[0].path, exact.hits[0].table.as_str()),
        (&csv, "inbound.CSV")
    );
    assert_eq!(exact.hits[1].role, Role::Id);
    assert_eq!(
        (&exact.hits[1].path, exact.hits[1].table.as_str()),
        (&tsv, "people.tsv")
    );
    assert!(exact.hits.iter().all(|hit| hit.tab.is_none()));

    let similar = run_search(paths, "Marhta Corp", &Control::default(), |_| {}).unwrap();
    assert!(similar.finished && similar.errors.is_empty());
    assert_eq!(similar.hits[0].role, Role::Id);
    for (path, role, reason) in [
        (&csv, Role::Company, "Ähnlicher Firmenname"),
        (&tsv, Role::Person, "Ähnlicher Personenname"),
    ] {
        let hit = similar
            .hits
            .iter()
            .find(|hit| hit.path == *path && hit.role == role)
            .unwrap_or_else(|| panic!("expected {role:?} in {path:?}; got {:?}",
                similar.hits.iter().map(|hit| (&hit.path, hit.role, &hit.value)).collect::<Vec<_>>()));
        assert_eq!(hit.distance, 1);
        assert!(evidence_label(hit, true).starts_with(reason));
        #[cfg(unix)]
        {
            let Some(origin::Anchor::Delimited(bookmark)) = &hit.origin else {
                panic!("unopened CSV/TSV result has no original record");
            };
            assert!(bookmark.available(&[], hit.tab));
            let original = bookmark
                .read_checked(&Control::default(), &hit.column)
                .unwrap();
            assert_eq!(
                original.table.get(0, original.column).unwrap().to_string(),
                "Martha Corp"
            );
        }
    }
    assert_eq!(std::fs::read_to_string(&csv).unwrap(), csv_bytes);
    assert_eq!(std::fs::read_to_string(&tsv).unwrap(), tsv_bytes);
}

#[cfg(unix)]
#[test]
fn comma_person_names_keep_exact_ids_and_original_delimited_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("people.csv");
    std::fs::write(&path, concat!(
        "id,person_name,company_name\n",
        "\"Schmidt, Anna\",Anna Schmidt,\"Schmidt, Anna\"\n",
        "P2,\"Schmidt, Anna\",Anna Schmidt\n",
        "P3,\"Anna Schmidt, Jr.\",Other\n",
        "P4,\"Anna Schmidt, V\",Other\n",
        "P5,\"Anna Schmidt,\tV\",Other\n",
    )).unwrap();
    let mut app = OctaApp::new(vec![], Default::default(), dbmaster::ui::settings::IconVariant::Rose);
    app.open_lead_search(&egui::Context::default());
    app.multi_search.lead.add_direct_files(vec![path.clone()]);
    let (_, _, native_aliases) = lead_sources(&app);
    let search = |text| {
        let out = run_scoped(
            NativeInputs { paths: vec![path.clone()], native_aliases: native_aliases.clone() },
            text, &Control::default(), &FieldScope::default(),
            &mapping::Mappings::default(), None, |_| {},
        ).unwrap();
        assert!(out.finished && out.errors.is_empty());
        out.hits
    };
    let hits = search("Schmidt, Anna");
    assert_eq!((hits[0].role, hits[0].value.as_str()), (Role::Id, "Schmidt, Anna"));
    for (query, distance) in [("Anna Schmidt", 0), ("Schmidt, Anna", 0), ("Schmdt, Anna", 1)] {
        let hits = search(query);
        for original in ["Anna Schmidt", "Schmidt, Anna"] {
            let item = hits.iter().find(|h| h.role == Role::Person && h.value == original).unwrap();
            assert_eq!(item.distance, distance);
            assert_eq!((&item.path, item.column.as_str()), (&path, "person_name"));
            let Some(origin::Anchor::Delimited(bookmark)) = &item.origin else { panic!("Missing CSV record") };
            let row = bookmark.read_checked(&Control::default(), &item.column).unwrap();
            assert_eq!(row.table.get(0, row.column).unwrap().to_string(), original);
        }
    }
    let commaless = search("Anna Schmidt");
    assert!(!commaless.iter().any(|h| h.role == Role::Company && h.value == "Schmidt, Anna" && h.distance == 0));
    for (query, original) in [("Jr Anna Schmidt", "Anna Schmidt, Jr."), ("V Anna Schmidt", "Anna Schmidt, V"), ("V Anna Schmidt", "Anna Schmidt,\tV")] {
        assert!(!search(query).iter().any(|h| h.role == Role::Person && h.value == original && h.distance == 0));
    }
}

#[cfg(unix)]
#[test]
fn public_lead_demo_finds_exact_and_typo_matches_with_original_csv_records() {
    const CONTACTS: &[u8] = include_bytes!("../../../samples/features/lead-demo-kontakte.csv");
    const IMPORT: &[u8] = include_bytes!("../../../samples/features/lead-demo-import.csv");
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let contacts = root.join("lead-demo-kontakte.csv");
    let import = root.join("lead-demo-import.csv");
    std::fs::write(&contacts, CONTACTS).unwrap();
    std::fs::write(&import, IMPORT).unwrap();

    let mut app = OctaApp::new(vec![], Default::default(), dbmaster::ui::settings::IconVariant::Rose);
    app.open_lead_search(&egui::Context::default());
    app.multi_search.lead.add_direct_files(vec![contacts.clone(), import.clone()]);
    let (sources, _, native_aliases) = lead_sources(&app);
    let paths = vec![contacts.clone(), import.clone()];
    assert_eq!(
        sources.into_keys().collect::<BTreeSet<_>>(),
        paths.iter().cloned().map(SourceKey::Native).collect()
    );
    let input = NativeInputs { paths, native_aliases };
    let search = |text| {
        let snapshot = run_scoped(
            input.clone(), text, &Control::default(), &FieldScope::default(),
            &mapping::Mappings::default(), None, |_| {},
        ).unwrap();
        assert!(snapshot.finished && snapshot.errors.is_empty());
        assert!(snapshot.loaded.is_empty());
        assert!(snapshot.hits.windows(2).all(|pair| pair[0].rank_band() <= pair[1].rank_band()));
        snapshot
    };
    let reopen = |hit: &Hit, id: &str, value: &str| {
        assert!(hit.tab.is_none());
        let Some(origin::Anchor::Delimited(bookmark)) = &hit.origin else {
            panic!("published demo result must retain its original CSV record");
        };
        let row = bookmark.read_checked(&Control::default(), &hit.column).unwrap();
        assert_eq!(row.table.get(0, 0).unwrap().to_string(), id);
        assert_eq!(row.table.get(0, row.column).unwrap().to_string(), value);
    };
    let email = search("kontakt@example.invalid");
    assert_eq!(email.hits.len(), 2);
    for (path, id) in [(&contacts, "DM-0107"), (&import, "DM-0205")] {
        let hit = email.hits.iter().find(|hit| &hit.path == path).expect("one exact hit per demo file");
        assert_eq!(hit.table, file_label(path));
        assert_eq!((hit.role, hit.distance, hit.column.as_str()), (Role::Email, 0, "email"));
        assert!(evidence_label(hit, true).starts_with("Exakte E-Mail"));
        reopen(hit, id, "kontakt@example.invalid");
    }
    let id = search("DM-0107");
    let hit = id.hits.first().expect("published demo ID");
    assert_eq!((hit.role, hit.distance, &hit.path), (Role::Id, 0, &contacts));
    assert!(evidence_label(hit, true).starts_with("Exakte ID"));
    reopen(hit, "DM-0107", "DM-0107");

    let firm = search("Musterfrima Nord");
    let hit = firm.hits.first().expect("published demo company typo");
    assert_eq!((hit.role, hit.distance, &hit.path), (Role::Company, 1, &contacts));
    assert_eq!(hit.column, "company_name");
    assert!(evidence_label(hit, true).starts_with("Ähnlicher Firmenname"));
    reopen(hit, "DM-0107", "Musterfirma Nord");

    let person = search("Alex Beispile");
    for (path, id) in [(&contacts, "DM-0107"), (&import, "DM-0205")] {
        let hit = person.hits.iter().find(|hit| &hit.path == path && hit.role == Role::Person)
            .expect("one person typo witness per demo file");
        assert_eq!((hit.distance, hit.column.as_str()), (1, "person_name"));
        assert!(evidence_label(hit, true).starts_with("Ähnlicher Personenname"));
        reopen(hit, id, "Alex Beispiel");
    }
    assert!(search("nicht-vorhanden@example.invalid").hits.is_empty());
    assert!(app.tabs.iter().all(|tab| tab.table.col_count() == 0));
    assert_eq!(std::fs::read(&contacts).unwrap(), CONTACTS);
    assert_eq!(std::fs::read(&import).unwrap(), IMPORT);

    let Some(origin::Anchor::Delimited(kept)) = &firm.hits[0].origin else { unreachable!() };
    std::fs::rename(&contacts, root.join("verschoben.csv")).unwrap();
    assert!(kept.read_checked(&Control::default(), "company_name").is_err());
    let other = email.hits.iter().find(|hit| hit.path == import).unwrap();
    reopen(other, "DM-0205", "kontakt@example.invalid");
}

#[cfg(unix)]
#[test]
fn unopened_delimited_picker_is_available_without_tabs_and_rejects_retargeted_alias() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let selected = root.join("selected.tsv");
    let physical = root.join("original.bin");
    let replacement = root.join("replacement.bin");
    std::fs::write(&physical, "id\temail\n0007\tlead@sample.invalid\n").unwrap();
    std::fs::write(&replacement, "id\temail\n9999\twrong@sample.invalid\n").unwrap();
    symlink(&physical, &selected).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.open_lead_batch(&ctx);
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| app.render_lead_lookup(ui));
    out.textures_delta.clear();
    let add = dbmaster::i18n::t("lead_delimited.add_sources");
    assert!(
        out.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.role() == egui::accesskit::Role::Button
                && node.label() == Some(add.as_str()))
    );

    app.multi_search
        .lead
        .add_direct_files(vec![selected.clone(), selected.clone()]);
    assert!(app.tabs.iter().all(|tab| tab.table.col_count() == 0));
    let (sources, _, native_aliases) = lead_sources(&app);
    let key = SourceKey::Native(physical.clone());
    assert_eq!(sources.keys().collect::<Vec<_>>(), vec![&key]);
    let input = NativeInputs {
        paths: vec![physical.clone()],
        native_aliases,
    };
    let mut native = input.clone().split().projected;
    let original = native.remove(&physical).unwrap().unwrap();
    assert!(original.unchanged());
    let result = run_scoped(
        input.clone(),
        "0007",
        &Control::default(),
        &FieldScope::default(),
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    let hit = result
        .hits
        .into_iter()
        .find(|hit| hit.role == Role::Id)
        .unwrap();
    app.begin_lead_origin(hit.clone());
    assert!(app.multi_search.lead.delimited_origin.is_some());
    std::fs::remove_file(&selected).unwrap();
    symlink(&replacement, &selected).unwrap();
    assert!(!original.unchanged());
    let mut native = input.split().projected;
    assert!(native.remove(&physical).unwrap().is_err());
    app.begin_lead_origin(hit.clone());
    assert!(app.multi_search.lead.delimited_origin.is_none());
    assert!(app.multi_search.lead.origin_error.is_some());
    std::fs::remove_file(&selected).unwrap();
    symlink(&physical, &selected).unwrap();

    // Original matches are fenced by the physical record/version; neither
    // substituting the selected link nor replacing that file is a new proof.
    std::fs::write(&physical, "id\temail\n0007\tchanged@sample.invalid\n").unwrap();
    app.begin_lead_origin(hit);
    assert!(app.multi_search.lead.delimited_origin.is_none());
    assert!(app.multi_search.lead.origin_error.is_some());

    let conflicting_alias = root.join("same.csv");
    symlink(&physical, &conflicting_alias).unwrap();
    app.multi_search
        .lead
        .add_direct_files(vec![conflicting_alias]);
    let (_, _, native_aliases) = lead_sources(&app);
    let input = NativeInputs {
        paths: vec![physical.clone()],
        native_aliases,
    };
    let mut native = input.clone().split().projected;
    let error = native.remove(&physical).unwrap().unwrap_err();
    assert!(error.downcast_ref::<ExplicitFormatConflict>().is_some());
    let conflict = projected_failure_notice(&Err(error));
    let out = run_scoped(
        input.clone(),
        "0007",
        &Control::default(),
        &FieldScope::default(),
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert!(out.hits.is_empty());
    assert!(
        out.errors
            .iter()
            .any(|message| message.ends_with(&conflict))
    );

    app.multi_search.lead.batch.draft = "0007".into();
    app.multi_search.lead.batch.mode = batch::Mode::Exact;
    app.multi_search
        .lead
        .start_batch_request(
            input,
            vec![],
            FieldScope::default(),
            BTreeSet::from([key]),
            &app.tabs,
            ctx.clone(),
        )
        .unwrap();
    wait_lead(&mut app, &ctx);
    let out = app.multi_search.lead.batch.result.as_ref().unwrap();
    assert!(out.summary(0).hits.is_empty());
    assert!(out.lanes[0].issues.contains(&conflict));
}

#[cfg(unix)] // Full-file CSV/TSV and XLSX provenance have Unix readers.
#[test]
fn mixed_format_lead_search_ranks_exact_first_and_keeps_each_source() {
    assert_mixed_format_lead_search(false);
}

#[cfg(unix)]
#[test]
fn direct_mixed_format_lead_search_keeps_order_and_revocable_originals_without_tabs() {
    assert_mixed_format_lead_search(true);
}

#[cfg(unix)]
fn assert_mixed_format_lead_search(direct: bool) {
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let duck = root.join("crm.duckdb");
    let sqlite = root.join("archive.sqlite");
    let xlsx = root.join("workbook.xlsx");
    let parquet = root.join("warehouse.parquet");
    let csv = root.join("sales.csv");
    let tsv = root.join("outreach.tsv");

    for (path, sep, id) in [(&csv, ',', "csv-id"), (&tsv, '\t', "tsv-id")] {
        fs::write(
            path,
            format!(
                "id{sep}email{sep}company_name\ndecoy{sep}elsewhere@sample.invalid{sep}Other\n{id}{sep}exact@sample.invalid{sep}Martha Corp\n"
            ),
        )
        .unwrap();
    }
    let mut workbook = rust_xlsxwriter::Workbook::new();
    let sheet = workbook.add_worksheet();
    sheet.set_name("Pipeline").unwrap();
    for (row, fields) in [
        ["id", "email", "company_name"],
        ["decoy", "elsewhere@sample.invalid", "Other"],
        ["xlsx-id", "exact@sample.invalid", "Martha Corp"],
    ]
    .into_iter()
    .enumerate()
    {
        for (column, field) in fields.into_iter().enumerate() {
            sheet
                .write_string(row as u32, column as u16, field)
                .unwrap();
        }
    }
    workbook.save(&xlsx).unwrap();
    let sqlite_writer = rusqlite::Connection::open(&sqlite).unwrap();
    sqlite_writer
        .execute_batch(
            "CREATE TABLE archive(id TEXT PRIMARY KEY, email TEXT, company_name TEXT) WITHOUT ROWID;
             INSERT INTO archive VALUES ('sqlite-id', 'exact@sample.invalid', 'Martha Corp');",
        )
        .unwrap();
    drop(sqlite_writer);
    let conn = Connection::open(&duck).unwrap();
    conn.execute_batch(
        "CREATE TABLE contacts(id VARCHAR, email VARCHAR, full_name VARCHAR);
         INSERT INTO contacts VALUES ('Marhta Corp', 'exact@sample.invalid', 'Martha Corp');",
    )
    .unwrap();
    let path_sql = parquet.to_str().unwrap().replace('\'', "''");
    conn.execute_batch(&format!(
        "COPY (SELECT 'parquet-id' AS id, 'exact@sample.invalid' AS email,
                      'Martha Corp' AS company_name)
         TO '{path_sql}' (FORMAT parquet);"
    ))
    .unwrap();
    drop(conn);

    let native = vec![duck.clone(), sqlite.clone(), parquet.clone(), xlsx.clone()];
    let files = [&duck, &sqlite, &parquet, &xlsx, &csv, &tsv];
    let originals: Vec<_> = files.iter().map(|path| fs::read(path).unwrap()).collect();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let alias = root.join("selected.sqlite3");
    let (native, tab_ids) = if direct {
        std::os::unix::fs::symlink(&sqlite, &alias).unwrap();
        app.multi_search.lead.add_direct_files(vec![
            alias.clone(),
            parquet.clone(),
            xlsx.clone(),
            csv.clone(),
            tsv.clone(),
        ]);
        let (sources, _, native_aliases) = lead_sources(&app);
        assert!(app.tabs.iter().all(|tab| tab.table.col_count() == 0));
        assert_eq!(sources.len(), 5);
        assert!(
            files[1..]
                .iter()
                .all(|p| sources.contains_key(&SourceKey::Native((*p).clone())))
        );
        (
            NativeInputs {
                paths: files.iter().map(|p| (*p).clone()).collect(),
                native_aliases,
            },
            vec![],
        )
    } else {
        let csv_id = park_delimited_fixture(&mut app, &csv, 2);
        let tsv_id = park_delimited_fixture(&mut app, &tsv, 2);
        (native.into(), vec![csv_id, tsv_id])
    };
    let mut originals_to_open = Vec::new();
    let ctx = egui::Context::default();
    let native_row = |hit: &Hit| {
        let Some(origin::Anchor::Native {
            rowid: 0,
            digest,
            version,
        }) = &hit.origin
        else {
            panic!("missing DuckDB witness for {}", hit.column);
        };
        let (_, page, row, column) = origin::open_native(
            hit.path.clone(),
            hit.table.clone(),
            hit.column.clone(),
            0,
            digest.clone(),
            version.clone(),
        )
        .unwrap();
        (page, row, column)
    };
    for (query, exact_email) in [("Marhta Corp", false), (" EXACT@SAMPLE.INVALID ", true)] {
        let targets = app
            .tabs
            .iter()
            .filter(|tab| tab_ids.contains(&tab.id.0))
            .map(|tab| loaded::Target::from_tab(tab, &mapping::Mappings::default()))
            .collect();
        app.multi_search
            .lead
            .start_request(
                native.clone(),
                targets,
                FieldScope::default(),
                query.into(),
                ctx.clone(),
            )
            .unwrap();
        wait_lead(&mut app, &ctx);
        let result = &app.multi_search.lead.snapshot;
        assert!(
            result.finished && result.errors.is_empty(),
            "{:?}",
            result.errors
        );
        let (first, names_or_emails) = result.hits.split_at(usize::from(!exact_email));
        if let [id] = first {
            assert_eq!(
                (id.role, id.path.as_path(), id.column.as_str()),
                (Role::Id, duck.as_path(), "id")
            );
            let (page, row, column) = native_row(id);
            assert_eq!(page.get(row, column).unwrap().to_string(), "Marhta Corp");
            assert!(evidence_label(id, true).starts_with("Exakte ID"));
        }
        assert_eq!(
            names_or_emails.len(),
            files.len(),
            "one hit per source: {query}"
        );
        for path in files {
            let hit = names_or_emails
                .iter()
                .find(|hit| hit.path == *path)
                .unwrap_or_else(|| panic!("missing evidence for {path:?}: {query}"));
            let expected = if exact_email {
                (Role::Email, "email", 0, "Exakte E-Mail")
            } else if path == &duck {
                (Role::Person, "full_name", 1, "Ähnlicher Personenname")
            } else {
                (Role::Company, "company_name", 1, "Ähnlicher Firmenname")
            };
            assert_eq!(
                (hit.role, hit.column.as_str(), hit.distance),
                (expected.0, expected.1, expected.2)
            );
            assert!(evidence_label(hit, true).starts_with(expected.3));
            assert!(!hit.table.trim().is_empty());
            let control = Control::default();
            let (page, row, column, expected_id) =
                match (path.extension().unwrap().to_str().unwrap(), &hit.origin) {
                    ("duckdb", _) => {
                        let (page, row, column) = native_row(hit);
                        (page, row, column, "Marhta Corp")
                    }
                    ("sqlite", Some(origin::Anchor::Sqlite(bookmark))) => {
                        if direct {
                            assert!(!bookmark.available(&app.tabs), "no contact readiness");
                            if exact_email {
                                originals_to_open.push(hit.clone());
                            }
                        }
                        let r = bookmark.read_checked(&control, &hit.column).unwrap();
                        (r.table, 0, r.column, "sqlite-id")
                    }
                    ("xlsx", Some(origin::Anchor::Xlsx(bookmark))) => {
                        if direct {
                            assert!(
                                !bookmark.contact_available(&app.tabs),
                                "no contact readiness"
                            );
                            if exact_email {
                                originals_to_open.push(hit.clone());
                            }
                        }
                        assert_eq!(hit.table, "Pipeline");
                        let r = bookmark
                            .read_checked(&control, "Pipeline", &hit.column)
                            .unwrap();
                        (r.table, 0, r.column, "xlsx-id")
                    }
                    ("parquet", Some(origin::Anchor::Parquet(bookmark))) => {
                        if direct {
                            assert!(!bookmark.available(&app.tabs), "no contact readiness");
                            if exact_email {
                                originals_to_open.push(hit.clone());
                            }
                        }
                        let r = bookmark.read_checked(&control, &hit.column).unwrap();
                        (r.table, 0, r.column, "parquet-id")
                    }
                    (ext @ ("csv" | "tsv"), Some(origin::Anchor::Delimited(bookmark))) => {
                        if direct && exact_email {
                            originals_to_open.push(hit.clone());
                        }
                        assert_eq!(
                            hit.scan_row,
                            Some(1),
                            "result must be beyond the loaded page"
                        );
                        let r = bookmark.read_checked(&control, &hit.column).unwrap();
                        (
                            r.table,
                            0,
                            r.column,
                            if ext == "csv" { "csv-id" } else { "tsv-id" },
                        )
                    }
                    (ext, anchor) => panic!("missing provenance for {ext}: {anchor:?}"),
                };
            assert_eq!(
                page.get(row, column).unwrap().to_string(),
                if exact_email {
                    "exact@sample.invalid"
                } else {
                    "Martha Corp"
                }
            );
            assert_eq!(page.get(row, 0).unwrap().to_string(), expected_id);
        }
    }
    if direct {
        let selected = files
            .iter()
            .map(|p| SourceKey::Native((*p).clone()))
            .collect();
        app.open_lead_batch(&ctx);
        let lead = &mut app.multi_search.lead;
        lead.batch.draft = "exact@sample.invalid\nMarhta Corp".into();
        lead.batch.mode = batch::Mode::Mixed;
        lead.start_batch_request(
            native,
            vec![],
            FieldScope::default(),
            selected,
            &app.tabs,
            ctx.clone(),
        )
        .unwrap();
        wait_lead(&mut app, &ctx);
        let batch = app.multi_search.lead.batch.result.as_ref().unwrap();
        assert_eq!(batch.lanes.len(), 6);
        assert!(
            batch
                .lanes
                .iter()
                .all(|lane| !lane.partial && lane.tables > 0)
        );
        assert_eq!(batch.summary(0).hits[0].role, Role::Email);
        let blended = batch.summary(1);
        assert_eq!(blended.hits[0].role, Role::Id);
        assert!(blended.suggestions.iter().any(|hit| hit.distance == 1));

        assert_eq!(originals_to_open.len(), 5);
        for hit in originals_to_open {
            let path = hit.path.clone();
            app.begin_lead_origin(hit.clone());
            assert!(app.multi_search.lead.origin_error.is_none());
            assert!(app.multi_search.lead.direct_preview.is_some());
            if path == sqlite {
                assert!(app.multi_search.lead.sqlite_origin.is_some());
                fs::remove_file(&alias).unwrap();
                std::os::unix::fs::symlink(&csv, &alias).unwrap();
            } else {
                assert!(
                    app.multi_search.lead.xlsx_origin.is_some()
                        || app.multi_search.lead.parquet_origin.is_some()
                        || app.multi_search.lead.delimited_origin.is_some()
                );
                app.multi_search.lead.direct_files.remove(&path);
            }
            app.poll_lead_origin(&ctx);
            assert!(app.multi_search.lead.direct_preview.is_none());
            assert!(app.multi_search.lead.origin_error.is_some());
            app.begin_lead_origin(hit);
            assert!(app.multi_search.lead.origin_error.is_some());
        }
        assert!(app.tabs.iter().all(|tab| tab.table.col_count() == 0));
    }
    for (path, original) in files.into_iter().zip(originals) {
        assert_eq!(fs::read(path).unwrap(), original);
    }
}

#[test]
fn lead_exact_normalization_keeps_records_distinct() {
    let (_dir, one, _) = fixture();
    let q = |needle| run_search(vec![one.clone()], needle, &Control::default(), |_| {}).unwrap();
    assert_eq!(q("  a@example.org ").hits.len(), 1);
    assert_eq!(q("a@example.org").hits[0].role, Role::Email);
    assert!(q("a@exampel.org").hits.is_empty());
    assert_eq!(q("00077").hits[0].value, "00077");
    assert_eq!(q("77").hits.len(), 2);
    assert!(q("000078").hits.is_empty());
    assert_eq!(q("Muller").hits[0].distance, 0);
    assert_eq!(q("Muller").hits[0].value, "Müller");
    assert!(q("a' OR 1=1 --").hits.is_empty());
    assert!(q("marhta").hits.iter().all(|h| h.role != Role::Id));
    assert_eq!(q("599").hits[0].table, r#""main"."deep""#);
    assert!(
        open(&one)
            .unwrap()
            .execute("CREATE TABLE forbidden (x int)", [])
            .is_err()
    );
}

#[test]
fn same_name_digit_prefilter_matches_slow_sql_and_preserves_cross_table_origins() {
    let dir = tempfile::tempdir().unwrap();
    let ids = dir.path().join("ids.duckdb");
    let names = dir.path().join("names.duckdb");
    let needle = "lead_001234_89ab88def";
    let conn = Connection::open(&ids).unwrap();
    conn.execute("CREATE TABLE records(id VARCHAR)", [])
        .unwrap();
    conn.execute("INSERT INTO records VALUES (?)", [needle])
        .unwrap();
    drop(conn);
    let conn = Connection::open(&names).unwrap();
    conn.execute(
        "CREATE TABLE names(company_name VARCHAR, digit VARCHAR, token VARCHAR, needle VARCHAR)",
        [],
    )
    .unwrap();
    let cases = [
        Some("LEAD—001234 .. 89AB88DEF "),
        Some("Léåd\u{00a0}001234 8\u{301}9ab88def"),
        Some("lead 0\u{301}01234 8\u{20e3}9AB88DEF"),
        Some("lead 001234 ８9ab88def"),
        Some("lead 001234 89ab88de"),
        Some("lead 001234 99ab99def"),
        Some("lead 001234 89ab88def extra"),
        Some("lead 001234—with.extremely.long.token"),
        Some("longestalphabetictoken 12"),
        Some("  longestalphabetictoken---12  "),
        Some("longestalphabetictoken ١٢"),
        Some("東京 ٠١٢"),
        Some("東京・・٠١٢"),
        Some("Øresund"),
        Some(""),
        None,
    ];
    for case in cases {
        conn.execute(
            "INSERT INTO names VALUES (?, '9', 'not the token', 'not the needle')",
            [case],
        )
        .unwrap();
    }
    let raw = normalized("company_name");
    let q = normalized("$1");
    let slow = format!(
        "SELECT company_name, 0, 10000, rowid, sha256(company_name) FROM names
         WHERE {raw} = {q} AND length({q}) > 0 ORDER BY company_name LIMIT {MAX_HITS}"
    );
    let fast = column_sql_with_origin(
        "names",
        "company_name",
        Role::Company,
        Phase::SameName,
        Some("rowid"),
        true,
        Scan::Lookup,
    );
    let run = |sql: &str, query: &str| {
        let mut stmt = conn.prepare(sql).unwrap();
        stmt.query_map([query], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, u32>(1)?,
                r.get::<_, u32>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
            ))
        })
        .unwrap()
        .collect::<duckdb::Result<Vec<_>>>()
        .unwrap()
    };
    for query in [
        needle,
        "longestalphabetictoken 12",
        "東京 ٠١٢",
        "Oresund",
        "",
        "-",
    ] {
        assert_eq!(run(&fast, query), run(&slow, query), "{query}");
    }
    // Also map a column whose own name collides with the CTE's digit.
    conn.execute("UPDATE names SET digit = company_name WHERE rowid = 0", [])
        .unwrap();
    let remapped = column_sql_with_origin(
        "names",
        "digit",
        Role::Company,
        Phase::SameName,
        Some("rowid"),
        true,
        Scan::Lookup,
    );
    let remapped = run(&remapped, needle);
    assert_eq!(remapped.len(), 1);
    assert_eq!(
        (remapped[0].0.as_str(), remapped[0].3),
        (cases[0].unwrap(), 0)
    );

    let expected = run(&slow, needle);
    assert_eq!(expected.len(), 3);
    drop(conn);
    let out = run_search(
        vec![names.clone(), ids.clone()],
        needle,
        &Control::default(),
        |_| {},
    )
    .unwrap();
    assert!(out.finished && out.errors.is_empty());
    assert_eq!(out.hits.len(), 4);
    assert_eq!(out.hits[0].role, Role::Id);
    assert_eq!(out.hits[0].path, ids.canonicalize().unwrap());
    for (hit, (text, distance, quality, rowid, digest)) in out.hits[1..].iter().zip(expected) {
        assert_eq!(hit.role, Role::Company);
        assert_eq!(hit.table, r#""main"."names""#);
        assert_eq!(hit.path, names.canonicalize().unwrap());
        assert_eq!(
            (&hit.value, hit.distance, hit.quality),
            (&text, distance, quality)
        );
        assert!(
            matches!(&hit.origin, Some(origin::Anchor::Native { rowid: r, digest: d, .. }) if *r == rowid && *d == digest)
        );
    }
}

#[test]
fn same_name_digit_prefilter_duckdb_canonical_fold_cannot_introduce_ascii_digits() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch("SET threads=2; SET enable_external_access=false")
        .unwrap();
    let count: u64 = conn
        .query_row(
            "SELECT count(*) FROM range(128, 1114112) r(i)
         WHERE CASE WHEN i BETWEEN 55296 AND 57343 THEN FALSE
              ELSE regexp_matches(lower(strip_accents(chr(i::INTEGER))), '[0-9]') END",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        count, 0,
        "review the raw digit prefilter on a Unicode engine change"
    );
}

#[test]
fn company_dictionary_matches_streaming_hits_aliases_and_raw_witnesses() {
    let conn = Connection::open_in_memory().unwrap();
    // The 60-row edge and duplicated names must not change the
    // selected raw spellings or physical locators within either band.
    conn.execute("CREATE TABLE names(company VARCHAR, label INTEGER)", [])
        .unwrap();
    for (count, value) in [
        (61, "Martha"),
        (7, "MARTHA"),
        (4, "Mártha"),
        (3, "mar-tha"),
        (67, "Marhta"),
        (4, "Marta"),
        (2, "Old House"),
        (6, "OLD HOUSE"),
        (3, "old-house"),
        (1, "other"),
    ] {
        for rank in 0..count {
            conn.execute(
                "INSERT INTO names VALUES (?, ?)",
                duckdb::params![value, rank],
            )
            .unwrap();
        }
    }
    conn.execute(
        "INSERT INTO names VALUES (NULL, 0), (repeat('x', 513), 0)",
        [],
    )
    .unwrap();
    for keys in [
        fuzzy_batch::DictionaryKeys::Bytes,
        fuzzy_batch::DictionaryKeys::VerifiedBinaryText,
    ] {
        assert!(
            fuzzy_batch::prefers_dictionary_for_column(
                &conn,
                "names",
                "company",
                1_000_000.0,
                4,
                keys
            )
            .unwrap()
        );
    }
    let run = |needle: &str, with_aliases: bool, scan: Scan| {
        let aliases = with_aliases.then_some(AliasParam { slot: 2, count: 2 });
        let mut params = vec![Value::Text(needle.into())];
        if with_aliases {
            params.push(Value::List(vec![
                Value::Text("old house".into()),
                Value::Text("martha".into()),
            ]));
        }
        let sql = column_sql_with_company_aliases(
            "names",
            "company",
            Role::Company,
            Phase::Similar,
            Some("rowid"),
            true,
            scan,
            aliases,
        );
        let mut stmt = conn.prepare(&sql).unwrap();
        stmt.query_map(params_from_iter(params.iter()), |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, u32>(1)?,
                r.get::<_, u32>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                with_aliases && r.get::<_, bool>(5)?,
            ))
        })
        .unwrap()
        .collect::<duckdb::Result<Vec<_>>>()
        .unwrap()
    };
    for needle in [
        "Martha",
        "Marhta",
        "Marta",
        "Old House",
        "completely unrelated",
    ] {
        for with_aliases in [false, true] {
            assert_eq!(
                run(needle, with_aliases, Scan::LookupDictionary),
                run(needle, with_aliases, Scan::Lookup),
                "needle {needle}, aliases {with_aliases}",
            );
        }
    }
    let full = run("Martha", true, Scan::LookupDictionary);
    assert_eq!(full.iter().filter(|row| row.1 == 0).count(), MAX_HITS);
    assert_eq!(full.iter().filter(|row| row.1 > 0).count(), MAX_HITS);
    assert!(
        full.iter().any(|row| row.5),
        "aliased witnesses must survive"
    );
    assert_eq!(
        full.iter().map(|row| row.3).collect::<BTreeSet<_>>().len(),
        full.len()
    );
}

#[test]
fn binary_company_dictionary_keeps_raw_variants_and_reopens_only_eligible_rows() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute("CREATE TABLE names(company VARCHAR)", [])
        .unwrap();
    let raw = [
        "Mártha",
        "Ma\u{301}rtha",
        "Mártha ",
        "MÁRTHA",
        "Martha",
        "Mártha",
    ];
    for name in raw {
        conn.execute("INSERT INTO names VALUES (?)", [name])
            .unwrap();
    }
    conn.execute(
        "INSERT INTO names VALUES (NULL), ('Mártha' || repeat(' ', 512))",
        [],
    )
    .unwrap();
    let db: String = conn
        .query_row("SELECT current_database()", [], |r| r.get(0))
        .unwrap();
    assert!(dictionary_has_binary_order(&conn, &db, "main", "names"));
    let query = |scan| {
        let sql = column_sql_with_origin(
            "names",
            "company",
            Role::Company,
            Phase::Similar,
            Some("rowid"),
            true,
            scan,
        );
        let mut stmt = conn.prepare(&sql).unwrap();
        stmt.query_map(["Martha"], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
            ))
        })
        .unwrap()
        .collect::<duckdb::Result<Vec<_>>>()
        .unwrap()
    };
    let stream = query(Scan::Lookup);
    let optimized = query(Scan::LookupDictionary);
    assert_eq!(stream, optimized);
    assert_eq!(optimized.len(), raw.len());
    for (spelling, locator, digest) in optimized {
        assert_eq!(spelling, raw[usize::try_from(locator).unwrap()]);
        let expected: String = conn
            .query_row(
                "SELECT sha256(company) FROM names WHERE rowid=?",
                [locator],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(digest, expected);
    }
}

#[test]
fn company_dictionary_declines_table_or_session_collations() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE ordinary(company VARCHAR);
         CREATE TABLE local_order(company VARCHAR COLLATE NOCASE);",
    )
    .unwrap();
    let db: String = conn
        .query_row("SELECT current_database()", [], |r| r.get(0))
        .unwrap();
    assert!(dictionary_has_binary_order(&conn, &db, "main", "ordinary"));
    assert!(!dictionary_has_binary_order(
        &conn,
        &db,
        "main",
        "local_order"
    ));
    assert!(!dictionary_has_binary_order(
        &conn,
        &db,
        "main",
        "no such table"
    ));
    conn.execute_batch("SET default_collation = 'NOCASE'")
        .unwrap();
    assert!(!dictionary_has_binary_order(&conn, &db, "main", "ordinary"));
}

#[test]
fn short_adjacent_swaps_keep_exact_ids_and_reject_other_edits() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().canonicalize().unwrap().join("short.duckdb");
    Connection::open(&db).unwrap().execute_batch("
        CREATE TABLE leads(id VARCHAR, company_name VARCHAR);
        INSERT INTO leads VALUES ('Ska','Ksa'), ('ID77','Sak'), ('ID77','Sky'),
            ('negative','Sk'), ('negative2','Skax'), ('negative3','Kas'),
            ('literal','C3M'), ('mixed','CM3');
        CREATE TABLE people(person_name VARCHAR);
        INSERT INTO people VALUES ('Säk'), ('Sky');").unwrap();
    let search = |q, fields: &FieldScope| {
        let out = run_scoped(vec![db.clone()], q, &Control::default(), fields,
            &mapping::Mappings::default(), None, |_| {}).unwrap();
        assert!(out.finished && out.errors.is_empty());
        out.hits
    };
    let hits = search("Ska", &FieldScope::default());
    assert_eq!((hits[0].role, hits[0].distance, hits[0].value.as_str()), (Role::Id, 0, "Ska"));
    assert_eq!(hits[1..].iter().map(|h| (h.role, h.distance, h.value.as_str())).collect::<BTreeSet<_>>(),
        BTreeSet::from([(Role::Company, 1, "Ksa"), (Role::Company, 1, "Sak"), (Role::Person, 1, "Säk")]));
    for item in &hits[1..] {
        let Some(origin::Anchor::Native { rowid, digest, version }) = item.origin.clone()
            else { panic!("Missing original short-name witness") };
        let (_, page, row, col) = origin::open_native(db.clone(), item.table.clone(), item.column.clone(),
            rowid, digest, version).unwrap();
        assert_eq!(page.get(row, col).unwrap().to_string(), item.value);
    }
    let literal = search("C3M", &FieldScope::default());
    assert_eq!(literal.len(), 1);
    assert_eq!((literal[0].value.as_str(), literal[0].distance), ("C3M", 0));
    let detail = search("ID77", &FieldScope {
        criteria: details::Criteria { company: "Ska".into(), ..Default::default() },
        ..FieldScope::default()
    });
    let [hit] = detail.as_slice() else { panic!("Only one ID row matches the company filter") };
    assert_eq!((hit.role, hit.context.company.as_ref().map(|(_, v)| v.as_str())), (Role::Id, Some("Sak")));
}

#[test]
#[ignore = "requires DBMASTER_BENCH_DUCKDB"]
fn benchmark_real_short_company_swap() {
    let path = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap()).canonicalize().unwrap();
    let conn = open(&path).unwrap();
    let needle: String = conn.query_row(
        "WITH samples AS (SELECT lower(strip_accents(trim(company_name))) AS k
            FROM main.leads WHERE rowid BETWEEN 0 AND 65535)
         SELECT concat(substr(k,2,1), left(k,1), right(k,1)) FROM samples
         WHERE regexp_full_match(k, '[a-z]{3}') AND left(k,1) <> substr(k,2,1)
         ORDER BY sha256(k), encode(k) LIMIT 1",
        [], |r| r.get(0)).expect("find a real three-letter company name");
    drop(conn);
    let now = Instant::now();
    let result = run_scoped(vec![path.clone()], &needle, &Control::default(), &FieldScope {
        schema: "main".into(), table: "leads".into(), column: "company_name".into(),
        target: Some(details::Facet::Company), ..Default::default()
    }, &mapping::Mappings::default(), None, |_| {}).unwrap();
    let ms = now.elapsed().as_millis();
    assert!(result.finished && result.errors.is_empty());
    let conn = open(&path).unwrap();
    let mut verified = 0;
    for hit in result.hits.iter().filter(|h| h.distance == 1) {
        let Some(origin::Anchor::Native { rowid, digest, version }) = hit.origin.clone()
            else { panic!("Expected a verified source row for the company abbreviation") };
        let valid: bool = conn.query_row(
            r"WITH q AS (SELECT ?::VARCHAR AS needle),
             candidate AS (SELECT trim(regexp_replace(lower(strip_accents(company_name)),
                '[^\p{L}\p{N}]+', ' ', 'g')) AS norm FROM main.leads WHERE rowid=?)
             SELECT regexp_full_match(norm, '[a-z]{3}')
                AND list_sort(string_split(norm, '')) = list_sort(string_split(needle, ''))
                AND damerau_levenshtein(norm, needle) = 1 FROM candidate, q",
            duckdb::params![needle, rowid], |r| r.get(0)).unwrap();
        assert!(valid, "returned source row fails the independent short-name oracle");
        let (_, page, row, col) = origin::open_native(path.clone(), hit.table.clone(),
            hit.column.clone(), rowid, digest, version).unwrap();
        assert!(page.get(row, col).is_some_and(|v| v.to_string().chars().take(256).eq(hit.value.chars())));
        verified += 1;
    }
    assert!(verified > 0, "no typo result on the real source");
    println!("real_short_company_swap elapsed_ms={ms} originals_reread={verified} exact_swap_oracle=true");
}

#[test]
fn short_name_and_email_like_id_are_still_found() {
    let (_dir, _, source) = fixture();
    let q = |needle| run_search(vec![source.clone()], needle, &Control::default(), |_| {}).unwrap();
    let id = q("sales@eu");
    assert_eq!(id.hits.len(), 1);
    assert_eq!(id.hits[0].role, Role::Id);
    let name = q("Li");
    assert_eq!(name.hits.len(), 1);
    assert_eq!(name.hits[0].distance, 0);
    assert_eq!(name.hits[0].role, Role::Person);
    assert!(q("Lu").hits.is_empty());
    let technical = q("lead_001234_89ab88def");
    assert_eq!(technical.hits.len(), 2);
    assert_eq!(technical.hits[0].role, Role::Id);
    assert_eq!(technical.hits[1].role, Role::Person);
    assert_eq!(technical.hits[1].distance, 0);
    assert_eq!(q("C3M").hits[0].role, Role::Person);
    let swaps = q("abcdefgh");
    assert_eq!(swaps.hits[0].value, "acbdfegh");
    assert_eq!(swaps.hits[0].distance, 2);
    let punctuated = q("Jo Hn");
    assert_eq!(punctuated.hits[0].value, "Jo—Hn");
    assert_eq!(punctuated.hits[0].distance, 0);
}

#[test]
fn lead_worker_cancels_and_does_not_reuse_prior_state() {
    let (_dir, one, _) = fixture();
    let ctx = egui::Context::default();
    let mut lookup = LeadLookup::default();
    lookup
        .start(vec![one.clone()], "Marhta".into(), ctx.clone())
        .unwrap();
    lookup.cancel();
    assert!(lookup.rx.is_none());
    lookup.start(vec![one], "599".into(), ctx).unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    while lookup.rx.is_some() && Instant::now() < deadline {
        lookup.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(lookup.snapshot.finished);
    assert!(lookup.failure.is_none());
    assert_eq!(lookup.snapshot.hits.len(), 1);
    assert_eq!(lookup.snapshot.hits[0].value, "599");
}

#[test]
#[ignore = "opt-in read-only benchmark; prints counts and timings only"]
fn benchmark_real_lead_lookup() {
    let db = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap());
    let control = Control::default();
    let conn = open(&db).unwrap();
    let email: String = conn.query_row(
        "SELECT trim(email) FROM leads WHERE email IS NOT NULL AND contains(email, '@') LIMIT 1",
        [], |r| r.get(0),
    ).unwrap();
    let id: String = conn
        .query_row(
            "SELECT CAST(id AS VARCHAR) FROM leads WHERE id IS NOT NULL LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let pattern: String = conn.query_row(
        "SELECT company_name FROM leads WHERE regexp_full_match(company_name, '[A-Za-z]{6,12}') LIMIT 1",
        [], |r| r.get(0),
    ).unwrap();
    let mut letters: Vec<_> = pattern.chars().collect();
    let i = (0..letters.len() - 1)
        .find(|&i| letters[i] != letters[i + 1])
        .unwrap();
    letters.swap(i, i + 1);
    let typo: String = letters.into_iter().collect();
    let (detail_id, detail_company, detail_city): (String, String, String) = conn
        .query_row(
            "SELECT CAST(id AS VARCHAR), company_name, city FROM leads
         WHERE id IS NOT NULL AND length(trim(city)) BETWEEN 2 AND 80
           AND regexp_full_match(company_name, '[A-Za-z]{6,12}') LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    drop(conn);

    for (case, query, expected) in [
        ("email", email, Role::Email),
        ("id", id, Role::Id),
        ("company_typo", typo, Role::Company),
    ] {
        let start = Instant::now();
        let mut exact_ms = None;
        let out = run_search(vec![db.clone()], &query, &control, |_| {
            exact_ms.get_or_insert_with(|| start.elapsed().as_millis());
        })
        .unwrap();
        assert!(
            out.finished && out.errors.is_empty(),
            "{case}: source search incomplete"
        );
        assert!(
            out.hits
                .iter()
                .any(|h| h.role == expected && (expected != Role::Company || h.distance == 1)),
            "{case}: expected match not found"
        );
        let elapsed_ms = start.elapsed().as_millis();
        println!(
            "case={case} company_dictionary_scans={}",
            out.company_dictionary_scans
        );
        let grouped_started = Instant::now();
        let grouped = groups::View::from_hits(&out.hits);
        assert!(
            !grouped
                .visible(&out.hits, ResultFilter::All, None)
                .is_empty()
        );
        println!(
            "case={case} evidence_group_us={}",
            grouped_started.elapsed().as_micros()
        );
        if case == "id" {
            let hit = out.hits.iter().find(|h| h.role == Role::Id).unwrap();
            let Some(origin::Anchor::Native {
                rowid,
                digest,
                version,
            }) = hit.origin.clone()
            else {
                panic!("Native ID search did not return a verifiable source row");
            };
            let jump = Instant::now();
            let (_handle, page, row, col) = origin::open_native(
                hit.path.clone(),
                hit.table.clone(),
                hit.column.clone(),
                rowid,
                digest,
                version,
            )
            .unwrap();
            assert!(page.get(row, col).is_some());
            println!("verified_original_row_ms={}", jump.elapsed().as_millis());
        }
        println!(
            "case={case} elapsed_ms={} exact_phase_ms={} hits={} tables={}",
            elapsed_ms,
            exact_ms.unwrap(),
            out.hits.len(),
            out.tables.len()
        );
    }
    let start = Instant::now();
    let fields = FieldScope {
        table: "leads".into(),
        column: "id".into(),
        criteria: details::Criteria {
            company: detail_company.clone(),
            city: detail_city.clone(),
            ..Default::default()
        },
        ..FieldScope::default()
    };
    let out = run_scoped(
        vec![db.clone()],
        &detail_id,
        &control,
        &fields,
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert!(
        out.finished && out.errors.is_empty(),
        "combined real search did not finish"
    );
    assert!(
        out.hits
            .iter()
            .any(|h| h.role == Role::Id && h.origin.is_some()),
        "real combined lookup lost its exact source row"
    );
    println!(
        "case=combined elapsed_ms={} hits={} tables={}",
        start.elapsed().as_millis(),
        out.hits.len(),
        out.tables.len()
    );
    let fields = FieldScope {
        criteria: details::Criteria {
            rule: Some(and_rule(vec![
                leaf(details::Facet::Company, &detail_company),
                or_rule(vec![
                    leaf(details::Facet::City, &detail_city),
                    leaf(
                        details::Facet::City,
                        "dbmaster-benchmark-missing-location-9f2",
                    ),
                ]),
            ])),
            ..Default::default()
        },
        ..fields
    };
    let start = Instant::now();
    let nested = run_scoped(
        vec![db],
        &detail_id,
        &control,
        &fields,
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert!(
        nested.finished && nested.errors.is_empty(),
        "nested real search did not finish"
    );
    // Compare the full identity, without echoing any source values on failure.
    assert!(
        nested
            .hits
            .iter()
            .map(|h| (&h.table, &h.column, &h.value, h.role))
            .eq(out
                .hits
                .iter()
                .map(|h| (&h.table, &h.column, &h.value, h.role))),
        "rule variant must preserve the control's hit set"
    );
    assert!(
        nested
            .hits
            .iter()
            .all(|h| h.rule_mask & 3 == 3 && h.origin.is_some())
    );
    println!(
        "case=nested elapsed_ms={} hits={} tables={}",
        start.elapsed().as_millis(),
        nested.hits.len(),
        nested.tables.len()
    );
}

#[test]
fn lead_panel_enter_searches_all_tables_of_the_open_database() {
    let (_dir, source, _) = fixture();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_table(source, "deep".into(), Some("DuckDB"));
    assert_eq!(app.tabs[app.active_tab].table.row_count(), 600);
    app.multi_search.query = "Marhta".into();
    app.multi_search.focus_query = true;
    let ctx = egui::Context::default();
    ctx.run_ui(Default::default(), |ui| app.render_lead_lookup(ui))
        .textures_delta
        .clear();
    ctx.run_ui(
        egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ui| app.render_lead_lookup(ui),
    )
    .textures_delta
    .clear();
    let deadline = Instant::now() + Duration::from_secs(8);
    while app.multi_search.lead.rx.is_some() && Instant::now() < deadline {
        app.multi_search.lead.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    let snapshot = &app.multi_search.lead.snapshot;
    assert!(
        snapshot.finished,
        "Enter starts the search from the query field"
    );
    assert!(snapshot.errors.is_empty());
    assert_eq!(snapshot.hits[0].table, r#""main"."hidden""table""#);
    assert_eq!(snapshot.hits[0].role, Role::Id);
    #[cfg(unix)]
    {
        let first = snapshot.clone();
        assert_eq!(first.repeated_native_scans, 0);
        submit_from_panel(&mut app, &ctx);
        wait_lead(&mut app, &ctx);
        let second = &app.multi_search.lead.snapshot;
        assert!(second.finished && second.repeated_native_scans > 0);
        assert!(same_native_hits(&first, second, false));
    }
}

pub(super) fn wait_lead(app: &mut OctaApp, ctx: &egui::Context) {
    wait_lead_for(app, ctx, Duration::from_secs(12));
}

fn wait_lead_for(app: &mut OctaApp, ctx: &egui::Context, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while (app.multi_search.lead.rx.is_some() || app.multi_search.lead.proof.is_some())
        && Instant::now() < deadline
    {
        ctx.run_ui(Default::default(), |ui| app.render_lead_lookup(ui))
            .textures_delta
            .clear();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        app.multi_search.lead.rx.is_none(),
        "lead worker did not finish"
    );
}

fn enter_in_lead_query(app: &mut OctaApp, ctx: &egui::Context) {
    app.multi_search.focus_query = true;
    ctx.run_ui(Default::default(), |ui| app.render_lead_lookup(ui))
        .textures_delta
        .clear();
    ctx.run_ui(
        egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ui| app.render_lead_lookup(ui),
    )
    .textures_delta
    .clear();
}

pub(super) fn submit_from_panel(app: &mut OctaApp, ctx: &egui::Context) {
    enter_in_lead_query(app, ctx);
    assert!(
        app.multi_search.lead.rx.is_some(),
        "Enter did not start worker"
    );
}

#[test]
fn mixed_open_tabs_share_ranking_respect_edits_and_report_partial_coverage() {
    let (dir, db, _) = fixture();
    let csv = dir.path().join("list.csv");
    std::fs::write(&csv, "lead_id,company_name\nA9,Before edit\n").unwrap();
    let xlsx = dir.path().join("company.xlsx");
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    ws.set_name("North").unwrap();
    ws.write_string(0, 0, "company_name").unwrap();
    ws.write_string(1, 0, "MarhTa").unwrap();
    wb.save(&xlsx).unwrap();
    let sqlite = dir.path().join("region.sqlite");
    let conn = rusqlite::Connection::open(&sqlite).unwrap();
    conn.execute_batch(
        "CREATE TABLE contacts (contact_name TEXT); INSERT INTO contacts VALUES ('Marta');",
    )
    .unwrap();
    drop(conn);
    let paths = [&csv, &xlsx, &sqlite, &db];
    let files_before: Vec<_> = paths.iter().map(|p| std::fs::read(p).unwrap()).collect();

    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(csv.clone());
    let csv_id = app.tabs[app.active_tab].id.0;
    let csv_table = &mut app.tabs[app.active_tab].table;
    assert_eq!(csv_table.row_count(), 1);
    csv_table.set(0, 0, dbmaster::data::CellValue::String("Marhta".into()));
    csv_table.total_rows = Some(350);
    app.load_file(xlsx.clone());
    let excel_path = xlsx.canonicalize().unwrap();
    assert_eq!(
        app.tabs[app.active_tab].sheet_name.as_deref(),
        Some("North")
    );
    app.load_file(sqlite.clone());
    let sqlite_path = sqlite.canonicalize().unwrap();
    app.load_table(db.clone(), "deep".into(), Some("DuckDB"));

    let ctx = egui::Context::default();
    app.multi_search.query = "Marhta".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let out = &app.multi_search.lead.snapshot;
    assert!(out.finished && out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!(out.hits[0].role, Role::Id);
    assert_eq!(out.hits[1].role, Role::Id);
    assert!(
        out.hits
            .iter()
            .any(|h| h.tab == Some(csv_id) && h.role == Role::Id)
    );
    assert!(
        out.hits.iter().any(|h| h.tab.is_none()
            && h.path == excel_path
            && h.table == "North"
            && h.distance == 0)
    );
    assert!(out.hits.iter().any(|h| h.tab.is_none()
        && h.path == sqlite_path
        && h.table == "main.\"contacts\""
        && h.distance == 1));
    assert!(
        out.hits
            .iter()
            .any(|h| h.tab.is_none() && h.role == Role::Company && h.distance == 1)
    );
    let coverage = &out.loaded[&csv_id];
    assert!(coverage.partial && coverage.covered);
    assert_eq!((coverage.rows, coverage.total), (1, Some(350)));
    for (path, before) in paths.into_iter().zip(files_before) {
        assert_eq!(std::fs::read(path).unwrap(), before);
    }
}

#[test]
fn exact_scope_filters_schema_table_and_column_and_respects_disabled_sources() {
    let (dir, db, _) = fixture();
    let csv = dir.path().join("list.csv");
    std::fs::write(&csv, "lead_id,company_name\nMarhta,Martha\n").unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(csv);
    let csv_id = app.tabs[app.active_tab].id.0;
    app.load_table(db.clone(), "deep".into(), Some("DuckDB"));
    let ctx = egui::Context::default();

    let lead = &mut app.multi_search.lead;
    lead.excluded.insert(SourceKey::Loaded(csv_id));
    lead.scope = FieldScope {
        schema: "CRM".into(),
        table: "outreach".into(),
        column: "company name".into(),
        ..FieldScope::default()
    };
    app.multi_search.query = "Marhta".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let lead = &app.multi_search.lead;
    assert!(lead.snapshot.finished && lead.snapshot.errors.is_empty());
    assert_eq!(lead.snapshot.hits.len(), 1);
    assert_eq!(lead.snapshot.hits[0].column, "company name");
    assert_eq!(lead.snapshot.hits[0].value, "Martha");
    assert!(lead.snapshot.loaded.is_empty());
    assert_eq!(
        lead.submitted_sources,
        BTreeSet::from([SourceKey::Native(db)])
    );
}

#[test]
fn exact_results_do_not_evict_similar_filter_candidates() {
    let make = |distance| Hit {
        path: PathBuf::from("sample"),
        table: "t".into(),
        column: if distance == 0 {
            "id".into()
        } else {
            "name".into()
        },
        value: "Sample".into(),
        role: if distance == 0 {
            Role::Id
        } else {
            Role::Person
        },
        distance,
        quality: if distance == 0 { 10000 } else { 7500 },
        alias_match: false,
        tab: None,
        scan_row: None,
        origin: None,
        context: RowContext::default(),
        namespace: None,
        rule_mask: 0,
    };
    let mut hits = vec![make(0); MAX_HITS * 2];
    hits.push(make(1));
    keep_best(&mut hits);
    assert_eq!(
        hits.iter()
            .filter(|h| ResultFilter::Exact.matches(h))
            .count(),
        MAX_HITS
    );
    assert_eq!(
        hits.iter()
            .filter(|h| ResultFilter::Similar.matches(h))
            .count(),
        1
    );
    assert_eq!(hits.last().unwrap().distance, 1);
}

#[test]
fn same_column_keeps_distinct_exact_and_typo_candidates_in_both_backends() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE t AS SELECT 'Martha' AS name FROM range(100);
         INSERT INTO t VALUES ('Marhta');",
    )
    .unwrap();
    let native =
        inspect_column(&conn, "t", "name", Role::Person, "Martha", Phase::Similar).unwrap();
    let mut values = vec![duckdb::types::Value::Text("Martha".into()); 100];
    values.push(duckdb::types::Value::Text("Marhta".into()));
    let sql = column_sql(
        "(SELECT unnest($2 :: VARCHAR[]) AS value)",
        "value",
        Role::Person,
        Phase::Similar,
    );
    let mut stmt = conn.prepare(&sql).unwrap();
    let loaded = stmt
        .query_map(
            duckdb::params!["Martha", duckdb::types::Value::List(values)],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
        .collect::<Result<Vec<(String, u32, u32)>, _>>()
        .unwrap();
    assert_eq!(native, loaded);
    assert_eq!(native.iter().filter(|h| h.1 == 0).count(), MAX_HITS);
    assert_eq!(native.last(), Some(&("Marhta".into(), 1, 8333)));
}

#[test]
fn loaded_email_with_deep_unicode_padding_keeps_exact_match_and_source() {
    let (dir, _, _) = fixture();
    let csv = dir.path().join("padded.csv");
    std::fs::write(&csv, "email,company_name\nold@example.org,Marhta\n").unwrap();
    let before = std::fs::read(&csv).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(csv.clone());
    let id = app.tabs[app.active_tab].id.0;
    app.tabs[app.active_tab].table.set(
        0,
        0,
        dbmaster::data::CellValue::String(format!(
            "{} User@Example.org {}",
            "\u{a0}".repeat(2049),
            " ".repeat(2049)
        )),
    );
    app.multi_search.query = "user@example.org".into();
    let ctx = egui::Context::default();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let snapshot = &app.multi_search.lead.snapshot;
    assert!(snapshot.finished && snapshot.errors.is_empty());
    assert_eq!(snapshot.hits.len(), 1);
    let hit = &snapshot.hits[0];
    assert_eq!(
        (hit.tab, hit.role, hit.value.as_str()),
        (Some(id), Role::Email, "User@Example.org")
    );
    assert_eq!(std::fs::read(csv).unwrap(), before);
}

#[test]
fn loaded_original_row_survives_reorder_but_not_edit_or_duplicate() {
    let dir = tempfile::tempdir().unwrap();
    let csv = dir.path().join("origins.csv");
    std::fs::write(
        &csv,
        "lead_id,company_name,city\nA2,Martha,Bonn\nA1,Martha,Berlin\n",
    )
    .unwrap();
    let before = std::fs::read(&csv).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(csv.clone());
    app.multi_search.query = "A2".into();
    let ctx = egui::Context::default();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let hit = app.multi_search.lead.snapshot.hits[0].clone();
    assert!(matches!(hit.origin, Some(origin::Anchor::Loaded(_))));
    assert_eq!(hit.value, "A2");
    {
        let tab = &mut app.tabs[app.active_tab];
        tab.table
            .sort_rows_by_columns(&[(0, true)], dbmaster::data::TextOrder::Letters);
        tab.filter_dirty = true;
        assert_eq!(tab.table.get(0, 0).unwrap().to_string(), "A1");
    }
    app.begin_lead_origin(hit.clone());
    app.poll_lead_origin(&ctx);
    assert_eq!(
        app.tabs[app.active_tab].table_state.selected_cell,
        Some((1, 0))
    );
    let old = app.tabs[app.active_tab].table.rows[1].clone();
    app.tabs[app.active_tab].table.rows.push(old);
    app.begin_lead_origin(hit.clone());
    app.poll_lead_origin(&ctx);
    assert!(
        app.multi_search
            .lead
            .origin_error
            .as_deref()
            .unwrap()
            .contains("Identical")
    );
    app.tabs[app.active_tab].table.rows.pop();
    app.tabs[app.active_tab]
        .table
        .set(1, 2, dbmaster::data::CellValue::String("Kiel".into()));
    app.begin_lead_origin(hit);
    app.poll_lead_origin(&ctx);
    assert!(
        app.multi_search
            .lead
            .origin_error
            .as_deref()
            .unwrap()
            .contains("changed")
    );
    assert_eq!(std::fs::read(csv).unwrap(), before);
}

#[test]
fn native_original_row_opens_real_page_after_deletions_and_checks_provenance() {
    use std::collections::VecDeque;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("crm.duckdb");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE SCHEMA crm; CREATE TABLE crm.crm.people AS SELECT i AS id,
            'name' || CAST(i AS VARCHAR) AS contact_name FROM range(1600) r(i);
         DELETE FROM crm.crm.people WHERE id % 17 = 0;",
    )
    .unwrap();
    drop(conn);
    let before = std::fs::read(&path).unwrap();

    // Open one original page; the ID is far beyond that page.
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.start_large_duckdb_tables(
        path.clone(),
        VecDeque::from([r#""crm"."people""#.to_string()]),
    );
    let ctx = egui::Context::default();
    let wait = |app: &mut OctaApp| {
        let deadline = Instant::now() + Duration::from_secs(8);
        while app.large_open_job.is_some() && Instant::now() < deadline {
            app.poll_large_open(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.large_open_job.is_none());
    };
    wait(&mut app);
    assert_eq!(app.tabs[app.active_tab].table.row_offset, 0);
    app.multi_search.query = "1499".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let hit = app.multi_search.lead.snapshot.hits[0].clone();
    let Some(origin::Anchor::Native {
        rowid,
        digest: _,
        version,
    }) = hit.origin.clone()
    else {
        panic!("native bookmark missing");
    };
    assert!(
        origin::open_native(
            path.clone(),
            hit.table.clone(),
            hit.column.clone(),
            rowid,
            "wrong-digest".into(),
            version.clone()
        )
        .is_err()
    );
    app.begin_lead_origin(hit);
    wait(&mut app);
    let tab = &app.tabs[app.active_tab];
    let (row, col) = tab
        .table_state
        .selected_cell
        .expect("verified original row");
    assert_eq!(tab.table.get(row, col).unwrap().to_string(), "1499");
    assert!(tab.table.row_offset > 1000);
    assert_eq!(
        tab.large_page_key.as_ref().unwrap().offset,
        tab.table.row_offset
    );
    assert!(app.is_readonly());
    assert_eq!(std::fs::read(&path).unwrap(), before);
    drop(app);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "UPDATE crm.crm.people SET contact_name='changed' WHERE id=1499; CHECKPOINT;",
    )
    .unwrap();
    drop(conn);
    assert!(version.check(&path).is_err());
}

#[test]
fn shadowed_rowid_produces_hit_but_never_native_bookmark() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("shadow.duckdb");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE leads (id integer, rowid integer);
         INSERT INTO leads VALUES (7, 42), (8, 42);",
    )
    .unwrap();
    drop(conn);
    let found = run_search(vec![path], "7", &Control::default(), |_| {}).unwrap();
    assert!(found.finished && found.errors.is_empty());
    assert_eq!(found.hits.len(), 1);
    assert!(found.hits[0].origin.is_none());
}

#[test]
fn loaded_duplicate_never_keeps_a_bookmark_after_its_twin_is_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let csv = dir.path().join("twins.csv");
    std::fs::write(&csv, "lead_id,company_name\nA2,Martha\nA2,Martha\n").unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(csv);
    app.multi_search.query = "A2".into();
    let ctx = egui::Context::default();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let hits = &app.multi_search.lead.snapshot.hits;
    assert_eq!(hits.len(), 2);
    assert!(hits.iter().all(|hit| hit.origin.is_none()));
    let old = hits[0].clone();
    app.tabs[app.active_tab].table.rows.remove(0);
    app.tabs[app.active_tab].table_state.selected_cell = None;
    app.begin_lead_origin(old);
    app.poll_lead_origin(&ctx);
    assert!(app.tabs[app.active_tab].table_state.selected_cell.is_none());
}

#[test]
fn saved_native_overrides_are_table_scoped_and_attach_only_same_row_context() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mapped.duckdb");
    let prefs = dir.path().join("lead-fields.json");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE SCHEMA other;
         CREATE TABLE main.accounts (ZKEY BIGINT, org_label VARCHAR, geo VARCHAR, email VARCHAR);
         INSERT INTO main.accounts VALUES
             (17, 'North Works', 'Bonn', 'excluded@example.org'),
             (18, 'South Works', 'Kiel', 'different@example.org');
         CREATE TABLE other.accounts AS SELECT 17::bigint AS ZKEY, 'Other Source' AS org_label,
             'Hamburg' AS geo, 'should-not-be-context@example.org' AS email;
         CREATE TABLE main.native_naming (company_name VARCHAR, city VARCHAR);",
    )
    .unwrap();
    drop(conn);
    let before = std::fs::read(&path).unwrap();
    let key = mapping::TableKey::native(&path.canonicalize().unwrap(), "main", "accounts");
    let mut setup = mapping::Editor::at(Some(prefs.clone()));
    setup
        .save_test_native(
            key,
            BTreeMap::from([
                ("ZKEY".into(), mapping::Rule::Id),
                ("org_label".into(), mapping::Rule::Company),
                ("geo".into(), mapping::Rule::City),
                ("email".into(), mapping::Rule::Ignore),
            ]),
        )
        .unwrap();
    let raw = std::fs::read_to_string(&prefs).unwrap();
    assert!(raw.contains("ZKEY"));
    for secret in ["North Works", "Bonn", "excluded@example.org"] {
        assert!(!raw.contains(secret));
    }
    let mut restored = mapping::Editor::at(Some(prefs));
    restored.init();
    let query = |value| {
        run_scoped(
            vec![path.clone()],
            value,
            &Control::default(),
            &FieldScope::default(),
            &restored.mappings,
            None,
            |_| {},
        )
        .unwrap()
    };
    let found = query("17");
    assert!(
        found.finished && found.errors.is_empty(),
        "{:?}",
        found.errors
    );
    assert_eq!(found.hits.len(), 1);
    let hit = &found.hits[0];
    assert_eq!(hit.role, Role::Id);
    assert_eq!(hit.table, r#""main"."accounts""#);
    assert_eq!(hit.column, "ZKEY");
    assert_eq!(
        hit.context.company.as_ref().unwrap(),
        &("org_label".into(), "North Works".into())
    );
    assert_eq!(
        hit.context.city.as_ref().unwrap(),
        &("geo".into(), "Bonn".into())
    );
    assert!(query("excluded@example.org").hits.is_empty());
    assert_eq!(query("Nroth Works").hits[0].role, Role::Company);
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[test]
fn loaded_mapping_survives_tab_rename_and_uses_edited_context_for_the_exact_row() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.csv");
    let prefs = dir.path().join("lead-fields.json");
    std::fs::write(
        &path,
        "custom_ref,company_name,area,persona\nA91,North,Bonn,Andrea\nA92,South,Kiel,Andrea\n",
    )
    .unwrap();
    let before = std::fs::read(&path).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(path.clone());
    let idx = app.active_tab;
    let mut editor = mapping::Editor::at(Some(prefs.clone()));
    editor
        .save_test_tab(
            &app.tabs[idx],
            BTreeMap::from([
                ("custom_ref".into(), mapping::Rule::Id),
                ("area".into(), mapping::Rule::City),
                ("persona".into(), mapping::Rule::Person),
            ]),
        )
        .unwrap();
    app.tabs[idx].user_tab_name = Some("Neuer Arbeitsname".into());
    app.tabs[idx]
        .table
        .set(1, 2, dbmaster::data::CellValue::String("Lübeck".into()));
    app.multi_search.lead.field_editor = mapping::Editor::at(Some(prefs));
    app.multi_search.query = "A92".into();
    let ctx = egui::Context::default();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let snapshot = &app.multi_search.lead.snapshot;
    assert!(snapshot.finished && snapshot.errors.is_empty());
    assert_eq!(snapshot.hits.len(), 1);
    let hit = &snapshot.hits[0];
    assert_eq!(hit.role, Role::Id);
    assert_eq!(hit.column, "custom_ref");
    assert_eq!(hit.context.city.as_ref().unwrap().1, "Lübeck");
    assert_eq!(hit.context.company.as_ref().unwrap().1, "South");
    assert!(hit.origin.is_some());
    app.multi_search.query = "Andrea".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let contexts: BTreeSet<_> = app
        .multi_search
        .lead
        .snapshot
        .hits
        .iter()
        .filter_map(|hit| hit.context.city.as_ref().map(|(_, city)| city.as_str()))
        .collect();
    assert_eq!(contexts, BTreeSet::from(["Bonn", "Lübeck"]));
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[test]
fn same_row_fields_bundle_but_shared_mail_keeps_distinct_records_and_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("grouped.duckdb");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE north(email varchar, contact_id varchar, full_name varchar, company_name varchar, city varchar);
         CREATE TABLE south AS SELECT * FROM north;
         INSERT INTO north VALUES ('INFO@example.org', 'info@example.org', 'Ada Adler', 'North', 'Bonn');
         INSERT INTO south VALUES ('info@example.org', 'B-92', 'Ben Braun', 'South', 'Kiel');",
    ).unwrap();
    drop(conn);
    let before = std::fs::read(&path).unwrap();
    let out = run_search(
        vec![path.clone()],
        "info@example.org",
        &Control::default(),
        |_| {},
    )
    .unwrap();
    assert!(out.finished && out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!(out.hits.len(), 3);
    let view = groups::View::from_hits(&out.hits);
    let rows = view.visible(&out.hits, ResultFilter::All, None);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows.iter().map(|(_, hits)| hits.len()).sum::<usize>(), 3);
    assert!(
        rows.iter()
            .any(|(_, hits)| hits.len() == 2 && hits[0].table.contains("north"))
    );
    let key = groups::SharedKey::Email("info@example.org".into());
    let shared = &view.shared[&key];
    assert_eq!(shared.count, 2);
    assert!(shared.differences.person && shared.differences.company && shared.differences.city);
    assert_eq!(view.visible(&out.hits, ResultFilter::Review, None).len(), 2);
    assert_eq!(
        view.visible(&out.hits, ResultFilter::All, Some(&key)).len(),
        2
    );
    let names = run_search(vec![path.clone()], "Ada Adler", &Control::default(), |_| {}).unwrap();
    assert_eq!(names.hits.len(), 1);
    assert_eq!(names.hits[0].context.emails, ["INFO@example.org"]);
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn id_comparison_requires_same_explicit_namespace_and_preserves_old_mappings() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ids.duckdb");
    let prefs = dir.path().join("lead-fields.json");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE sales(id int, full_name varchar);
         INSERT INTO sales VALUES (42, 'Ada Adler');
         CREATE TABLE support AS SELECT * FROM sales;
         CREATE TABLE imports AS SELECT 42 AS id, 'Ben Braun' AS full_name;
         CREATE TABLE unknown AS SELECT 42 AS id, 'Carla Cole' AS full_name;",
    )
    .unwrap();
    drop(conn);
    let native = path.canonicalize().unwrap();
    let key = |table| mapping::TableKey::native(&native, "main", table);
    let mut editor = mapping::Editor::at(Some(prefs.clone()));
    editor
        .save_test_native(
            key("sales"),
            BTreeMap::from([("id".into(), mapping::Rule::Id)]),
        )
        .unwrap();
    let fields = std::fs::read(&prefs).unwrap();
    editor
        .save_test_spaces(
            key("sales"),
            BTreeMap::from([("id".into(), " CRM ".into())]),
        )
        .unwrap();
    editor
        .save_test_spaces(
            key("support"),
            BTreeMap::from([("id".into(), "CRM".into())]),
        )
        .unwrap();
    editor
        .save_test_spaces(
            key("imports"),
            BTreeMap::from([("id".into(), "Import".into())]),
        )
        .unwrap();
    assert_eq!(std::fs::read(&prefs).unwrap(), fields);
    let mut restored = mapping::Editor::at(Some(prefs));
    restored.init();
    let out = run_scoped(
        vec![path],
        "42",
        &Control::default(),
        &FieldScope::default(),
        &restored.mappings,
        None,
        |_| {},
    )
    .unwrap();
    assert!(out.finished && out.errors.is_empty());
    assert_eq!(out.hits.len(), 4);
    let view = groups::View::from_hits(&out.hits);
    let key = groups::SharedKey::ScopedId {
        space: "CRM".into(),
        value: "42".into(),
    };
    assert_eq!(view.shared.len(), 1);
    let members = view.visible(&out.hits, ResultFilter::All, Some(&key));
    assert_eq!(members.len(), 2);
    assert!(
        members
            .iter()
            .all(|(_, hits)| !hits[0].table.contains("imports")
                && !hits[0].table.contains("unknown"))
    );
    let review = view.visible(&out.hits, ResultFilter::Review, None);
    assert_eq!(review.len(), 3);
    assert!(
        review
            .iter()
            .any(|(row, hits)| hits[0].table.contains("unknown") && row.unscoped_id_collision)
    );
    assert!(
        review
            .iter()
            .all(|(_, hits)| !hits[0].table.contains("imports"))
    );
}

#[test]
fn loaded_row_proof_groups_cells_without_hiding_other_rows_or_filtering_their_order() {
    let dir = tempfile::tempdir().unwrap();
    let csv = dir.path().join("two.csv");
    std::fs::write(&csv, "email,contact_id,full_name,city\ninfo@example.org,info@example.org,Ada Adler,Bonn\ninfo@example.org,U42,Ben Braun,Kiel\n").unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(csv);
    app.multi_search.query = "info@example.org".into();
    let ctx = egui::Context::default();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let hits = &app.multi_search.lead.snapshot.hits;
    assert_eq!(hits.len(), 3);
    let view = groups::View::from_hits(hits);
    assert_eq!(view.visible(hits, ResultFilter::All, None).len(), 2);
    assert!(
        view.shared[&groups::SharedKey::Email("info@example.org".into())]
            .differences
            .person
    );
    let mut pending = hits.clone();
    for hit in &mut pending {
        hit.origin = None;
    }
    let scanned = groups::View::from_hits(&pending);
    assert_eq!(scanned.visible(&pending, ResultFilter::All, None).len(), 2);
    assert_eq!(scanned.shared.len(), 1);
    for hit in &mut pending {
        hit.scan_row = None;
    }
    let unproven = groups::View::from_hits(&pending);
    assert_eq!(unproven.visible(&pending, ResultFilter::All, None).len(), 3);
    assert!(unproven.shared.is_empty());
}

#[test]
fn name_search_reveals_shared_source_contact_and_normalized_name_collision() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("people.duckdb");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE people(email varchar, full_name varchar, company_name varchar, city varchar);
         INSERT INTO people VALUES ('reception@example.org', 'José Silva', 'North', 'Bonn'),
             ('reception@example.org', 'Jose Silva', 'South', 'Kiel');",
    )
    .unwrap();
    drop(conn);
    let out = run_search(vec![path], "Jose Silva", &Control::default(), |_| {}).unwrap();
    assert!(out.finished && out.errors.is_empty());
    assert_eq!(out.hits.len(), 2);
    assert!(
        out.hits
            .iter()
            .all(|h| h.role == Role::Person && h.distance == 0)
    );
    let groups = groups::View::from_hits(&out.hits);
    let key = groups::SharedKey::Email("reception@example.org".into());
    assert_eq!(groups.shared[&key].count, 2);
    assert!(groups.shared[&key].differences.company && groups.shared[&key].differences.city);
    assert!(
        groups
            .visible(&out.hits, ResultFilter::Review, None)
            .iter()
            .all(|(row, _)| row.name_collision)
    );
}

#[test]
fn duplicate_csv_cells_get_a_comparison_but_never_a_row_action() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("duplicate.csv");
    std::fs::write(
        &path,
        "email,name\ninfo@example.org,Example\ninfo@example.org,Example\n",
    )
    .unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(path);
    app.multi_search.query = "info@example.org".into();
    let ctx = egui::Context::default();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let hits = &app.multi_search.lead.snapshot.hits;
    assert_eq!(hits.len(), 2);
    assert!(
        hits.iter()
            .all(|h| h.origin.is_none() && h.scan_row.is_some())
    );
    let groups = groups::View::from_hits(hits);
    let key = groups::SharedKey::Email("info@example.org".into());
    assert_eq!(groups.shared[&key].count, 2);
    assert_eq!(
        groups.visible(hits, ResultFilter::Review, Some(&key)).len(),
        2
    );
}

#[test]
fn name_search_checks_additional_mapped_email_and_id_fields_in_each_backend() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("multiple.duckdb");
    let csv = dir.path().join("multiple.csv");
    let prefs = dir.path().join("lead-fields.json");
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE lead(full_name varchar, email varchar, reserve_address varchar, lead_id int, contact_id int);
         INSERT INTO lead VALUES ('Ada Adler', 'database@example.org', 'team@example.org', 1, 421);",
    ).unwrap();
    drop(conn);
    std::fs::write(&csv, "full_name,email,reserve_address,lead_id,contact_id\nAda Adler,csv@example.org,team@example.org,2,421\n").unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(csv.clone());
    let csv_tab = app.active_tab;
    let mut editor = mapping::Editor::at(Some(prefs));
    let native = mapping::TableKey::native(&db.canonicalize().unwrap(), "main", "lead");
    let csv_key = mapping::TableKey::native(&csv.canonicalize().unwrap(), "", "");
    let rules = BTreeMap::from([("reserve_address".into(), mapping::Rule::Email)]);
    editor
        .save_test_native(native.clone(), rules.clone())
        .unwrap();
    editor.save_test_tab(&app.tabs[csv_tab], rules).unwrap();
    let spaces = BTreeMap::from([
        ("lead_id".into(), "CRM".into()),
        ("contact_id".into(), "Contacts".into()),
    ]);
    editor.save_test_spaces(native, spaces.clone()).unwrap();
    editor.save_test_spaces(csv_key, spaces).unwrap();
    app.load_table(db, "lead".into(), Some("DuckDB"));
    app.multi_search.lead.field_editor = editor;
    app.multi_search.query = "Ada Adler".into();
    let ctx = egui::Context::default();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let snapshot = &app.multi_search.lead.snapshot;
    assert!(
        snapshot.finished && snapshot.errors.is_empty(),
        "{:?}",
        snapshot.errors
    );
    let view = groups::View::from_hits(&snapshot.hits);
    assert_eq!(view.shared.len(), 2);
    assert_eq!(
        view.shared[&groups::SharedKey::Email("team@example.org".into())].count,
        2
    );
    assert_eq!(
        view.shared[&groups::SharedKey::ScopedId {
            space: "Contacts".into(),
            value: "421".into()
        }]
            .count,
        2
    );
}

#[test]
fn combined_native_criteria_filter_same_row_before_top_n_and_keep_origin() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("criteria.duckdb");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE leads AS SELECT i::bigint AS id, 'team@example.org' AS email,
             'Martha Adler' AS full_name, 'Martha Corp' AS company_name, 'Bonn' AS city
             FROM range(160) r(i);
         INSERT INTO leads VALUES
             (202, 'team@example.org', 'Martha Adler', 'Martha Corp', 'Zürich'),
             (203, 'team@example.org', 'Martha Adler', 'Different', 'Zürich'),
             (204, 'team@example.org', 'Other Name', 'Martha Corp', 'Zürich');
         CREATE TABLE no_city AS SELECT id,email,full_name,company_name FROM leads;",
    )
    .unwrap();
    drop(conn);
    let before = std::fs::read(&path).unwrap();
    let fields = FieldScope {
        column: "email".into(),
        criteria: details::Criteria {
            person: "Marhta Adler".into(),
            company: "Martha Crop".into(),
            city: "Zurich".into(),
            ..Default::default()
        },
        ..FieldScope::default()
    };
    let out = run_scoped(
        vec![path.clone()],
        "team@example.org",
        &Control::default(),
        &fields,
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert!(out.finished && out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!(out.hits.len(), 1);
    let hit = &out.hits[0];
    assert_eq!(hit.role, Role::Email);
    assert_eq!(hit.context.city.as_ref().unwrap().1, "Zürich");
    assert!(
        out.missing_details
            .iter()
            .any(|((_, t), missing)| t.contains("no_city") && missing == &[details::Facet::City])
    );
    let Some(origin::Anchor::Native {
        rowid,
        digest,
        version,
    }) = hit.origin.clone()
    else {
        panic!("filtered row lost its native anchor");
    };
    let (_handle, page, row, _) = origin::open_native(
        hit.path.clone(),
        hit.table.clone(),
        hit.column.clone(),
        rowid,
        digest,
        version,
    )
    .unwrap();
    let id = page.columns.iter().position(|c| c.name == "id").unwrap();
    assert_eq!(page.get(row, id).unwrap().to_string(), "202");
    assert!(page.row_offset > 60);
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[test]
fn combined_loaded_criteria_cross_batches_and_report_missing_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("criteria.csv");
    let missing = dir.path().join("no-city.csv");
    let mut input = String::from("email,full_name,company_name,city\n");
    for _ in 0..2100 {
        input.push_str("team@example.org,Martha Adler,Martha Corp,Bonn\n");
    }
    input.push_str("team@example.org,Martha Adler,Different,Zürich\n");
    input.push_str("team@example.org,Other Name,Martha Corp,Zürich\n");
    input.push_str("team@example.org,Martha Adler,Martha Corp,Zürich\n");
    std::fs::write(&path, input.as_bytes()).unwrap();
    let input_missing =
        b"email,full_name,company_name\nteam@example.org,Martha Adler,Martha Corp\n";
    std::fs::write(&missing, input_missing).unwrap();

    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(path.clone());
    let id = app.tabs[app.active_tab].id.0;
    app.load_file(missing.clone());
    let no_city = app.tabs[app.active_tab].id.0;
    app.multi_search.query = "team@example.org".into();
    app.multi_search.lead.scope.criteria = details::Criteria {
        person: "Marhta Adler".into(),
        company: "Martha Crop".into(),
        city: "Zurich".into(),
        ..Default::default()
    };
    let ctx = egui::Context::default();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let out = &app.multi_search.lead.snapshot;
    assert!(out.finished && out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!(out.hits.len(), 1);
    assert_eq!(out.hits[0].tab, Some(id));
    assert_eq!(out.hits[0].scan_row, Some(2102));
    assert!(out.hits[0].origin.is_some());
    assert_eq!(out.loaded[&no_city].missing_details, [details::Facet::City]);
    assert!(!out.loaded[&no_city].covered);
    assert_eq!(std::fs::read(path).unwrap(), input.as_bytes());
    assert_eq!(std::fs::read(missing).unwrap(), input_missing);
}

#[test]
fn details_only_selects_primary_role_and_normalizes_city() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("city.duckdb");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE contacts (company_name VARCHAR, full_name VARCHAR, city VARCHAR);
         INSERT INTO contacts VALUES ('Martha Corp', 'Martha Adler', 'Zürich'),
             ('Other Corp', 'Martha Adler', 'Zürich West');
         INSERT INTO contacts VALUES (NULL, NULL, NULL);",
    )
    .unwrap();
    drop(conn);
    let search = |criteria| {
        run_scoped(
            vec![path.clone()],
            "",
            &Control::default(),
            &FieldScope {
                criteria,
                ..FieldScope::default()
            },
            &mapping::Mappings::default(),
            None,
            |_| {},
        )
        .unwrap()
    };
    let city = search(details::Criteria {
        city: "Zurich".into(),
        ..Default::default()
    });
    assert!(city.finished && city.errors.is_empty(), "{:?}", city.errors);
    assert_eq!(city.hits.len(), 1);
    assert_eq!(city.hits[0].role, Role::City);
    assert_eq!(city.hits[0].value, "Zürich");
    let company = search(details::Criteria {
        company: "Martha Crop".into(),
        city: "Zurich".into(),
        ..Default::default()
    });
    assert!(
        company.finished && company.errors.is_empty(),
        "{:?}",
        company.errors
    );
    assert_eq!(company.hits.len(), 1);
    assert_eq!(company.hits[0].role, Role::Company);
    assert_eq!(company.hits[0].distance, 1);
    let injection = search(details::Criteria {
        person: "Martha Adler".into(),
        city: "x' OR 1=1 --".into(),
        ..Default::default()
    });
    assert!(injection.finished && injection.errors.is_empty());
    assert!(injection.hits.is_empty());
}

#[test]
fn padded_city_matches_equally_as_primary_or_extra_on_both_backends() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("padded.duckdb");
    let csv = dir.path().join("padded.csv");
    let conn = Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TABLE leads AS SELECT 'office@example.org' AS email,
          repeat(chr(160), 2051) || 'Zürich' AS city;",
    )
    .unwrap();
    drop(conn);
    std::fs::write(&csv, "email,city\noffice@example.org,Zürich\n").unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(csv);
    app.tabs[app.active_tab].table.set(
        0,
        1,
        dbmaster::data::CellValue::String(format!("{}Zürich", "\u{a0}".repeat(2051))),
    );
    app.load_table(db, "leads".into(), Some("DuckDB"));
    app.multi_search.lead.scope.criteria.city = "Zurich".into();
    let ctx = egui::Context::default();
    for (query, expected) in [("", Role::City), ("office@example.org", Role::Email)] {
        app.multi_search.query = query.into();
        submit_from_panel(&mut app, &ctx);
        wait_lead(&mut app, &ctx);
        let out = &app.multi_search.lead.snapshot;
        assert!(out.finished && out.errors.is_empty(), "{:?}", out.errors);
        assert_eq!(out.hits.len(), 2);
        assert!(out.hits.iter().any(|h| h.tab.is_some()));
        assert!(out.hits.iter().any(|h| h.tab.is_none()));
        assert!(
            out.hits
                .iter()
                .all(|h| h.role == expected && h.origin.is_some())
        );
        if expected == Role::City {
            assert!(out.hits.iter().all(|h| h.value == "Zürich"));
        }
    }
}

#[test]
fn detailed_search_stays_open_after_first_input() {
    let mut criteria = details::Criteria::default();
    let ctx = egui::Context::default();
    let mut header = egui::Pos2::ZERO;
    ctx.run_ui(Default::default(), |ui| {
        header = criteria.panel(ui, true).header_response.rect.center();
    })
    .textures_delta
    .clear();
    let click = |pressed| egui::Event::PointerButton {
        pos: header,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    ctx.run_ui(
        egui::RawInput {
            events: vec![egui::Event::PointerMoved(header), click(true), click(false)],
            ..Default::default()
        },
        |ui| {
            criteria.panel(ui, true);
        },
    )
    .textures_delta
    .clear();
    let mut opened = false;
    ctx.run_ui(Default::default(), |ui| {
        opened = criteria.panel(ui, true).body_returned.is_some();
    })
    .textures_delta
    .clear();
    assert!(opened, "details form did not open");
    criteria.person = "A".into();
    let mut stays_open = false;
    ctx.run_ui(Default::default(), |ui| {
        stays_open = criteria.panel(ui, true).body_returned.is_some();
    })
    .textures_delta
    .clear();
    assert!(
        stays_open,
        "active status changed the details form's identity"
    );
}

#[test]
fn saved_lead_search_restarts_with_exact_files_and_blocks_enter_when_missing() {
    let (dir, db, _) = fixture();
    let former = dir.path().join("list.csv");
    let other_dir = dir.path().join("other");
    std::fs::create_dir(&other_dir).unwrap();
    let other = other_dir.join("list.csv");
    let bytes = b"lead_id,full_name,company_name,city\n Marhta ,Wilhelm,Acme,Berlin\nMarhta,Decoy,Acme,Berlin\n";
    for path in [&former, &other] {
        std::fs::write(path, bytes).unwrap();
    }
    let store = dir.path().join("profile").join("presets.json");
    let from_tab = |app: &OctaApp, path: &std::path::Path| {
        let tab = &app.tabs[app.active_tab];
        (
            SourceKey::Loaded(tab.id.0),
            (tab.title_display(), path.to_path_buf()),
        )
    };
    let mut before = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    before.load_file(former.clone());
    let original = from_tab(&before, &former);
    let native = SourceKey::Native(db.clone());
    let sources = BTreeMap::from([original, (native.clone(), ("crm".into(), db.clone()))]);
    let catalogue = presets::Catalogue::new(&before.tabs, &sources);
    let lead = &mut before.multi_search.lead;
    lead.scope.criteria.company = "Acme".into();
    lead.scope.criteria.city = "Berlin".into();
    lead.filter = ResultFilter::Exact;
    lead.order = presets::Order::Source;
    let saved = lead
        .snapshot_preset(" Marhta ", &sources, &catalogue)
        .unwrap();
    assert!(!store.exists(), "capturing a search must not persist it");
    presets::Editor::at(Some(store.clone()))
        .save("Berlin".into(), saved.clone(), None)
        .unwrap();
    drop(before);

    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(other.clone());
    app.load_table(db.clone(), "deep".into(), Some("DuckDB"));
    let template = presets::Editor::at(Some(store)).get(" berlin ").unwrap();
    let state = &mut app.multi_search;
    state.lead.apply_preset(&mut state.query, template);
    assert_eq!(state.query, " Marhta ");
    assert_eq!(state.lead.scope, saved.fields);
    assert!(matches!(state.lead.filter, ResultFilter::Exact));
    assert_eq!(state.lead.order, presets::Order::Source);

    let ctx = egui::Context::default();
    enter_in_lead_query(&mut app, &ctx);
    assert!(
        app.multi_search.lead.rx.is_none(),
        "a partial scope started"
    );
    assert!(app.multi_search.lead.submitted.is_empty());

    app.load_file(former.clone());
    let original_id = app.tabs[app.active_tab].id.0;
    app.tabs[app.active_tab].user_tab_name = Some("Renamed after restart".into());
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let lead = &app.multi_search.lead;
    assert_eq!(
        lead.submitted_sources,
        BTreeSet::from([native, SourceKey::Loaded(original_id)])
    );
    let [hit] = lead.snapshot.hits.as_slice() else {
        panic!("expected exactly one hit from the original CSV");
    };
    assert_eq!(hit.tab, Some(original_id));
    assert_eq!(hit.path, former);
    assert_eq!(hit.table, "list.csv");
    assert_eq!(hit.role, Role::Id);
    assert_eq!(hit.value, " Marhta ");
    assert_eq!(lead.submitted, " Marhta ");
    assert!(lead.snapshot.finished && lead.snapshot.errors.is_empty());
    assert_eq!(std::fs::read(&other).unwrap(), bytes);
}

#[test]
fn saved_lead_sheet_binding_refuses_a_different_sheet_or_duplicate_tab() {
    let dir = tempfile::tempdir().unwrap();
    let xlsx = dir.path().join("same.xlsx");
    let mut wb = rust_xlsxwriter::Workbook::new();
    for name in ["North", "South"] {
        let ws = wb.add_worksheet();
        ws.set_name(name).unwrap();
        ws.write_string(0, 0, "company_name").unwrap();
        ws.write_string(1, 0, "Example").unwrap();
    }
    wb.save(&xlsx).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(xlsx.clone());
    let idx = app.active_tab;
    assert_eq!(app.tabs[idx].sheet_name.as_deref(), Some("North"));
    let src = SourceKey::Loaded(app.tabs[idx].id.0);
    let sources = BTreeMap::from([(src.clone(), ("North".into(), xlsx.clone()))]);
    let scope = presets::Catalogue::new(&app.tabs, &sources)
        .capture(&BTreeSet::from([src.clone()]))
        .unwrap();
    app.tabs[idx].sheet_name = Some("South".into());
    let missing = presets::Catalogue::new(&app.tabs, &sources).resolve(&scope);
    assert!(!missing.ready() && missing.selected.is_empty());
    assert_eq!(missing.missing.len(), 1);
    app.tabs[idx].sheet_name = Some("North".into());
    let mut twin = crate::app::state::TabState::new(app.tabs[idx].search_mode);
    twin.table = app.tabs[idx].table.clone();
    twin.lead_file_binding = app.tabs[idx].lead_file_binding.clone();
    twin.sheet_name = Some("North".into());
    let twin_id = SourceKey::Loaded(twin.id.0);
    app.tabs.push(twin);
    let mut visible = sources;
    visible.insert(twin_id, ("copy".into(), xlsx));
    let catalogue = presets::Catalogue::new(&app.tabs, &visible);
    let conflict = catalogue.resolve(&scope);
    assert!(!conflict.ready() && conflict.selected.is_empty());
    assert_eq!(conflict.ambiguous.len(), 1);
    assert!(catalogue.capture(&BTreeSet::from([src])).is_err());
}

#[test]
fn saved_lead_store_merges_disjoint_writes_but_requires_current_preimage() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("leads.duckdb");
    std::fs::write(&db, b"source unchanged").unwrap();
    let native = SourceKey::Native(db.clone());
    let sources = BTreeMap::from([(native, ("leads".into(), db.clone()))]);
    let catalogue = presets::Catalogue::new(&[], &sources);
    let mut search = LeadLookup::default()
        .snapshot_preset("example", &sources, &catalogue)
        .unwrap();
    let path = dir.path().join("saved").join("searches.json");
    let mut first = presets::Editor::at(Some(path.clone()));
    let mut second = presets::Editor::at(Some(path.clone()));
    first.save("first".into(), search.clone(), None).unwrap();
    let stale = second.get("first").unwrap();
    second.save("second".into(), search.clone(), None).unwrap();
    search.query = "new example".into();
    first
        .save("first".into(), search.clone(), Some(stale.clone()))
        .unwrap();
    assert_eq!(first.get("second").unwrap().search.query, "example");
    assert!(
        second
            .save(" FIRST ".into(), stale.search.clone(), Some(stale))
            .is_err()
    );
    assert_eq!(second.get("first").unwrap().search, search);
    assert!(second.save("first".into(), search.clone(), None).is_err());
    let invalid = b"not a saved-search document";
    std::fs::write(&path, invalid).unwrap();
    assert!(second.save("third".into(), search, None).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), invalid);
    assert_eq!(std::fs::read(&db).unwrap(), b"source unchanged");
}

#[test]
fn lead_result_sort_by_company_or_source_keeps_exact_match_priority() {
    let make = |company: &str, path: &str, role, distance| Hit {
        path: PathBuf::from(path),
        table: "example".into(),
        column: "test".into(),
        value: "Sample".into(),
        role,
        distance,
        quality: if distance == 0 { 10000 } else { 7500 },
        alias_match: false,
        tab: None,
        scan_row: None,
        origin: None,
        context: RowContext {
            company: Some(("company".into(), company.into())),
            ..Default::default()
        },
        namespace: None,
        rule_mask: 0,
    };
    let mail = make("Z", "/z", Role::Email, 0);
    let id = make("Y", "/y", Role::Id, 0);
    let company = make("A", "/a", Role::Company, 0);
    let fuzzy_z = make("B", "/x", Role::Person, 1);
    let fuzzy_a = make("C", "/b", Role::Company, 1);
    let mut cards = vec![
        ("mail", vec![&mail]),
        ("id", vec![&id]),
        ("company", vec![&company]),
        ("fuzzy-z", vec![&fuzzy_z]),
        ("fuzzy-a", vec![&fuzzy_a]),
    ];
    presets::Order::Company.sort(&mut cards);
    assert_eq!(
        cards.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
        ["id", "mail", "company", "fuzzy-z", "fuzzy-a"]
    );
    presets::Order::Source.sort(&mut cards);
    assert_eq!(
        cards.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
        ["id", "mail", "company", "fuzzy-a", "fuzzy-z"]
    );
}

#[cfg(unix)]
#[test]
fn saved_lead_binding_rejects_retargeted_links_to_other_loaded_files() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.csv");
    let b = dir.path().join("b.csv");
    let alias = dir.path().join("alias.csv");
    std::fs::write(&a, "lead_id\nEntry-A\n").unwrap();
    std::fs::write(&b, "lead_id\nEntry-B\n").unwrap();
    symlink(&a, &alias).unwrap();
    let fresh = || {
        OctaApp::new(
            vec![],
            Default::default(),
            dbmaster::ui::settings::IconVariant::Rose,
        )
    };
    let catalogue = |app: &OctaApp, path: &std::path::Path| {
        let tab = &app.tabs[app.active_tab];
        let key = SourceKey::Loaded(tab.id.0);
        let catalogue = presets::Catalogue::new(
            &app.tabs,
            &BTreeMap::from([(key.clone(), (tab.title_display(), path.to_path_buf()))]),
        );
        (catalogue, BTreeSet::from([key]))
    };
    let mut before = fresh();
    before.load_file(b.clone());
    let (b_cat, b_key) = catalogue(&before, &b);
    let b_scope = b_cat.capture(&b_key).unwrap();

    let mut opened = fresh();
    opened.load_file(alias.clone());
    let (a_cat, a_key) = catalogue(&opened, &alias);
    let a_scope = a_cat.capture(&a_key).unwrap();
    assert!(a_cat.resolve(&a_scope).ready());
    assert!(!a_cat.resolve(&b_scope).ready());

    std::fs::remove_file(&alias).unwrap();
    symlink(&b, &alias).unwrap();
    let (retargeted, still_a) = catalogue(&opened, &alias);
    assert!(
        !retargeted.resolve(&b_scope).ready(),
        "old data impersonated B"
    );
    assert!(
        !retargeted.resolve(&a_scope).ready(),
        "stale alias must be reopened"
    );
    assert!(retargeted.capture(&still_a).is_err());
    let mut reopened = fresh();
    reopened.load_file(alias.clone());
    let (new_cat, _) = catalogue(&reopened, &alias);
    assert!(new_cat.resolve(&b_scope).ready());
    assert!(!new_cat.resolve(&a_scope).ready());
}

#[cfg(unix)]
#[test]
fn saved_lead_binding_spans_background_read_and_delivery() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("first.csv");
    let b = dir.path().join("second.csv");
    let alias = dir.path().join("alias.csv");
    std::fs::write(&a, "lead_id\nEntry-A\n").unwrap();
    std::fs::write(&b, "lead_id\nEntry-B\n").unwrap();
    symlink(&a, &alias).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let open = app.begin_open(&alias.to_string_lossy());
    app.start_background_read(alias.clone(), "CSV".to_owned(), false, open);
    let mut pending = app.pending_loads.pop().unwrap();
    let loaded = pending.rx.recv_timeout(Duration::from_secs(8)).unwrap();
    let (_, _, proof) = loaded.as_ref().unwrap();
    assert_eq!(proof.as_ref().unwrap().1, a.canonicalize().unwrap());
    std::fs::remove_file(&alias).unwrap();
    symlink(&b, &alias).unwrap();

    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(loaded).unwrap();
    pending.rx = rx;
    app.pending_loads.push(pending);
    app.drive_pending_load(&egui::Context::default());
    let tab = &app.tabs[app.active_tab];
    let key = SourceKey::Loaded(tab.id.0);
    let sources = BTreeMap::from([(key.clone(), (tab.title_display(), alias))]);
    assert!(app.pending_loads.is_empty());
    assert_eq!(tab.table.row_count(), 1);
    assert_eq!(
        tab.lead_file_binding.as_ref().unwrap().1,
        a.canonicalize().unwrap()
    );
    assert!(
        presets::Catalogue::new(&app.tabs, &sources)
            .capture(&BTreeSet::from([key]))
            .is_err(),
        "the old loaded rows must not claim the new target"
    );
}

#[cfg(unix)]
#[test]
fn saved_lead_paged_csv_keeps_original_source_after_link_changes() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("first.csv");
    let b = dir.path().join("second.csv");
    let alias = dir.path().join("alias.csv");
    std::fs::write(&a, "lead_id,company_name\nA-01,Original\nA-02,Original\n").unwrap();
    std::fs::write(&b, "lead_id,company_name\nB-01,Other\nB-02,Other\n").unwrap();
    symlink(&a, &alias).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let open = app.begin_open(&alias.to_string_lossy());
    app.finish_large_open(alias.clone(), None, open);
    let ctx = egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(8);
    while app.large_open_job.is_some() && Instant::now() < deadline {
        app.poll_large_open(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    let tab = &app.tabs[app.active_tab];
    let handle = tab.large.as_ref().expect("expected a paged CSV");
    let key = SourceKey::Loaded(tab.id.0);
    let sources = BTreeMap::from([(key.clone(), (tab.title_display(), alias.clone()))]);
    let scope = presets::Catalogue::new(&app.tabs, &sources)
        .capture(&BTreeSet::from([key]))
        .unwrap();
    std::fs::remove_file(&alias).unwrap();
    symlink(&b, &alias).unwrap();
    let next = handle.page(1, 1, None, None).unwrap();
    assert_eq!(next.get(0, 0).unwrap().to_string(), "A-02");
    assert!(
        !presets::Catalogue::new(&app.tabs, &sources)
            .resolve(&scope)
            .ready()
    );
    std::fs::remove_file(&alias).unwrap();
    symlink(&a, &alias).unwrap();
    assert!(
        presets::Catalogue::new(&app.tabs, &sources)
            .resolve(&scope)
            .ready()
    );
}

fn leaf(facet: details::Facet, term: &str) -> rules::Rule {
    rules::Rule::Match {
        facet,
        term: term.into(),
    }
}

fn and_rule(rules: Vec<rules::Rule>) -> rules::Rule {
    rules::Rule::Group {
        op: rules::Logic::All,
        rules,
    }
}

fn or_rule(rules: Vec<rules::Rule>) -> rules::Rule {
    rules::Rule::Group {
        op: rules::Logic::Any,
        rules,
    }
}

#[test]
fn nested_lead_rules_apply_before_top_n_across_both_backends() {
    use details::Facet::{City, Company, Person};
    let d = tempfile::tempdir().unwrap();
    let db = d.path().join("leads.duckdb");
    let csv = d.path().join("leads.csv");
    let sparse = d.path().join("sparse.csv");
    let blocked = d.path().join("blocked.csv");
    let email = "nested@example.org";
    let header = "email,company_name,city,full_name\n";
    let mut input = header.to_string();
    for _ in 0..1100 {
        input.push_str("nested@example.org,Martha Corp,Bonn,No Candidate\n");
        input.push_str("nested@example.org,Unrelated,Berlin,No Candidate\n");
    }
    input.push_str("nested@example.org,Martha Corp,Berlin,No Candidate\n");
    input.push_str("nested@example.org,Martha Crop,Hamburg,Jane Select\n");
    input.push_str("nested@example.org,Martha Corp,Bonn,Jane Select\n");
    std::fs::write(&csv, &input).unwrap();
    let sparse_data = "email,company_name,full_name\nnested@example.org,Martha Corp,Jane Select\n";
    std::fs::write(&sparse, sparse_data).unwrap();
    std::fs::write(
        &blocked,
        "email,company_name\nnested@example.org,Martha Corp\n",
    )
    .unwrap();
    let c = Connection::open(&db).unwrap();
    c.execute_batch(
        "CREATE TABLE leads AS SELECT 'nested@example.org' AS email, 'Martha Corp' AS company_name,
         'Bonn' AS city, 'No Candidate' AS full_name FROM range(160);
         INSERT INTO leads SELECT 'nested@example.org', 'Unrelated', 'Berlin', 'No Candidate'
           FROM range(160);
         INSERT INTO leads VALUES ('nested@example.org', 'Martha Corp', 'Berlin', 'No Candidate'),
           ('nested@example.org', 'Martha Crop', 'Hamburg', 'Jane Select'),
           ('nested@example.org', 'Martha Corp', 'Bonn', 'Jane Select');
         CREATE TABLE no_city AS SELECT email, company_name, full_name FROM leads WHERE city='Hamburg';
         CREATE TABLE blocked AS SELECT email, company_name FROM no_city;",
    ).unwrap();
    drop(c);
    let native_before = std::fs::read(&db).unwrap();

    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_table(db.clone(), "leads".into(), Some("DuckDB"));
    assert_eq!(
        app.tabs[app.active_tab].table.row_count(),
        323,
        "native scope must actually be open before the mixed request"
    );
    app.load_file(csv.clone());
    let csv_id = app.tabs[app.active_tab].id.0;
    app.load_file(sparse.clone());
    let sparse_id = app.tabs[app.active_tab].id.0;
    app.load_file(blocked.clone());
    let blocked_id = app.tabs[app.active_tab].id.0;
    let tree = or_rule(vec![
        and_rule(vec![
            leaf(Company, "Martha Corp"),
            or_rule(vec![leaf(City, "Berlin"), leaf(City, "Hamburg")]),
        ]),
        leaf(Person, "Jane Select"),
    ]);
    app.multi_search.query = email.into();
    app.multi_search.lead.scope.criteria.rule = Some(tree.clone());
    let ctx = egui::Context::default();
    submit_from_panel(&mut app, &ctx);
    wait_lead_for(&mut app, &ctx, Duration::from_secs(32));
    let out = &app.multi_search.lead.snapshot;
    assert!(out.finished && out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!(out.hits.len(), 8);
    assert!(
        out.hits
            .iter()
            .all(|h| h.role == Role::Email && h.origin.is_some())
    );
    assert_eq!(
        out.hits
            .iter()
            .filter(|h| h.tab == Some(csv_id))
            .map(|h| (h.scan_row.unwrap(), h.rule_mask))
            .collect::<BTreeMap<_, _>>(),
        BTreeMap::from([(2200, 3), (2201, 13), (2202, 8)])
    );
    assert_eq!(
        out.hits
            .iter()
            .filter(|h| h.tab.is_none() && h.table.contains("\"leads\""))
            .map(|h| h.rule_mask)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([3, 8, 13])
    );
    let reason = tree.compile().unwrap().reason(8, true);
    assert!(
        reason.contains("Jane Select") && !reason.contains("Martha") && !reason.contains("Berlin")
    );
    assert!(out.loaded[&sparse_id].covered);
    assert_eq!(out.loaded[&sparse_id].missing_details, [City]);
    assert!(!out.loaded[&blocked_id].covered);
    assert_eq!(out.missing_details.len(), 2);

    // Flat details stay mandatory, even if a different advanced branch passes.
    app.multi_search.lead.scope.criteria.city = "Berlin".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead_for(&mut app, &ctx, Duration::from_secs(32));
    let out = &app.multi_search.lead.snapshot;
    assert!(out.finished && out.errors.is_empty());
    assert_eq!(out.hits.len(), 2);
    assert!(out.hits.iter().all(|h| h.rule_mask == 3));
    app.multi_search.query = "Marhta Corp".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead_for(&mut app, &ctx, Duration::from_secs(32));
    let out = &app.multi_search.lead.snapshot;
    assert!(out.finished && out.errors.is_empty(), "{:?}", out.errors);
    assert_eq!(out.hits.len(), 2);
    assert!(out.hits.iter().all(|h| {
        h.role == Role::Company && h.distance == 1 && h.rule_mask == 3 && h.origin.is_some()
    }));
    assert_eq!(std::fs::read(csv).unwrap(), input.as_bytes());
    assert_eq!(std::fs::read(sparse).unwrap(), sparse_data.as_bytes());
    assert_eq!(std::fs::read(db).unwrap(), native_before);
}

#[test]
fn nested_lead_rules_only_return_contributing_cells() {
    use details::Facet::{City, Company, Person};
    let d = tempfile::tempdir().unwrap();
    let db = d.path().join("rules.duckdb");
    let csv = d.path().join("rules.csv");
    let c = Connection::open(&db).unwrap();
    c.execute_batch(
        "CREATE TABLE sample AS SELECT 'Martha Corp' AS company_name, 'Berlin' AS city,
           'No Candidate' AS full_name, 'shadowed' AS rowid;
         INSERT INTO sample VALUES ('Martha Corp', 'Bonn', 'Jane Select', 'shadowed');",
    )
    .unwrap();
    drop(c);
    std::fs::write(
        &csv, "company_name,city,full_name\nMartha Corp,Berlin,No Candidate\nMartha Corp,Bonn,Jane Select\n",
    ).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let criteria = details::Criteria {
        rule: Some(or_rule(vec![
            and_rule(vec![leaf(Company, "Martha Corp"), leaf(City, "Berlin")]),
            leaf(Person, "Jane Select"),
        ])),
        ..Default::default()
    };
    let native = run_scoped(
        vec![db],
        "",
        &Control::default(),
        &FieldScope {
            criteria: criteria.clone(),
            ..Default::default()
        },
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert!(
        native.finished && native.errors.is_empty(),
        "native: {:?}",
        native.errors
    );
    app.load_file(csv);
    app.multi_search.lead.scope.criteria = criteria;
    assert!(app.multi_search.query.is_empty());
    app.multi_search.lead.filter = ResultFilter::Exact;
    let ctx = egui::Context::default();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    assert_eq!(app.multi_search.lead.filter, ResultFilter::All);
    let out = &app.multi_search.lead.snapshot;
    assert!(out.finished && out.errors.is_empty(), "{:?}", out.errors);
    for (hits, loaded) in [(&native.hits, false), (&out.hits, true)] {
        assert_eq!(hits.len(), 2, "wrong witness count (loaded={loaded})");
        assert!(
            hits.iter()
                .all(|h| h.tab.is_some() == loaded && h.origin.is_some() == loaded)
        );
        assert_eq!(
            hits.iter()
                .map(|h| (h.role, h.value.as_str(), h.rule_mask))
                .collect::<BTreeSet<_>>(),
            BTreeSet::from([
                (Role::Company, "Martha Corp", 3),
                (Role::Person, "Jane Select", 4)
            ])
        );
    }
    app.multi_search.lead.scope.criteria.rule = Some(leaf(City, "'' OR 1=1 --"));
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let out = &app.multi_search.lead.snapshot;
    assert!(out.finished && out.errors.is_empty());
    assert!(out.hits.is_empty());
}

#[test]
fn nested_lead_rules_persist_without_breaking_v1_templates() {
    use details::Facet::{City, Company};
    let d = tempfile::tempdir().unwrap();
    let csv = d.path().join("leads.csv");
    std::fs::write(&csv, "company_name,city\nMartha Corp,Berlin\n").unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(csv.clone());
    let tab = &app.tabs[app.active_tab];
    let sources = BTreeMap::from([(SourceKey::Loaded(tab.id.0), (tab.title_display(), csv))]);
    let catalogue = presets::Catalogue::new(&app.tabs, &sources);
    let path = d.path().join("templates.json");
    let mut editor = presets::Editor::at(Some(path.clone()));
    let lead = &mut app.multi_search.lead;
    editor
        .save(
            "v1".into(),
            lead.snapshot_preset("Martha", &sources, &catalogue)
                .unwrap(),
            None,
        )
        .unwrap();
    assert!(!std::fs::read_to_string(&path).unwrap().contains("\"rule\""));
    let tree = and_rule(vec![
        leaf(Company, "Martha Corp"),
        or_rule(vec![leaf(City, "Berlin"), leaf(City, "Potsdam")]),
    ]);
    lead.scope.criteria.rule = Some(tree.clone());
    editor
        .save(
            "rules".into(),
            lead.snapshot_preset("", &sources, &catalogue).unwrap(),
            None,
        )
        .unwrap();
    let mut restarted = presets::Editor::at(Some(path));
    assert!(
        restarted
            .get("v1")
            .unwrap()
            .search
            .fields
            .criteria
            .rule
            .is_none()
    );
    let template = restarted.get("rules").unwrap();
    assert_eq!(template.search.fields.criteria.rule.as_ref(), Some(&tree));
    assert_eq!(template.search.query, "");
    lead.apply_preset(&mut app.multi_search.query, template);
    let ctx = egui::Context::default();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let out = &app.multi_search.lead.snapshot;
    assert!(out.finished && out.errors.is_empty());
    assert_eq!(out.hits.len(), 1);
    assert!(out.hits.iter().all(|h| h.rule_mask == 3));
}

#[test]
fn nested_lead_rule_cap_counts_rows_and_keeps_city_order_in_sync() {
    use details::Facet::{City, Person};
    let d = tempfile::tempdir().unwrap();
    let db = d.path().join("limits.duckdb");
    let people = d.path().join("people.csv");
    let cities = d.path().join("cities.csv");
    let c = Connection::open(&db).unwrap();
    c.execute_batch(
        "CREATE TABLE people AS SELECT i AS id,
           CASE WHEN i < 30 THEN 'Jane Select' ELSE 'Other Name' END AS full_name,
           CASE WHEN i < 30 THEN 'Jane Select' ELSE 'Other Name' END AS contact_name,
           CASE WHEN i >= 30 THEN 'Jane Select' ELSE 'Other Name' END AS person_name
         FROM range(60) r(i);
         CREATE TABLE cities AS SELECT i AS id, CASE WHEN i = 60 THEN ' Berlin' ELSE 'Berlin' END AS city
         FROM range(61) r(i);",
    ).unwrap();
    drop(c);
    let mut input = String::from("id,full_name,contact_name,person_name\n");
    for i in 0..60 {
        let fields = if i < 30 {
            "Jane Select,Jane Select,Other Name"
        } else {
            "Other Name,Other Name,Jane Select"
        };
        input.push_str(&format!("{i},{fields}\n"));
    }
    std::fs::write(&people, input).unwrap();
    let mut input = String::from("id,city\n");
    for i in 0..61 {
        let city = if i == 60 { " Berlin" } else { "Berlin" };
        input.push_str(&format!("{i},{city}\n"));
    }
    std::fs::write(&cities, input).unwrap();

    for (table, csv, rule) in [
        ("people", people, leaf(Person, "Jane Select")),
        ("cities", cities, leaf(City, "Berlin")),
    ] {
        let criteria = details::Criteria {
            rule: Some(rule),
            ..Default::default()
        };
        let native = run_scoped(
            vec![db.clone()],
            "",
            &Control::default(),
            &FieldScope {
                table: table.into(),
                criteria: criteria.clone(),
                ..Default::default()
            },
            &mapping::Mappings::default(),
            None,
            |_| {},
        )
        .unwrap();
        assert!(
            native.finished && native.errors.is_empty(),
            "{:?}",
            native.errors
        );
        assert_eq!(native.hits.len(), MAX_HITS);
        let native_rows: BTreeSet<_> = native
            .hits
            .iter()
            .map(|h| match &h.origin {
                Some(origin::Anchor::Native { rowid, .. }) => *rowid,
                _ => panic!("missing native origin"),
            })
            .collect();

        let mut app = OctaApp::new(
            vec![],
            Default::default(),
            dbmaster::ui::settings::IconVariant::Rose,
        );
        app.load_file(csv);
        app.multi_search.lead.scope.criteria = criteria;
        let ctx = egui::Context::default();
        submit_from_panel(&mut app, &ctx);
        wait_lead(&mut app, &ctx);
        let loaded = &app.multi_search.lead.snapshot;
        assert!(
            loaded.finished && loaded.errors.is_empty(),
            "{:?}",
            loaded.errors
        );
        assert_eq!(loaded.hits.len(), MAX_HITS);
        let loaded_rows: BTreeSet<_> = loaded
            .hits
            .iter()
            .map(|h| h.scan_row.unwrap() as i64)
            .collect();
        assert_eq!(native_rows, (0..60).collect::<BTreeSet<_>>());
        assert_eq!(loaded_rows, native_rows);
        assert!(
            native
                .hits
                .iter()
                .chain(&loaded.hits)
                .all(|h| h.rule_mask == 1)
        );
    }
}

#[cfg(unix)]
fn same_native_hits(before: &Snapshot, after: &Snapshot, fuzzy_only: bool) -> bool {
    let compared = |h: &&Hit| !fuzzy_only || !h.role.exact();
    let mut left = before.hits.iter().filter(compared);
    let mut right = after.hits.iter().filter(compared);
    loop {
        match (left.next(), right.next()) {
            (None, None) => return true,
            (Some(a), Some(b)) => {
                let origin = match (&a.origin, &b.origin) {
                    (
                        Some(origin::Anchor::Native {
                            rowid: ar,
                            digest: ad,
                            version: av,
                        }),
                        Some(origin::Anchor::Native {
                            rowid: br,
                            digest: bd,
                            version: bv,
                        }),
                    ) => (ar, ad, av) == (br, bd, bv),
                    (None, None) => true,
                    _ => false,
                };
                if !origin
                    || a.path != b.path
                    || a.table != b.table
                    || a.column != b.column
                    || a.value != b.value
                    || a.role != b.role
                    || a.distance != b.distance
                    || a.quality != b.quality
                    || a.context != b.context
                    || a.namespace != b.namespace
                    || a.rule_mask != b.rule_mask
                    || a.tab != b.tab
                    || a.scan_row != b.scan_row
                {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

#[cfg(unix)]
fn repeat_lookup(paths: Vec<PathBuf>, query: &str, warm: &Arc<Mutex<cache::Cache>>) -> Snapshot {
    let control = Control::reusing(warm.clone());
    let result = run_search(paths, query, &control, |_| {}).unwrap();
    control.publish_native(&result);
    result
}

#[cfg(unix)]
#[test]
fn repeat_lead_lookup_reuses_equivalent_needles_but_checks_raw_ids_anew() {
    let (_dir, one, two) = fixture();
    let shared = Arc::new(Mutex::new(cache::Cache::default()));
    let paths = vec![one, two];
    let cold = repeat_lookup(paths.clone(), "Marhta", &shared);
    assert_eq!(cold.repeated_native_scans, 0);
    assert_eq!(cold.hits[0].role, Role::Id);
    assert!(
        cold.hits
            .iter()
            .any(|h| h.role == Role::Company && h.distance == 1)
    );

    let repeat = repeat_lookup(paths.clone(), "Marhta", &shared);
    assert!(repeat.finished && repeat.errors.is_empty());
    assert!(repeat.repeated_native_scans > 0);
    assert!(same_native_hits(&cold, &repeat, false));
    assert_eq!(repeat.tables, cold.tables);
    assert_eq!(repeat.native_unmatched, cold.native_unmatched);

    let altered = repeat_lookup(paths.clone(), "Márhta!", &shared);
    assert!(altered.repeated_native_scans > 0);
    assert!(altered.hits.iter().all(|h| !h.role.exact()));
    assert!(same_native_hits(&cold, &altered, true));

    let fresh = repeat_lookup(paths.clone(), "Müller", &shared);
    assert_eq!(fresh.repeated_native_scans, 0);
    assert!(
        fresh
            .hits
            .iter()
            .any(|h| h.value == "Müller" && h.distance == 0)
    );

    let exact = repeat_lookup(paths.clone(), "a@example.org", &shared);
    assert_eq!(exact.repeated_native_scans, 0);
    assert!(exact.hits.iter().any(|h| h.role == Role::Email));
    let tech = repeat_lookup(paths.clone(), "lead_001234_89ab88def", &shared);
    assert_eq!(tech.repeated_native_scans, 0);
    assert_eq!(tech.hits[0].role, Role::Id);
    assert!(
        tech.hits
            .iter()
            .any(|h| h.role == Role::Person && h.distance == 0)
    );

    let control = Control::reusing(shared.clone());
    let detail = run_scoped(
        paths,
        "Marhta",
        &control,
        &FieldScope {
            criteria: details::Criteria {
                company: "Martha".into(),
                ..Default::default()
            },
            ..Default::default()
        },
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert!(detail.finished && detail.errors.is_empty());
    assert_eq!(detail.repeated_native_scans, 0);
}

#[cfg(unix)]
#[test]
fn repeat_lead_lookup_does_not_publish_failed_or_cancelled_requests() {
    let (dir, one, _) = fixture();
    let shared = Arc::new(Mutex::new(cache::Cache::default()));
    let failed = repeat_lookup(
        vec![one.clone(), dir.path().join("missing.duckdb")],
        "Martha",
        &shared,
    );
    assert!(!failed.errors.is_empty());
    assert_eq!(shared.lock().unwrap().len(), 0);

    let control = Control::reusing(shared.clone());
    let partial = run_search(vec![one.clone()], "Marhta", &control, |snapshot| {
        if snapshot.hits.iter().any(|h| h.role == Role::Company) {
            control.stop();
        }
    })
    .unwrap();
    assert!(!partial.finished && control.stopped());
    control.publish_native(&partial);
    assert_eq!(
        shared.lock().unwrap().len(),
        0,
        "partial result seeded memo"
    );
    let cold = repeat_lookup(vec![one.clone()], "Marhta", &shared);
    assert_eq!(cold.repeated_native_scans, 0);
    assert!(repeat_lookup(vec![one], "Marhta", &shared).repeated_native_scans > 0);
}

#[cfg(unix)]
#[test]
fn repeat_lead_lookup_invalidates_wal_ddl_and_replaced_files() {
    let (dir, one, _) = fixture();
    let shared = Arc::new(Mutex::new(cache::Cache::default()));
    let lookup = |q| repeat_lookup(vec![one.clone()], q, &shared);
    let cold = lookup("Marhta");
    assert!(cold.hits.iter().any(|h| h.value == "Martha"));
    assert!(lookup("Marhta").repeated_native_scans > 0);

    // Keep an actual uncheckpointed WAL next to the file while looking it up.
    // Whether the read connection is refused or can see the new version, old
    // candidates must never come from the memo.
    let before = origin::SourceVersion::read(&one).unwrap();
    let writer = Connection::open(&one).unwrap();
    writer.execute_batch(
        "SET wal_autocheckpoint='1GB'; UPDATE crm.crm.outreach SET \"company name\"='Iris' WHERE id='00077';"
    ).unwrap();
    assert_ne!(before, origin::SourceVersion::read(&one).unwrap());
    let concurrent = lookup("Marhta");
    assert_eq!(concurrent.repeated_native_scans, 0);
    assert!(concurrent.hits.iter().all(|h| h.value != "Martha"));
    drop(writer);

    let changed = lookup("Marhta");
    assert!(changed.finished && changed.errors.is_empty());
    assert_eq!(changed.repeated_native_scans, 0);
    assert!(changed.hits.iter().all(|h| h.value != "Martha"));
    let writer = Connection::open(&one).unwrap();
    writer
        .execute_batch(
            "ALTER TABLE crm.crm.outreach RENAME COLUMN \"company name\" TO notes_alt;
         ALTER TABLE crm.crm.outreach ADD COLUMN company_name VARCHAR;
         UPDATE crm.crm.outreach SET company_name = 'Martha' WHERE id='00077';",
        )
        .unwrap();
    drop(writer);
    let ddl = lookup("Marhta");
    assert!(ddl.finished && ddl.errors.is_empty());
    assert_eq!(ddl.repeated_native_scans, 0);
    assert!(
        ddl.hits
            .iter()
            .any(|h| h.value == "Martha" && h.column == "company_name")
    );
    assert!(lookup("Marhta").repeated_native_scans > 0);

    let replacement = dir.path().join("replacement.duckdb");
    let writer = Connection::open(&replacement).unwrap();
    writer
        .execute_batch(
            "CREATE TABLE teams(company_name VARCHAR); INSERT INTO teams VALUES ('MarhTa');",
        )
        .unwrap();
    drop(writer);
    let old_mtime = std::fs::metadata(&one).unwrap().modified().unwrap();
    std::fs::rename(replacement, &one).unwrap();
    std::fs::File::open(&one)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(old_mtime))
        .unwrap();
    let swapped = lookup("Marhta");
    assert!(swapped.finished && swapped.errors.is_empty());
    assert_eq!(swapped.repeated_native_scans, 0);
    assert_eq!(swapped.hits.len(), 1);
    assert_eq!(swapped.hits[0].value, "MarhTa");
    assert!(swapped.hits[0].table.contains("teams"));
}

#[cfg(unix)]
#[test]
fn repeat_lead_lookup_never_memoises_virtual_columns_or_shadowed_rowids() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dynamic.duckdb");
    let writer = Connection::open(&path).unwrap();
    writer.execute_batch(
        "CREATE TABLE dynamic(seed VARCHAR, full_name VARCHAR GENERATED ALWAYS AS (upper(seed)));
         INSERT INTO dynamic(seed) VALUES ('martha');
         CREATE TABLE shadowed(rowid VARCHAR, company_name VARCHAR);
         INSERT INTO shadowed VALUES ('custom', 'Martha');"
    ).unwrap();
    drop(writer);
    let shared = Arc::new(Mutex::new(cache::Cache::default()));
    for _ in 0..2 {
        let result = repeat_lookup(vec![path.clone()], "Marhta", &shared);
        assert!(result.finished && result.errors.is_empty());
        assert_eq!(result.hits.len(), 2);
        assert_eq!(result.repeated_native_scans, 0);
        assert_eq!(shared.lock().unwrap().len(), 0);
    }
}

#[cfg(unix)]
#[test]
fn repeat_lead_cache_is_bounded_and_lru() {
    let (_dir, path, _) = fixture();
    let stamp = origin::SourceVersion::read(&path).unwrap();
    let mut memo = cache::Cache::default();
    let key = |n: usize| cache::Key::new(&path, &stamp, "test scan", &n.to_string());
    let empty: Arc<[cache::Candidate]> = Vec::new().into();
    for n in 0..48 {
        memo.insert(key(n), empty.clone());
    }
    assert!(memo.get(&key(0)).is_some());
    memo.insert(key(48), empty.clone());
    assert_eq!(memo.len(), 48);
    assert!(memo.get(&key(1)).is_none());
    assert!(memo.get(&key(0)).is_some());
    memo.insert(
        key(49),
        vec![cache::Candidate {
            value: "🧪".repeat(257),
            distance: 0,
            quality: 10_000,
            alias_match: false,
            rowid: None,
            digest: None,
        }]
        .into(),
    );
    assert!(memo.get(&key(49)).is_none());
}

#[cfg(unix)]
#[test]
#[ignore = "opt-in read-only benchmark; prints counts and timings only"]
fn benchmark_real_repeat_lead_lookup() {
    let db = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap());
    let conn = open(&db).unwrap();
    let company: String = conn.query_row(
        "SELECT company_name FROM leads WHERE regexp_full_match(company_name, '[A-Za-z]{6,12}') LIMIT 1",
        [], |r| r.get(0),
    ).unwrap();
    let mut letters: Vec<_> = company.chars().collect();
    let i = (0..letters.len() - 1)
        .find(|&i| letters[i] != letters[i + 1])
        .unwrap();
    letters.swap(i, i + 1);
    let typo: String = letters.into_iter().collect();
    let variant = format!("({})!", typo.to_ascii_uppercase());
    drop(conn);

    for series in 1..=3 {
        let shared = Arc::new(Mutex::new(cache::Cache::default()));
        let mut baseline = None;
        for (case, input) in [("cold", &typo), ("warm", &typo), ("normalized", &variant)] {
            let start = Instant::now();
            let result = repeat_lookup(vec![db.clone()], input, &shared);
            let elapsed_ms = start.elapsed().as_millis();
            assert!(
                result.finished && result.errors.is_empty(),
                "lead source not covered"
            );
            assert!(
                result
                    .hits
                    .iter()
                    .any(|h| h.role == Role::Company && h.distance == 1 && h.origin.is_some()),
                "known transposition lost source evidence"
            );
            if let Some(expected) = &baseline {
                assert!(
                    result.repeated_native_scans > 0,
                    "expected reused native scans"
                );
                assert!(
                    same_native_hits(expected, &result, case == "normalized"),
                    "reuse changed ranked origin or evidence"
                );
                assert_eq!(result.tables.len(), expected.tables.len());
            } else {
                assert_eq!(result.repeated_native_scans, 0);
            }
            println!(
                "series={series} case={case} elapsed_ms={elapsed_ms} native_reused={} hits={} tables={}",
                result.repeated_native_scans,
                result.hits.len(),
                result.tables.len()
            );
            if baseline.is_none() {
                baseline = Some(result);
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn repeat_lead_lookup_keeps_live_reads_and_retries_memo_after_postimage_changes() {
    let (dir, one, _) = fixture();
    let shared = Arc::new(Mutex::new(cache::Cache::default()));
    let control = Control::reusing(shared.clone());
    *control.after_native_scan.lock().unwrap() = Some(Box::new(|path| {
        std::fs::File::open(path)
            .unwrap()
            .set_times(
                std::fs::FileTimes::new()
                    .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(30)),
            )
            .unwrap();
    }));
    let cold = run_search(vec![one.clone()], "Marhta", &control, |_| {}).unwrap();
    control.publish_native(&cold);
    assert!(cold.finished && cold.errors.is_empty());
    assert!(cold.hits.iter().any(|h| h.value == "Martha"));
    assert!(cold.hits.iter().all(|h| h.origin.is_none()));
    assert_eq!(cold.repeated_native_scans, 0);
    assert_eq!(shared.lock().unwrap().len(), 0);

    // The old first file fills the entire exact top-N. A second file's
    // valid exact hit must be restored by reranking, not already gone.
    let other = dir.path().join("zz_other.duckdb");
    let writer = Connection::open(&other).unwrap();
    writer
        .execute_batch(
            "CREATE TABLE retained(id VARCHAR);
         INSERT INTO retained VALUES ('Marhta');",
        )
        .unwrap();
    drop(writer);
    let writer = Connection::open(&one).unwrap();
    writer
        .execute_batch("CREATE TABLE inflated AS SELECT 'Marhta' AS id FROM range(80);")
        .unwrap();
    drop(writer);
    // The engine reports canonical paths (macOS temp roots can be symlinks).
    let other = other.canonicalize().unwrap();
    let paths = vec![one.clone(), other.clone()];
    let witness = repeat_lookup(paths.clone(), "Marhta", &shared);
    assert!(
        witness
            .hits
            .iter()
            .any(|h| h.value == "Martha" && h.origin.is_some())
    );
    // IDs sort above the approximate rows in the first file.
    assert!(!witness.hits.iter().any(|h| h.path == other));
    assert!(repeat_lookup(paths.clone(), "Marhta", &shared).repeated_native_scans > 0);
    let replacement = dir.path().join("fresh.duckdb");
    let writer = Connection::open(&replacement).unwrap();
    writer
        .execute_batch(
            "CREATE TABLE teams(id VARCHAR, company_name VARCHAR);
         INSERT INTO teams VALUES ('Marhta', 'MarhTa');",
        )
        .unwrap();
    drop(writer);
    let control = Control::reusing(shared.clone());
    *control.after_native_scan.lock().unwrap() = Some(Box::new(move |path| {
        std::fs::rename(replacement, path).unwrap();
    }));
    let restarted = run_search(paths, "Marhta", &control, |_| {}).unwrap();
    control.publish_native(&restarted);
    assert!(restarted.finished && restarted.errors.is_empty());
    assert_eq!(
        restarted.repeated_native_scans, 0,
        "discarded candidates must not count"
    );
    assert_eq!(restarted.hits.len(), 3);
    assert_eq!(restarted.hits[0].role, Role::Id);
    assert_eq!(restarted.hits[1].role, Role::Id);
    assert!(restarted.hits.iter().all(|h| h.origin.is_some()));
    assert!(
        restarted
            .hits
            .iter()
            .any(|h| h.path == other && h.table.contains("retained"))
    );
    assert!(!restarted.hits.iter().any(|h| h.table.contains("inflated")));
    assert!(
        restarted
            .hits
            .iter()
            .any(|h| h.value == "MarhTa" && h.distance == 0)
    );
    assert_eq!(restarted.tables.len(), 2);
}

#[test]
fn lead_batch_keyboard_paths_cover_duckdb_loaded_edits_and_incomplete_rows() {
    use egui::{Event, Key, Modifiers, RawInput};
    use dbmaster::data::{CellValue, ColumnInfo};
    let (_dir, native, _) = fixture();
    let version = origin::SourceVersion::read(&native).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_table(native.clone(), "deep".into(), Some("DuckDB"));
    let mut tab = crate::app::state::TabState::new(Default::default());
    tab.table.columns = ["id", "email"]
        .map(|name| ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        })
        .to_vec();
    let cell = |text: &str| CellValue::String(text.into());
    tab.table.rows = vec![vec![cell("old"), cell("new@example.org")]];
    tab.table.set(0, 0, cell("00077"));
    tab.table.total_rows = Some(6);
    let loaded_id = tab.id.0;
    let edits = tab.table.edits.clone();
    app.tabs.push(tab);

    let ctx = egui::Context::default();
    app.open_lead_batch(&ctx);
    let frame = |app: &mut OctaApp, events: Vec<Event>| {
        let raw = RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 900.0),
            )),
            events,
            ..Default::default()
        };
        ctx.run_ui(raw, |ui| app.render_lead_lookup(ui))
            .textures_delta
            .clear();
    };
    frame(&mut app, vec![]);
    let focus = ctx
        .memory(|m| m.focused())
        .expect("batch input accepts focus");
    let terms = "00077\na@example.org\nnew@example.org\nmissing\n00077";
    frame(&mut app, vec![Event::Paste(terms.into())]);
    assert_eq!(ctx.memory(|m| m.focused()), Some(focus));
    assert_eq!(app.multi_search.lead.batch.draft, terms);
    frame(
        &mut app,
        vec![Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        }],
    );
    assert!(
        app.multi_search.lead.rx.is_some(),
        "Ctrl/Cmd+Enter starts batch lookup"
    );
    wait_lead(&mut app, &ctx);
    let result = app
        .multi_search
        .lead
        .batch
        .result
        .as_ref()
        .expect("batch results");
    assert_eq!(
        result.request.lines,
        [(1, 0), (2, 1), (3, 2), (4, 3), (5, 0)]
    );
    let id = result.summary(0);
    assert_eq!(id.status, batch::Status::Ambiguous);
    assert!(id.hits.iter().any(|h| h.tab == Some(loaded_id)
        && h.scan_row == Some(0)
        && matches!(h.origin, Some(origin::Anchor::Loaded(_)))));
    assert!(
        id.hits
            .iter()
            .any(|h| h.role == Role::Id && h.origin.is_some())
    );
    let mail = result.summary(1);
    assert_eq!(mail.status, batch::Status::Found);
    assert!(mail.partial && mail.hits[0].origin.is_some());
    let local_mail = result.summary(2);
    assert_eq!(local_mail.status, batch::Status::Found);
    assert_eq!(local_mail.hits[0].tab, Some(loaded_id));
    assert_eq!(result.summary(3).status, batch::Status::Unchecked);
    assert_eq!(app.tabs.last().unwrap().table.edits, edits);
    assert_eq!(origin::SourceVersion::read(&native).unwrap(), version);
}

#[test]
fn loaded_batch_id_jump_checks_literal_id_after_reorder_and_rejects_changed_or_duplicate_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("batch-ids.csv");
    std::fs::write(&path, "lead_id,city\nplaceholder,Bonn\nABC,Berlin\n").unwrap();
    let before = std::fs::read(&path).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(path.clone());
    let idx = app.active_tab;
    app.tabs[idx]
        .table
        .set(0, 0, dbmaster::data::CellValue::String(" ABC ".into()));
    let ctx = egui::Context::default();
    let target = loaded::Target::from_tab(&app.tabs[idx], &mapping::Mappings::default());
    let selected = BTreeSet::from([SourceKey::Loaded(app.tabs[idx].id.0)]);
    app.multi_search.lead.batch.draft = "ABC\n ABC ".into();
    app.multi_search
        .lead
        .start_batch_request(
            Vec::<PathBuf>::new(),
            vec![target],
            FieldScope::default(),
            selected,
            &app.tabs,
            ctx.clone(),
        )
        .unwrap();
    wait_lead(&mut app, &ctx);
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    let bare = result.summary(0);
    let padded = result.summary(1);
    assert_eq!(bare.status, batch::Status::Found);
    assert_eq!(padded.status, batch::Status::Found);
    assert_eq!(bare.hits[0].value, "ABC");
    assert_eq!(padded.hits[0].value, " ABC ");
    assert_ne!(bare.hits[0].scan_row, padded.hits[0].scan_row);
    let hit = padded.hits[0].clone();
    assert!(matches!(hit.origin, Some(origin::Anchor::Loaded(_))));

    let tab = &mut app.tabs[idx];
    tab.table
        .sort_rows_by_columns(&[(1, true)], dbmaster::data::TextOrder::Letters);
    tab.filter_dirty = true;
    assert_eq!(tab.table.get(1, 0).unwrap().to_string(), " ABC ");
    app.begin_lead_origin(hit.clone());
    app.poll_lead_origin(&ctx);
    assert_eq!(app.tabs[idx].table_state.selected_cell, Some((1, 0)));

    let duplicate = app.tabs[idx].table.rows[1].clone();
    assert_eq!(duplicate[0].to_string(), " ABC ");
    app.tabs[idx].table.rows.push(duplicate);
    app.begin_lead_origin(hit.clone());
    app.poll_lead_origin(&ctx);
    assert!(
        app.multi_search
            .lead
            .origin_error
            .as_deref()
            .is_some_and(|e| e.contains("Identical"))
    );
    app.tabs[idx].table.rows.pop();
    app.tabs[idx]
        .table
        .set(1, 1, dbmaster::data::CellValue::String("Kiel".into()));
    app.begin_lead_origin(hit);
    app.poll_lead_origin(&ctx);
    assert!(
        app.multi_search
            .lead
            .origin_error
            .as_deref()
            .is_some_and(|e| e.contains("changed"))
    );
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[test]
fn loaded_name_batches_keep_clickable_proofs_across_two_sources() {
    use egui::accesskit::{Action, ActionRequest, NodeId, TreeId};

    let dir = tempfile::tempdir().unwrap();
    let paths = [dir.path().join("north.csv"), dir.path().join("south.csv")];
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    for (path, city) in paths.iter().zip(["Bonn", "Kiel"]) {
        std::fs::write(
            path,
            format!("company_name,full_name,city\nMartha,Petra Mueller,{city}\n"),
        )
        .unwrap();
        app.load_file(path.clone());
    }
    let before = paths.each_ref().map(|p| std::fs::read(p).unwrap());
    // The person hit in the second tab comes from an unsaved cell.
    app.tabs[1]
        .table
        .set(0, 1, dbmaster::data::CellValue::String("Petra Müller".into()));
    let edited_id = app.tabs[1].id.0;
    app.multi_search
        .lead
        .opened_preference
        .extend(app.tabs.iter().map(|tab| tab.id.0));
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let frame = |app: &mut OctaApp, events: Vec<egui::Event>| {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 980.0),
                )),
                events,
                ..Default::default()
            },
            |ui| app.render_lead_lookup(ui),
        );
        out.textures_delta.clear();
        out
    };
    let request = |target_node: NodeId| {
        egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node,
            data: None,
        })
    };
    let node = |out: &egui::FullOutput, texts: &[&str]| {
        out.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(id, item)| {
                (item.supports_action(Action::Click)
                    && item
                        .label()
                        .is_some_and(|label| texts.iter().any(|text| label.starts_with(text))))
                .then_some(*id)
            })
            .expect("clickable control")
    };

    let contains_context = |out: &egui::FullOutput, value: &str| {
        out.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| {
                node.label().or(node.value()).is_some_and(|label| {
                    label
                        .rsplit_once(": ")
                        .is_some_and(|(_, text)| text == value)
                })
            })
    };

    for (mode, draft, field, role) in [
        (
            batch::Mode::Company,
            "Marhta",
            "company_name",
            Role::Company,
        ),
        (
            batch::Mode::Person,
            "Petar Muller",
            "full_name",
            Role::Person,
        ),
    ] {
        app.open_lead_batch(&ctx);
        let targets = app
            .tabs
            .iter()
            .map(|tab| loaded::Target::from_tab(tab, &mapping::Mappings::default()))
            .collect();
        let selected = app
            .tabs
            .iter()
            .map(|tab| SourceKey::Loaded(tab.id.0))
            .collect();
        app.multi_search.lead.batch.mode = mode;
        app.multi_search.lead.batch.draft = draft.into();
        app.multi_search
            .lead
            .start_batch_request(
                Vec::<PathBuf>::new(),
                targets,
                FieldScope::default(),
                selected,
                &app.tabs,
                ctx.clone(),
            )
            .unwrap();
        wait_lead(&mut app, &ctx);
        let result = app.multi_search.lead.batch.result.as_ref().unwrap();
        let found = result.summary(0);
        assert_eq!(found.status, batch::Status::Ambiguous);
        assert_eq!(found.hits.len(), 2);
        let expected: BTreeSet<_> = found.hits.iter().filter_map(|hit| hit.tab).collect();
        if role == Role::Person {
            assert_eq!(found.hits[0].tab, Some(edited_id));
            assert_eq!(found.hits[0].value, "Petra Müller");
        }
        assert_ne!(found.hits[0].path, found.hits[1].path);
        for hit in found.hits {
            assert_eq!(hit.role, role);
            assert_eq!(hit.column, field);
            assert!(hit.distance > 0);
            assert!(evidence_label(hit, false).contains("character edits"));
            assert!(matches!(hit.origin, Some(origin::Anchor::Loaded(_))));
        }
        let line = format!("1: {draft}");
        frame(&mut app, vec![]);
        let form = frame(&mut app, vec![]);
        frame(&mut app, vec![request(node(&form, &[&line]))]);
        let form = frame(&mut app, vec![]);
        assert!(
            contains_context(&form, "Martha"),
            "verified company is rendered"
        );
        assert!(
            contains_context(&form, "Bonn"),
            "first verified city is rendered"
        );
        assert!(
            contains_context(&form, "Kiel"),
            "second verified city is rendered"
        );
        // An AccessKit update lists nodes by ID, not by visual result rank.
        // Click both proof buttons and check that each lands on a distinct source.
        let buttons = form
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .filter_map(|(id, item)| {
                (item.supports_action(Action::Click)
                    && matches!(item.label(), Some("Original row" | "Originalzeile")))
                .then_some(id)
            })
            .collect::<Vec<_>>();
        assert_eq!(buttons.len(), 2);
        let mut opened = BTreeSet::new();
        for button in buttons {
            for tab in &mut app.tabs {
                tab.table_state.selected_cell = None;
            }
            frame(&mut app, vec![request(button)]);
            assert!(app.multi_search.lead.origin_error.is_none());
            assert_eq!(
                app.tabs[app.active_tab].table_state.selected_cell,
                Some((0, usize::from(role == Role::Person)))
            );
            assert!(
                opened.insert(app.tabs[app.active_tab].id.0),
                "both buttons opened the same source"
            );
        }
        assert_eq!(opened, expected);
    }

    // A changed non-search cell invalidates the displayed context; neither
    // the old nor the new value is a witness for the prior result.
    app.tabs[1]
        .table
        .set(0, 2, dbmaster::data::CellValue::String("Lübeck".into()));
    let form = frame(&mut app, vec![]);
    assert!(
        contains_context(&form, "Bonn"),
        "unaltered source retains its context"
    );
    assert!(
        !contains_context(&form, "Kiel"),
        "old city survived an edit"
    );
    assert!(
        !contains_context(&form, "Lübeck"),
        "new city was presented as old evidence"
    );
    app.tabs[0].table.columns[2].name = "old_city".into();
    let form = frame(&mut app, vec![]);
    assert!(
        !contains_context(&form, "Bonn"),
        "renamed field kept its old label"
    );
    assert!(
        contains_context(&form, "Martha"),
        "unaffected company remains visible"
    );
    assert_eq!(paths.each_ref().map(|p| std::fs::read(p).unwrap()), before);
}

#[test]
fn lead_batch_withdraws_loaded_matches_when_the_tab_changes_before_delivery() {
    use dbmaster::data::{CellValue, ColumnInfo};
    let mut tab = crate::app::state::TabState::new(Default::default());
    tab.table.columns.push(ColumnInfo {
        name: "id".into(),
        data_type: "Int64".into(),
    });
    tab.table.rows.push(vec![CellValue::Int(7)]);
    let id = tab.id.0;
    let req = Arc::new(batch::Request::parse("7").unwrap());
    let target = loaded::Target::from_tab(&tab, &mapping::Mappings::default());
    let mut lane = target.batch_lane(&req, std::slice::from_ref(&tab));
    lane.add(
        0,
        Hit {
            path: PathBuf::new(),
            table: "Before".into(),
            column: "id".into(),
            value: "7".into(),
            role: Role::Id,
            distance: 0,
            quality: 10_000,
            alias_match: false,
            tab: Some(id),
            scan_row: Some(0),
            origin: None,
            context: RowContext::default(),
            namespace: None,
            rule_mask: 0,
        },
    );
    let mut panel = batch_panel::Panel::default();
    panel.result = Some(batch::ResultSet {
        request: req,
        lanes: vec![lane],
    });
    panel.targets = vec![target];
    panel.needs_validation = true;
    tab.table.set(0, 0, CellValue::Int(8));
    panel.validate(&[tab]);
    let row = panel.result.as_ref().unwrap().summary(0);
    assert!(row.partial && row.hits.is_empty());
    assert_eq!(row.status, batch::Status::Unchecked);
}

#[test]
fn fuzzy_batch_company_and_person_apply_typed_scope_and_sort_witnesses() {
    use dbmaster::data::{CellValue, ColumnInfo};
    let (_dir, native, _) = fixture();
    let version = origin::SourceVersion::read(&native).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_table(native.clone(), "deep".into(), Some("DuckDB"));
    let mut loaded = crate::app::state::TabState::new(Default::default());
    loaded.table.columns = ["id", "company_name", "full_name"]
        .map(|name| ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        })
        .to_vec();
    let cell = |text: &str| CellValue::String(text.into());
    loaded.table.rows = vec![
        vec![cell("Marhta"), cell("Not used"), cell("Müller")],
        vec![cell("002"), cell("Marthe"), cell("Mula")],
    ];
    loaded.table.set(0, 1, cell("MARHTA"));
    let id = loaded.id.0;
    let edits = loaded.table.edits.clone();
    app.tabs.push(loaded);
    let ctx = egui::Context::default();
    app.open_lead_batch(&ctx);
    let run = |app: &mut OctaApp, mode, text: &str| {
        let lead = &mut app.multi_search.lead;
        lead.batch.mode = mode;
        lead.batch.draft = text.into();
        let wanted =
            loaded::Target::from_tab(app.tabs.last().unwrap(), &lead.field_editor.mappings);
        let scope = BTreeSet::from([SourceKey::Native(native.clone()), SourceKey::Loaded(id)]);
        lead.start_batch_request(
            vec![native.clone()],
            vec![wanted],
            FieldScope::default(),
            scope,
            &app.tabs,
            ctx.clone(),
        )
        .unwrap();
        wait_lead(app, &ctx);
        assert!(
            app.multi_search.lead.failure.is_none(),
            "fuzzy batch did not deliver"
        );
    };
    run(
        &mut app,
        batch::Mode::Company,
        "Marhta\nMárhta!\n???\nxxzzb",
    );
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    assert_eq!(result.request.mode, batch::Mode::Company);
    let first = result.summary(0);
    assert!(!first.partial);
    assert_eq!(first.status, batch::Status::Ambiguous);
    assert_eq!(first.hits[0].role, Role::Company);
    assert_eq!(first.hits[0].distance, 0);
    assert_eq!(first.hits[0].tab, Some(id));
    assert_eq!(first.hits[1].distance, 1);
    assert!(matches!(
        first.hits[1].origin,
        Some(origin::Anchor::Native { .. })
    ));
    assert_eq!(result.summary(1).hits[0].value, first.hits[0].value);
    assert_eq!(result.summary(2).status, batch::Status::Unchecked);
    assert_eq!(result.summary(3).status, batch::Status::Missing);

    run(&mut app, batch::Mode::Person, "Muler\nMarhta");
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    let one = result.summary(0);
    assert!(one.partial, "the native file has no eligible person field");
    assert_eq!(one.hits[0].role, Role::Person);
    assert_eq!(one.hits[0].value, "Müller");
    assert_eq!(one.hits[0].distance, 1);
    assert_eq!(result.summary(1).status, batch::Status::Unchecked);
    assert_eq!(app.tabs.last().unwrap().table.edits, edits);
    assert_eq!(origin::SourceVersion::read(&native).unwrap(), version);
}

#[test]
fn fuzzy_batch_mode_keeps_exact_limits_and_scope_separate() {
    let repeated = vec!["Martha"; fuzzy_batch::MAX_TERMS + 1].join("\n");
    assert!(batch::Request::in_mode(&repeated, batch::Mode::Company).is_err());
    let exact = batch::Request::in_mode(&repeated, batch::Mode::Exact).unwrap();
    assert_eq!(exact.lines.len(), fuzzy_batch::MAX_TERMS + 1);
    let case = batch::Request::in_mode("001\n1", batch::Mode::Exact).unwrap();
    assert_eq!(case.entries, ["001", "1"]);
    assert_eq!(case.phase(), Phase::Exact);
    let person = batch::Request::in_mode("Marta", batch::Mode::Person).unwrap();
    assert_eq!(person.phase(), Phase::Similar);
    assert!(person.projection().accepts(Phase::Similar, Role::Person));
    assert!(!person.projection().accepts(Phase::Similar, Role::Company));
    assert!(!person.projection().accepts(Phase::Exact, Role::Id));
}

#[test]
fn fuzzy_batch_retains_proven_row_ambiguity_after_ranking() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fuzzy_shadowed.duckdb");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE leads(rowid BIGINT, company_name VARCHAR, firma VARCHAR);
         INSERT INTO leads VALUES (1, 'Acme', 'Acme'), (2, 'Acne', NULL);",
    )
    .unwrap();
    drop(conn);
    let req = Arc::new(batch::Request::in_mode("Acme", batch::Mode::Company).unwrap());
    let plan = fuzzy_batch::Plan::build(&req.entries).unwrap();
    let search = batch::ColumnSearch {
        request: &req,
        fuzzy: Some(&plan),
    };
    let lanes = batch::native_planned(
        vec![path],
        &search,
        &Control::default(),
        &FieldScope::default(),
        &mapping::Mappings::default(),
    );
    let result = batch::ResultSet {
        request: req,
        lanes,
    };
    let summary = result.summary(0);
    assert!(!summary.partial);
    assert_eq!(summary.status, batch::Status::Ambiguous);
    assert_eq!(summary.hits[0].value, "Acme");
    assert!(
        summary
            .hits
            .iter()
            .any(|h| h.value == "Acne" && h.distance == 1)
    );
    assert!(summary.hits.iter().all(|h| h.origin.is_none()));
}

#[test]
fn fuzzy_batch_mode_selection_works_with_keyboard_and_keeps_draft() {
    use egui::accesskit::{Action, ActionRequest, NodeId, TreeId};
    for wanted in [batch::Mode::Company, batch::Mode::Mixed] {
        let mut panel = batch_panel::Panel::default();
        panel.draft = "Mártha".into();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let frame = |panel: &mut batch_panel::Panel, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(850.0, 620.0),
                )),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                panel.render(ui, false, false, None, false, &[]);
            });
            out.textures_delta.clear();
            out
        };
        let node = |out: &egui::FullOutput, text: &str| {
            out.platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .find_map(|(id, item)| {
                    (item.label().or(item.value()) == Some(text) && item.supports_action(Action::Focus))
                        .then_some(*id)
                })
                .unwrap_or_else(|| panic!("no focusable mode: {text}"))
        };
        let focus = |id: NodeId| {
            egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Focus,
                target_tree: TreeId::ROOT,
                target_node: id,
                data: None,
            })
        };
        let enter = |pressed| egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut panel, vec![]);
        let form = frame(&mut panel, vec![]);
        let combo = node(&form, &dbmaster::i18n::t(batch::Mode::Exact.key()));
        let nodes = &form
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes;
        let mode_label = dbmaster::i18n::t("multi_search.mode");
        assert!(nodes.iter().any(|(id, item)| {
            *id == combo
                && item.labelled_by().iter().any(|label_id| {
                    nodes.iter().any(|(id, node)| {
                        id == label_id && node.label().or(node.value()) == Some(mode_label.as_str())
                    })
                })
        }));
        frame(&mut panel, vec![focus(combo)]);
        frame(&mut panel, vec![enter(true)]);
        let popup = frame(&mut panel, vec![enter(false)]);
        let destination = node(&popup, &dbmaster::i18n::t(wanted.key()));
        frame(&mut panel, vec![focus(destination)]);
        frame(&mut panel, vec![enter(true)]);
        assert_eq!(panel.mode, wanted);
        assert_eq!(panel.draft, "Mártha");
    }
}

#[test]
fn lead_review_keyboard_opens_detached_redacted_snapshot() {
    use egui::{Event, Key, Modifiers, RawInput};
    use dbmaster::data::CellValue;

    let (_dir, native, _) = fixture();
    let version = origin::SourceVersion::read(&native).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_table(native.clone(), "deep".into(), Some("DuckDB"));
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.open_lead_batch(&ctx);
    let frame = |app: &mut OctaApp, events: Vec<Event>| {
        let input = RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 900.0),
            )),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| app.render_lead_lookup(ui));
        out.textures_delta.clear();
        out
    };
    let enter = |modifiers| Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    frame(&mut app, vec![]);
    frame(
        &mut app,
        vec![Event::Paste("00077\nprivate-missing-term".into())],
    );
    frame(&mut app, vec![enter(Modifiers::COMMAND)]);
    wait_lead(&mut app, &ctx);
    assert_eq!(
        app.multi_search
            .lead
            .batch
            .result
            .as_ref()
            .unwrap()
            .summary(0)
            .status,
        batch::Status::Found,
    );
    let tab_count = app.tabs.len();
    app.open_lead_review(&ctx);
    let preview = frame(&mut app, vec![]);
    assert_eq!(
        app.tabs.len(),
        tab_count,
        "opening controls must not create a report"
    );
    let label = dbmaster::i18n::t("lead_review.preview");
    let focus = preview
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .focus;
    assert!(preview.platform_output.accesskit_update.as_ref().unwrap().nodes.iter().any(
        |(id, item)| *id == focus && item.label().or(item.value()) == Some(label.as_str())
    ), "the safe preview action takes focus");
    frame(&mut app, vec![enter(Modifiers::NONE)]);
    assert_eq!(app.tabs.len(), tab_count + 1);
    let tab = &app.tabs[app.active_tab];
    assert!(tab.table.source_path.is_none());
    assert!(tab.table.formulas.is_empty());
    assert!(!app.tab_is_auto_saveable(app.active_tab));
    assert!(
        app.result_tab_file_name(app.active_tab)
            .unwrap()
            .ends_with(".xlsx")
    );
    assert_eq!(
        tab.custom_tab_label.as_deref(),
        Some(dbmaster::i18n::t("lead_review.tab_redacted").as_str())
    );
    assert!(
        app.multi_search
            .lead
            .excluded
            .contains(&SourceKey::Loaded(tab.id.0))
    );
    assert!(tab.table.rows.len() > 2);
    assert!(!tab.table.rows.iter().flatten().any(|cell| matches!(cell, CellValue::String(value)
        if value.contains("00077") || value.contains("private-missing-term") || value.contains("crm.duckdb"))));

    // Select the missing input in the real batch panel, then explicitly
    // request the smaller detached tab. The normal preview above was full.
    let key_release = Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let focus_named = |out: &egui::FullOutput, key: &str| {
        use egui::accesskit::{Action, ActionRequest, TreeId};
        let caption = dbmaster::i18n::t(key);
        let id = out.platform_output.accesskit_update.as_ref().unwrap().nodes.iter()
            .find_map(|(id, item)| (item.label() == Some(&caption)
                && item.supports_action(Action::Focus)).then_some(*id))
            .unwrap_or_else(|| panic!("missing focusable control: {caption}"));
        Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
        })
    };
    let form = frame(&mut app, vec![key_release.clone()]);
    frame(&mut app, vec![focus_named(&form, "lead_batch.status_missing")]);
    frame(&mut app, vec![enter(Modifiers::NONE)]);
    frame(&mut app, vec![key_release]);
    app.open_lead_review(&ctx);
    let form = frame(&mut app, vec![]);
    frame(&mut app, vec![focus_named(&form, "lead_review.preview_filtered")]);
    frame(&mut app, vec![enter(Modifiers::NONE)]);
    assert_eq!(app.tabs.len(), tab_count + 2);
    let tab = &app.tabs[app.active_tab];
    let kind = tab.table.columns.iter().position(|col| col.name == "kind").unwrap();
    let line = tab.table.columns.iter().position(|col| col.name == "input_line").unwrap();
    let input = tab.table.columns.iter().position(|col| col.name == "input").unwrap();
    let inputs: Vec<_> = tab.table.rows.iter().filter(|row| row[kind] == CellValue::String("input".into())).collect();
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[0][line], CellValue::Int(2));
    assert_eq!(inputs[0][input], CellValue::Null);
    assert!(!tab.table.rows.iter().any(|row| row[kind] == CellValue::String("witness".into())));
    assert!(tab.parse_error_banner.as_deref().is_some_and(|text| text.contains("1/2")));
    assert!(tab.table.source_path.is_none() && !app.tab_is_auto_saveable(app.active_tab));
    assert_eq!(origin::SourceVersion::read(&native).unwrap(), version);
}

pub(super) fn park_delimited_fixture(
    app: &mut OctaApp,
    path: &std::path::Path,
    records: usize,
) -> u64 {
    app.load_file(path.to_owned());
    let tab = &mut app.tabs[app.active_tab];
    assert!(tab.table.row_count() >= records);
    tab.table.total_rows = Some(records);
    tab.table.rows.truncate(1);
    tab.bg_can_load_more = true;
    tab.id.0
}

fn start_delimited_batch(app: &mut OctaApp, ctx: &egui::Context, ids: &str, mode: batch::Mode) {
    app.open_lead_batch(ctx);
    let mut selected = BTreeSet::new();
    let mut targets = Vec::new();
    for tab in &app.tabs {
        if tab
            .table
            .format_name
            .as_deref()
            .is_none_or(|f| f != "CSV" && f != "TSV")
        {
            continue;
        }
        selected.insert(SourceKey::Loaded(tab.id.0));
        targets.push(loaded::Target::from_tab(
            tab,
            &app.multi_search.lead.field_editor.mappings,
        ));
    }
    app.multi_search.lead.batch.draft = ids.into();
    app.multi_search.lead.batch.mode = mode;
    app.multi_search
        .lead
        .start_batch_request(
            Vec::new(),
            targets,
            FieldScope::default(),
            selected,
            &app.tabs,
            ctx.clone(),
        )
        .unwrap();
}

#[test]
fn single_to_batch_prefill_preserves_exact_input_and_never_guesses_or_replaces() {
    let mut lead = LeadLookup::default();
    let mut query = "Weiss".into();
    lead.enter_batch_form(&mut query, true);
    assert!(
        lead.batch.draft.is_empty(),
        "untyped names must not be guessed"
    );

    lead.batch_mode = false;
    lead.scope.target = Some(details::Facet::Person);
    lead.scope.criteria.city = "Bonn".into();
    let constrained = lead.scope.clone();
    lead.enter_batch_form(&mut query, true);
    assert!(
        lead.batch.draft.is_empty(),
        "would drop a same-row predicate"
    );
    assert_eq!(lead.scope, constrained);

    lead.batch_mode = false;
    lead.scope = FieldScope::default();
    query = "  001  ".into();
    lead.enter_batch_form(&mut query, true);
    assert_eq!(lead.batch.draft, "  001  ");
    assert_eq!(lead.batch.mode, batch::Mode::Exact);
    lead.batch_mode = false;
    lead.scope.target = Some(details::Facet::Person);
    query = "Weiss".into();
    lead.enter_batch_form(&mut query, true);
    assert_eq!(lead.batch.draft, "  001  ");
    assert_eq!(lead.batch.mode, batch::Mode::Exact);
    assert_eq!(query, "Weiss");

    lead.batch = batch_panel::Panel::default();
    lead.batch_mode = false;
    lead.enter_batch_form(&mut query, false);
    assert!(
        lead.batch.draft.is_empty(),
        "opening globally is not a transfer"
    );

    lead.batch_mode = false;
    lead.enter_batch_form(&mut query, true);
    assert_eq!(lead.batch.draft, "Weiss");
    assert_eq!(lead.batch.mode, batch::Mode::Person);
}

#[test]
fn single_to_batch_keyboard_keeps_sources_and_finds_unranked_spelling() {
    use egui::accesskit::{Action, ActionRequest, Role as AccessRole, TreeId};

    let dir = tempfile::tempdir().unwrap();
    let primary = dir.path().join("primary.duckdb");
    let excluded = dir.path().join("excluded.duckdb");
    Connection::open(&primary)
        .unwrap()
        .execute_batch(
            "CREATE TABLE leads(company_name VARCHAR); INSERT INTO leads VALUES ('Groß');
         CREATE TABLE outside(company_name VARCHAR); INSERT INTO outside VALUES ('Gross');",
        )
        .unwrap();
    Connection::open(&excluded)
        .unwrap()
        .execute_batch(
            "CREATE TABLE leads(company_name VARCHAR); INSERT INTO leads VALUES ('Gross');",
        )
        .unwrap();
    let primary = primary.canonicalize().unwrap();
    let excluded = excluded.canonicalize().unwrap();
    let files = [&primary, &excluded].map(|p| std::fs::read(p).unwrap());
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_table(primary.clone(), "leads".into(), Some("DuckDB"));
    app.load_table(excluded.clone(), "leads".into(), Some("DuckDB"));
    app.multi_search.visible = true;
    app.multi_search.query = "Gross".into();
    let lead = &mut app.multi_search.lead;
    lead.enabled = true;
    lead.scope = FieldScope {
        schema: "main".into(),
        table: "leads".into(),
        column: "company_name".into(),
        target: Some(details::Facet::Company),
        ..Default::default()
    };
    let scope = lead.scope.clone();
    lead.excluded.insert(SourceKey::Native(excluded.clone()));

    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let frame = |app: &mut OctaApp, events: Vec<egui::Event>| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 980.0),
                )),
                events,
                ..Default::default()
            },
            |ui| app.render_lead_lookup(ui),
        );
        output.textures_delta.clear();
        output.platform_output.accesskit_update.unwrap()
    };
    let key = |pressed, modifiers| egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    };
    let initial = frame(&mut app, vec![]);
    let caption = dbmaster::i18n::t("lead_batch.mode");
    let button = initial
        .nodes
        .iter()
        .find(|(_, node)| {
            node.label() == Some(caption.as_str()) && node.supports_action(Action::Focus)
        })
        .expect("batch switch")
        .0;
    let focussed = frame(
        &mut app,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: button,
            data: None,
        })],
    );
    assert_eq!(focussed.focus, button);
    let form = frame(
        &mut app,
        vec![
            key(true, egui::Modifiers::NONE),
            key(false, egui::Modifiers::NONE),
        ],
    );
    let lead = &app.multi_search.lead;
    assert!(
        lead.batch_mode && lead.rx.is_none(),
        "transfer never runs automatically"
    );
    assert_eq!(lead.batch.mode, batch::Mode::Company);
    assert_eq!(lead.batch.draft, "Gross");
    assert_eq!(lead.scope, scope);
    assert!(lead.excluded.contains(&SourceKey::Native(excluded.clone())));
    let (input, _) = form
        .nodes
        .iter()
        .find(|(_, node)| {
            node.role() == AccessRole::MultilineTextInput && node.value() == Some("Gross")
        })
        .expect("prefilled text box");
    assert_eq!(form.focus, *input);

    frame(
        &mut app,
        vec![
            key(true, egui::Modifiers::COMMAND),
            key(false, egui::Modifiers::COMMAND),
        ],
    );
    wait_lead(&mut app, &ctx);
    let lead = &app.multi_search.lead;
    assert_eq!(
        lead.batch.submitted_sources,
        BTreeSet::from([SourceKey::Native(primary.clone())])
    );
    let summary = lead.batch.result.as_ref().unwrap().summary(0);
    assert!(summary.hits.is_empty());
    assert!(!summary.partial);
    let variant = summary.orthographic_spelling.unwrap();
    assert_eq!(variant.raw, "Groß");
    assert_eq!(variant.hit.path, primary);
    assert!(variant.hit.table.contains("leads"));
    assert!(variant.hit.origin.is_some());
    assert_eq!(
        [&primary, &excluded].map(|p| std::fs::read(p).unwrap()),
        files
    );
}

#[test]
fn file_only_sharp_s_spelling_survives_projection_and_keeps_source() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pipeline.csv");
    std::fs::write(&path, "company_name,city\nOther,Bonn\nFußweg,Berlin\n").unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let ctx = egui::Context::default();
    let id = park_delimited_fixture(&mut app, &path, 2);
    start_delimited_batch(&mut app, &ctx, "Fussweg", batch::Mode::Company);
    wait_lead(&mut app, &ctx);
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    let summary = result.summary(0);
    assert!(!summary.partial);
    assert_eq!(summary.status, batch::Status::Unresolved);
    assert!(summary.hits.is_empty());
    let alt = summary.orthographic_spelling.unwrap();
    assert_eq!(alt.raw, "Fußweg");
    assert_eq!((alt.hit.tab, alt.hit.scan_row), (Some(id), Some(1)));
    #[cfg(unix)]
    {
        let Some(origin::Anchor::Delimited(bookmark)) = &alt.hit.origin else {
            panic!("missing original file row");
        };
        let row = bookmark
            .read_checked(&Control::default(), &alt.hit.column)
            .unwrap();
        assert_eq!(row.table.get(0, row.column).unwrap().to_string(), "Fußweg");
    }
}

#[test]
fn file_only_lead_batches_finish_without_a_ui_feed() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("pipeline.csv");
    let original = "id,company_name\ndecoy,Other\n00-1,Martha Corp\n";
    std::fs::write(&file, original).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let id = park_delimited_fixture(&mut app, &file, 2);
    let ctx = egui::Context::default();
    for (mode, draft, role, value, distance) in [
        (batch::Mode::Exact, "00-1", Role::Id, "00-1", 0),
        (
            batch::Mode::Company,
            "Marhta Corp",
            Role::Company,
            "Martha Corp",
            1,
        ),
    ] {
        start_delimited_batch(&mut app, &ctx, draft, mode);
        let lead = &app.multi_search.lead;
        // Do not call poll(), pump() or render a frame. The first message
        // must be the completed search, not a request for an empty feed.
        let event = lead
            .rx
            .as_ref()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .expect("file-only batch needs no UI activity");
        let Event::Batch(result, _) = event else {
            panic!("file-only batch unexpectedly requested a UI feed");
        };
        let summary = result.summary(0);
        assert!(lead.producer.is_none() && lead.batch.feeding.is_none());
        assert_eq!(summary.status, batch::Status::Found);
        assert!(!summary.partial);
        let [hit] = summary.hits.as_slice() else {
            panic!("expected one original row");
        };
        assert_eq!(
            (
                hit.tab,
                hit.scan_row,
                hit.role,
                hit.value.as_str(),
                hit.distance
            ),
            (Some(id), Some(1), role, value, distance)
        );
        #[cfg(unix)]
        {
            let Some(origin::Anchor::Delimited(bookmark)) = &hit.origin else {
                panic!("expected a file witness");
            };
            let record = bookmark
                .read_checked(&Control::default(), &hit.column)
                .unwrap();
            assert_eq!(
                record.table.get(0, record.column).unwrap().to_string(),
                value
            );
        }
    }
    // Mixing a file with an edited table still uses both paths. The
    // edited CSV must not be re-read instead of using its loaded values.
    let csv_tab = app.tabs.iter_mut().find(|tab| tab.id.0 == id).unwrap();
    csv_tab
        .table
        .set(0, 0, dbmaster::data::CellValue::String("edited-01".into()));
    let tsv = dir.path().join("mirror.tsv");
    let tsv_content = "id\tcompany_name\ndecoy\tOther\n00-1\tMartha Corp\n";
    std::fs::write(&tsv, tsv_content).unwrap();
    let tsv_id = park_delimited_fixture(&mut app, &tsv, 2);
    start_delimited_batch(&mut app, &ctx, "edited-01\n00-1", batch::Mode::Exact);
    assert!(app.multi_search.lead.producer.is_some());
    wait_lead(&mut app, &ctx);
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    for (slot, (tab, row)) in [(id, 0), (tsv_id, 1)].into_iter().enumerate() {
        let summary = result.summary(slot);
        let [hit] = summary.hits.as_slice() else {
            panic!("expected exactly one source");
        };
        assert_eq!((hit.tab, hit.scan_row), (Some(tab), Some(row)));
    }
    assert_eq!(std::fs::read_to_string(tsv).unwrap(), tsv_content);
    assert_eq!(std::fs::read_to_string(file).unwrap(), original);
}

#[test]
fn delimited_leads_batch_covers_complete_files_until_edited() {
    let dir = tempfile::tempdir().unwrap();
    let csv = dir.path().join("leads.csv");
    std::fs::write(
        &csv,
        "\u{feff}id;email;company_name;notes\r\n100;one@example.org;Other;start\r\n\"00077\";\"  Mixed@EXAMPLE.ORG  \";Martha Corp;\"a;b\r\nc\"\r\n",
    ).unwrap();
    let tsv = dir.path().join("leads.tsv");
    std::fs::write(&tsv, "id\temail\tcompany_name\tnotes\n201\ttwo@example.org\tOther\tx\n202\tthird@example.org\tDifferent\tx\n").unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let csv_id = park_delimited_fixture(&mut app, &csv, 2);
    let tsv_id = park_delimited_fixture(&mut app, &tsv, 2);
    let before = std::fs::read(&csv).unwrap();
    let ctx = egui::Context::default();
    start_delimited_batch(
        &mut app,
        &ctx,
        "00077\nmixed@example.org\n202\nmissing\n77",
        batch::Mode::Exact,
    );
    wait_lead(&mut app, &ctx);
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    for (slot, (tab_id, role)) in [
        (csv_id, Role::Id),
        (csv_id, Role::Email),
        (tsv_id, Role::Id),
    ]
    .into_iter()
    .enumerate()
    {
        let row = result.summary(slot);
        assert_eq!(row.status, batch::Status::Found);
        assert!(!row.partial);
        assert_eq!(row.hits[0].role, role);
        assert_eq!(row.hits[0].tab, Some(tab_id));
        let hit = row.hits[0];
        assert_eq!(hit.scan_row, Some(1));
        #[cfg(unix)]
        {
            let Some(origin::Anchor::Delimited(bookmark)) = &hit.origin else {
                panic!("confirmed CSV/TSV hit has no physical record");
            };
            let record = bookmark
                .read_checked(&Control::default(), &hit.column)
                .unwrap();
            let expected = ["00077", "  Mixed@EXAMPLE.ORG  ", "202"][slot];
            assert_eq!(
                record.table.get(0, record.column).unwrap().to_string(),
                expected
            );
            if tab_id == csv_id {
                assert_eq!(record.table.get(0, 3).unwrap().to_string(), "a;b\r\nc");
            }
        }
        #[cfg(not(unix))]
        assert!(hit.origin.is_none());
    }
    assert_eq!(result.summary(3).status, batch::Status::Missing);
    assert_eq!(result.summary(4).status, batch::Status::Missing);
    assert!(app.tabs.iter().all(|tab| tab.table.row_count() == 1));

    start_delimited_batch(&mut app, &ctx, "Marhta Corp", batch::Mode::Company);
    wait_lead(&mut app, &ctx);
    let batch = app
        .multi_search
        .lead
        .batch
        .result
        .as_ref()
        .unwrap()
        .summary(0);
    assert_eq!(batch.status, batch::Status::Found);
    assert_eq!(batch.hits[0].tab, Some(csv_id));
    assert_eq!(batch.hits[0].distance, 1);
    #[cfg(unix)]
    {
        let hit = batch.hits[0];
        let Some(origin::Anchor::Delimited(bookmark)) = &hit.origin else {
            panic!("similar CSV hit has no physical record");
        };
        let row = bookmark
            .read_checked(&Control::default(), &hit.column)
            .unwrap();
        assert_eq!(
            row.table.get(0, row.column).unwrap().to_string(),
            "Martha Corp"
        );
    }

    app.tabs
        .iter_mut()
        .find(|tab| tab.id.0 == csv_id)
        .unwrap()
        .table
        .set(0, 0, dbmaster::data::CellValue::String("local-edit".into()));
    start_delimited_batch(&mut app, &ctx, "00077\nlocal-edit", batch::Mode::Exact);
    wait_lead(&mut app, &ctx);
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    assert_eq!(result.summary(0).status, batch::Status::Unchecked);
    assert_eq!(result.summary(1).status, batch::Status::Found);
    assert!(result.summary(1).partial);
    assert_eq!(std::fs::read(csv).unwrap(), before);
}

#[test]
fn delimited_leads_single_filters_before_ranking_and_fences_delivery() {
    use details::Facet::{City, Company};
    let d = tempfile::tempdir().unwrap();
    let src = d.path().join("prospects.tsv");
    std::fs::write(&src, "id\temail\tcompany_name\tcity\n01\tteam@example.org\tMartha Corp\tBern\n02\tteam@example.org\tMartha Corp\tZürich\n").unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let id = park_delimited_fixture(&mut app, &src, 2);
    let ctx = egui::Context::default();
    app.multi_search.lead.scope.criteria.rule = Some(and_rule(vec![
        leaf(Company, "Marhta Corp"),
        leaf(City, "Zurich"),
    ]));
    app.multi_search.query = "team@example.org".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let snapshot = &app.multi_search.lead.snapshot;
    assert_eq!(snapshot.hits.len(), 1);
    assert_eq!(snapshot.hits[0].tab, Some(id));
    assert_eq!(snapshot.hits[0].scan_row, Some(1));
    assert_eq!(snapshot.hits[0].rule_mask, 3);
    #[cfg(unix)]
    {
        let hit = &snapshot.hits[0];
        let Some(origin::Anchor::Delimited(bookmark)) = &hit.origin else {
            panic!("single TSV hit lost its source at delivery");
        };
        let row = bookmark
            .read_checked(&Control::default(), &hit.column)
            .unwrap();
        assert_eq!(row.table.get(0, 0).unwrap().to_string(), "02");
        assert_eq!(row.table.get(0, 3).unwrap().to_string(), "Zürich");
    }
    #[cfg(not(unix))]
    assert!(snapshot.hits[0].origin.is_none());
    assert_eq!(snapshot.loaded[&id].rows, 2);
    assert!(!snapshot.loaded[&id].partial);

    // Poll the final worker event without rendering, then swap the file
    // before the separate UI-delivery validation would publish the result.
    let lead = &mut app.multi_search.lead;
    let fields = lead.scope.clone();
    let target = loaded::Target::from_tab(&app.tabs[app.active_tab], &lead.field_editor.mappings);
    lead.start_request(
        vec![],
        vec![target],
        fields,
        "team@example.org".into(),
        ctx.clone(),
    )
    .unwrap();
    let until = Instant::now() + Duration::from_secs(8);
    while lead.rx.is_some() && Instant::now() < until {
        lead.poll();
        if let Some(producer) = &mut lead.producer {
            let query =
                Query::with_details(&lead.submitted, &lead.submitted_scope.criteria).unwrap();
            producer.pump(&app.tabs, &query);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(lead.snapshot.finished && !lead.snapshot.hits.is_empty());
    assert!(lead.validate_files);
    std::fs::write(
        &src,
        "id\temail\tcompany_name\tcity\n03\tnew@example.org\tB\tC\n",
    )
    .unwrap();
    lead.validate_complete_files(&app.tabs);
    assert!(lead.snapshot.hits.is_empty());
    assert!(lead.snapshot.loaded[&id].changed);
    assert!(lead.snapshot.loaded[&id].partial);
}

#[test]
fn delimited_leads_ragged_tail_not_confirmed_as_absent() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("ragged.csv");
    std::fs::write(&file, "id,email\n1,a@example.org\n0002,b@example.org\n4\n").unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let _ = park_delimited_fixture(&mut app, &file, 3);
    let ctx = egui::Context::default();
    start_delimited_batch(&mut app, &ctx, "0002\nmissing", batch::Mode::Exact);
    wait_lead(&mut app, &ctx);
    let batch = app.multi_search.lead.batch.result.as_ref().unwrap();
    for slot in 0..2 {
        let summary = batch.summary(slot);
        assert_eq!(summary.status, batch::Status::Unchecked);
        assert!(summary.partial && summary.hits.is_empty());
    }
}

#[test]
#[ignore = "opt-in read-only benchmark; prints counts and timings only"]
fn benchmark_real_delimited_lead_lookup() {
    bench_real_delimited(false);
}

#[test]
#[ignore = "opt-in read-only benchmark; prints counts and timings only"]
fn benchmark_real_unopened_delimited_leads() {
    bench_real_delimited(true);
}

#[cfg(unix)]
#[test]
#[ignore = "opt-in local CSV benchmark; only aggregate counts and timings"]
fn benchmark_real_spreadsheet_separator() {
    use std::{io::{BufRead, BufReader, Write}, os::unix::fs::{OpenOptionsExt, PermissionsExt}};
    let source = PathBuf::from(std::env::var_os("DBMASTER_BENCH_CSV").expect("benchmark fixture"));
    let private = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir().expect("private temporary CSV directory");
    assert_eq!(std::fs::metadata(private.path()).unwrap().permissions().mode() & 0o077, 0);
    let decorated = private.path().join("spreadsheet-export.csv");
    // Preserve the real body byte for byte, but put the BOM before the new
    // declaration if the source had one. Never rewrite the original fixture.
    let mut input = BufReader::new(std::fs::File::open(&source).expect("real CSV open"));
    if input.fill_buf().expect("CSV prefix").starts_with(b"\xef\xbb\xbf") {
        input.consume(3);
    }
    let mut output = std::fs::OpenOptions::new().create_new(true).write(true).mode(0o600)
        .open(&decorated).expect("local benchmark copy");
    assert_eq!(output.metadata().unwrap().permissions().mode() & 0o077, 0);
    output.write_all(b"\xef\xbb\xbfsep=;\r\n").expect("CSV declaration");
    std::io::copy(&mut input, &mut output).expect("local benchmark body");
    drop(output);
    for direct in [true, false] {
        let start = Instant::now();
        bench_delimited_body(&source, &decorated, direct, false);
        println!("sep_real_csv direct={direct} record_positions_equal=true total_ms={}", start.elapsed().as_millis());
    }
}

#[cfg(unix)]
#[test]
#[ignore = "opt-in local CSV benchmark; only aggregate counts and timings"]
fn benchmark_real_compressed_delimited_leads() {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let source = PathBuf::from(std::env::var_os("DBMASTER_BENCH_CSV").expect("benchmark fixture"));
    let private = tempfile::Builder::new().permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir().expect("private temporary compressed directory");
    for (name, gzip) in [("leads.csv.gz", true), ("leads.csv.zst", false)] {
        let dest = private.path().join(name);
        let mut input = std::fs::File::open(&source).expect("real CSV open");
        let output = std::fs::OpenOptions::new().create_new(true).write(true).mode(0o600)
            .open(&dest).expect("compressed benchmark copy");
        if gzip {
            let mut writer = flate2::write::GzEncoder::new(output, flate2::Compression::fast());
            std::io::copy(&mut input, &mut writer).expect("compress CSV");
            writer.finish().expect("gzip finish");
        } else {
            let mut writer = zstd::stream::write::Encoder::new(output, 1).unwrap();
            std::io::copy(&mut input, &mut writer).expect("compress CSV");
            writer.finish().expect("zstd finish");
        }
        let start = Instant::now();
        bench_delimited_body(&source, &dest, true, false);
        println!("compressed_real_csv codec={} record_positions_equal=true total_ms={}",
            if gzip { "gzip" } else { "zstd" }, start.elapsed().as_millis());
    }
}

#[cfg(unix)]
#[test]
#[ignore = "opt-in local UTF-16 CSV benchmark; only aggregate counts and timings"]
fn benchmark_real_utf16_delimited_leads() {
    use std::{io::{BufRead, BufReader, BufWriter, Write}, os::unix::fs::{OpenOptionsExt, PermissionsExt}};
    let source = PathBuf::from(std::env::var_os("DBMASTER_BENCH_CSV").expect("benchmark fixture"));
    let private = tempfile::Builder::new().permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir().expect("private temporary CSV directory");
    let dest = private.path().join("excel.csv");
    let mut input = BufReader::new(std::fs::File::open(&source).expect("real CSV open"));
    let mut output = BufWriter::new(std::fs::OpenOptions::new().create_new(true).write(true).mode(0o600)
        .open(&dest).expect("UTF-16 benchmark copy"));
    output.write_all(&[0xff, 0xfe]).unwrap();
    let mut line = String::new();
    let mut bytes = Vec::new();
    let mut first = true;
    while input.read_line(&mut line).unwrap() > 0 {
        bytes.clear();
        let text = if first { line.strip_prefix('\u{feff}').unwrap_or(&line) } else { &line };
        bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        output.write_all(&bytes).unwrap();
        first = false;
        line.clear();
    }
    output.flush().unwrap();
    drop(output);
    let start = Instant::now();
    bench_delimited_body(&source, &dest, true, false);
    println!("utf16_real_csv encoding=le record_positions_equal=true total_ms={}", start.elapsed().as_millis());
}

fn bench_real_delimited(direct: bool) {
    let path = PathBuf::from(std::env::var_os("DBMASTER_BENCH_CSV").expect("benchmark fixture"));
    bench_delimited_body(&path, &path, direct, true);
}

fn bench_delimited_body(reference_path: &Path, path: &Path, direct: bool, compare_qsv: bool) {
    use dbmaster::formats::{FormatReader, InitialLoadRowsGuard, csv_reader::CsvReader};
    use std::collections::VecDeque;
    let expected_rows = 114_196;
    let delimiter = b';';
    let index = 0;
    let reference = || {
        csv::ReaderBuilder::new()
            .delimiter(delimiter)
            .from_path(reference_path)
            .ok()
            .expect("benchmark CSV open")
    };
    let mut recent = VecDeque::new();
    let mut rows = 0;
    for row in reference().records() {
        let row = row.ok().expect("reference record");
        rows += 1;
        let value = row.get(index).unwrap();
        if !value.trim().is_empty() && value.len() <= 256 && !value.contains(['\n', '\r']) {
            if let Some(i) = recent.iter().position(|old| old == value) {
                recent.remove(i);
            }
            recent.push_back(value.to_owned());
            if recent.len() > 32 {
                recent.pop_front();
            }
        }
    }
    assert_eq!((rows, recent.len()), (expected_rows, 32));
    let mut ordinals: BTreeMap<_, Vec<_>> = recent
        .iter()
        .map(|value| (value.as_str(), Vec::new()))
        .collect();
    for (ordinal, row) in reference().records().enumerate() {
        let row = row.ok().expect("reference record for ordinals");
        if let Some(positions) = ordinals.get_mut(row.get(index).unwrap()) {
            positions.push(ordinal);
        }
    }

    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let prefs = tempfile::tempdir().ok().expect("isolated config");
    let mut editor = mapping::Editor::at(Some(prefs.path().join("mappings.json")));
    let rules = BTreeMap::from([("Domain".into(), mapping::Rule::Id)]);
    if direct {
        let canonical = path.canonicalize().unwrap();
        editor
            .save_test_native(mapping::TableKey::native(&canonical, "", ""), rules)
            .unwrap();
        app.multi_search.lead.add_direct_files(vec![path.to_owned()]);
        assert!(app.tabs.iter().all(|tab| tab.table.col_count() == 0));
    } else {
        let mut tab = TabState::new(Default::default());
        tab.table = {
            let _guard = InitialLoadRowsGuard::new(32);
            CsvReader
                .read_file(path)
                .ok()
                .expect("bounded initial page")
        };
        assert_eq!(tab.table.row_count(), 32);
        tab.csv_delimiter = delimiter;
        tab.bg_can_load_more = true;
        tab.file_stamp = crate::app::file_io::file_stamp(path);
        tab.lead_file_binding = crate::app::file_io::lead_file_binding(path);
        editor.save_test_tab(&tab, rules).unwrap();
        app.tabs.push(tab);
    }
    app.multi_search.lead.field_editor = editor;
    let ctx = egui::Context::default();
    let draft = recent
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    let qsv = compare_qsv.then(|| std::env::var_os("DBMASTER_BENCH_QSV")).flatten().map(PathBuf::from);
    let qsv_first = std::env::var_os("DBMASTER_BENCH_QSV_FIRST").is_some();
    let compare = |exe: &Path| {
        let (found, elapsed) = qsv_exact_csv_ordinals(exe, reference_path, &draft, recent.len());
        assert!(
            found
                .iter()
                .zip(&recent)
                .all(|(hits, key)| hits == &ordinals[key.as_str()]),
            "qsv returned different per-input source ordinals"
        );
        elapsed
    };
    let before = qsv.as_deref().filter(|_| qsv_first).map(compare);
    let start = Instant::now();
    if direct {
        let (sources, _, native_aliases) = lead_sources(&app);
        let canonical = path.canonicalize().unwrap();
        let key = SourceKey::Native(canonical.clone());
        assert_eq!(sources.len(), 1);
        assert!(sources.contains_key(&key));
        let input = NativeInputs {
            paths: vec![canonical],
            native_aliases,
        };
        app.open_lead_batch(&ctx);
        let lead = &mut app.multi_search.lead;
        lead.batch.draft = draft.clone();
        lead.batch.mode = batch::Mode::Exact;
        lead.start_batch_request(
            input,
            vec![],
            FieldScope::default(),
            BTreeSet::from([key]),
            &app.tabs,
            ctx.clone(),
        )
        .unwrap();
    } else {
        start_delimited_batch(&mut app, &ctx, &draft, batch::Mode::Exact);
    }
    wait_lead_for(&mut app, &ctx, Duration::from_secs(60));
    let search_us = start.elapsed().as_micros();
    let result = app
        .multi_search
        .lead
        .batch
        .result
        .as_ref()
        .expect("verified batch");
    assert_eq!(result.lanes.len(), 1);
    assert_eq!(app.tabs.iter().all(|tab| tab.table.col_count() == 0), direct);
    assert!(!result.lanes[0].partial);
    let mut deep = 0;
    let mut hits = 0;
    #[cfg(unix)]
    let mut opens = Vec::new();
    #[cfg(unix)]
    let control = Control::default();
    assert!(
        result.request.entries.iter().eq(recent.iter()),
        "DBMaster must preserve every input and its position"
    );
    for (slot, term) in result.request.entries.iter().enumerate() {
        let expected = &ordinals[term.as_str()];
        let count = expected.len();
        let summary = result.summary(slot);
        let mut positions = summary
            .hits
            .iter()
            .map(|hit| hit.scan_row.expect("real CSV hit lacks an ordinal"))
            .collect::<Vec<_>>();
        positions.sort_unstable();
        assert!(
            positions == *expected,
            "DBMaster returned different per-input source ordinals"
        );
        assert!(count > 0 && !summary.partial);
        assert_eq!(
            summary.status,
            if count == 1 {
                batch::Status::Found
            } else {
                batch::Status::Ambiguous
            }
        );
        assert!(summary.hits.iter().all(|hit| hit.value == *term));
        deep += summary
            .hits
            .iter()
            .filter(|hit| hit.scan_row.is_some_and(|row| row >= 32))
            .count();
        hits += summary.hits.len();
        #[cfg(unix)]
        for hit in summary
            .hits
            .iter()
            .filter(|hit| hit.scan_row.is_some_and(|row| row >= 32))
        {
            let Some(origin::Anchor::Delimited(bookmark)) = &hit.origin else {
                panic!("real CSV match missing a physical record");
            };
            assert!(bookmark.available(&app.tabs, hit.tab));
            let started = Instant::now();
            let record = bookmark
                .read_checked(&control, &hit.column)
                .ok()
                .expect("DBMaster could not reopen the checked CSV record");
            opens.push(started.elapsed().as_micros());
            assert!(
                record.table.get(0, record.column).unwrap().to_string() == *term,
                "DBMaster's physical source record did not reread as the same key"
            );
        }
    }
    assert!(hits >= 32 && deep > 0);
    let qsv_us = before.or_else(|| qsv.as_deref().map(compare));
    if let Some(qsv_us) = qsv_us {
        println!(
            "peer_csv_exact first={} inputs={} rows={rows} pairs={hits} dbmaster_us={search_us} qsv_us={qsv_us} ordinals_equal=true",
            if qsv_first { "qsv" } else { "dbmaster" },
            recent.len(),
        );
    }
    #[cfg(unix)]
    {
        assert_eq!(deep, opens.len());
        opens.sort_unstable();
        let pct = |percent: usize| opens[(opens.len() * percent).div_ceil(100) - 1];
        println!(
            "\ndirect={direct} inputs=32 scanned_rows={rows} witnesses={hits} beyond_page={deep} verified_records={} search_us={search_us} origin_p50_us={} origin_p95_us={}",
            opens.len(),
            pct(50),
            pct(95)
        );
    }
    #[cfg(not(unix))]
    println!(
        "direct={direct} inputs=32 scanned_rows={rows} witnesses={hits} beyond_page={deep} search_us={search_us}"
    );
}

fn qsv_exact_csv_ordinals(
    executable: &Path,
    input: &Path,
    draft: &str,
    patterns: usize,
) -> (Vec<Vec<usize>>, u128) {
    // searchset interprets an unescaped leading '#' as a comment, even in
    // exact mode. This benchmark uses real, single-line domain keys.
    assert!(
        draft.lines().count() == patterns
            && draft
                .lines()
                .all(|key| { !key.is_empty() && key.trim() == key && !key.starts_with('#') }),
        "fixture contains a key not representable in qsv's exact searchset file"
    );
    let private = tempfile::tempdir()
        .ok()
        .expect("private qsv patterns directory");
    let keys = private.path().join("exact.txt");
    std::fs::write(&keys, draft)
        .ok()
        .expect("write local patterns");
    const FLAG: &str = "__dbmaster_source_ordinal";
    let start = Instant::now();
    let out = std::process::Command::new(executable)
        .args([
            "searchset",
            "--exact",
            "--select",
            "Domain",
            "--delimiter",
            ";",
            "--jobs",
            "1",
            "--flag",
            FLAG,
            "--flag-matches-only",
        ])
        .arg(&keys)
        .arg(input)
        .output()
        .ok()
        .expect("run qsv searchset");
    let elapsed = start.elapsed().as_micros();
    assert!(out.status.success(), "qsv searchset failed");

    // qsv emits a comma-delimited CSV with one-based record and pattern
    // ordinals. Keep the matching rows in memory; print only aggregates.
    let mut matched = vec![Vec::new(); patterns];
    let mut result = csv::Reader::from_reader(out.stdout.as_slice());
    let flag = result
        .headers()
        .ok()
        .and_then(|h| h.iter().position(|v| v == FLAG))
        .expect("qsv output omitted the match flag");
    for row in result.records() {
        let row = row.ok().expect("read qsv output record");
        let (ord, indexes) = row
            .get(flag)
            .and_then(|v| v.split_once(';'))
            .expect("qsv match flag lacks an ordinal");
        let ord = ord
            .parse::<usize>()
            .ok()
            .and_then(|v| v.checked_sub(1))
            .expect("qsv emitted invalid one-based source ordinal");
        // The input patterns are unique and exact, so each matching record
        // belongs to exactly one pattern.
        let index = indexes
            .parse::<usize>()
            .ok()
            .and_then(|v| v.checked_sub(1))
            .and_then(|i| matched.get_mut(i))
            .expect("qsv emitted invalid one-based pattern ordinal");
        index.push(ord);
    }
    for ordinals in &mut matched {
        ordinals.sort_unstable();
    }
    (matched, elapsed)
}

#[test]
#[cfg(unix)]
fn delimited_leads_dont_scan_retargeted_alias_as_the_open_tab() {
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("original.csv");
    let other = dir.path().join("other.csv");
    let alias = dir.path().join("prospects.csv");
    std::fs::write(
        &original,
        "id,company_name\n01,Original Visible\n02,Original Hidden\n",
    )
    .unwrap();
    std::fs::write(
        &other,
        "id,company_name\n77,Other Visible\n88,Other Hidden\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(&original, &alias).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    park_delimited_fixture(&mut app, &alias, 2);
    std::fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(&other, &alias).unwrap();
    let ctx = egui::Context::default();
    start_delimited_batch(&mut app, &ctx, "88\n01", batch::Mode::Exact);
    wait_lead(&mut app, &ctx);
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    assert_eq!(result.summary(0).status, batch::Status::Unchecked);
    assert!(result.summary(0).hits.is_empty());
    assert_eq!(result.summary(1).status, batch::Status::Found);
    assert!(result.summary(1).partial);
}

fn sqlite_lead_fixture() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("people.sqlite");
    let writer = rusqlite::Connection::open(&path).unwrap();
    writer.execute_batch(
        r#"
        CREATE TABLE alpha (id, email TEXT, company_name TEXT, city TEXT, rowid TEXT,
            calculated_id TEXT GENERATED ALWAYS AS ('generated-decoy') VIRTUAL);
        INSERT INTO alpha (id,email,company_name,city,rowid) VALUES
          (77,'plain@example.org','Martha Corp','Bern','shadowed'),
          ('77','realtext@example.org','Martha Corp','Hamburg','shadowed'),
          (x'3030303737','blob@example.org','Martha Corp','Bern','shadowed'),
          ('screen','test@example.org','Martha Corp','Bern','shadowed');
        CREATE TABLE "be ta" (id TEXT PRIMARY KEY, email TEXT, company_name TEXT, city TEXT) WITHOUT ROWID;
        INSERT INTO "be ta" VALUES
          ('00077','zero@example.org','Martha Corp','Zürich'),
          ('shared@example.org','shared@example.org','Frida','Bonn'),
          ('other','old@example.org','Other','Bonn');
        CREATE VIEW lead_decoy AS SELECT 'view-decoy' AS id;
        "#,
    ).unwrap();
    (dir, path.canonicalize().unwrap())
}

fn start_native_sqlite_batch(
    app: &mut OctaApp,
    ctx: &egui::Context,
    path: &std::path::Path,
    draft: &str,
    mode: batch::Mode,
    scope: FieldScope,
) {
    app.open_lead_batch(ctx);
    app.multi_search.lead.batch.draft = draft.into();
    app.multi_search.lead.batch.mode = mode;
    app.multi_search.lead.scope = scope.clone();
    app.multi_search
        .lead
        .start_batch_request(
            vec![path.to_owned()],
            vec![],
            scope,
            BTreeSet::from([SourceKey::Native(path.to_owned())]),
            &app.tabs,
            ctx.clone(),
        )
        .unwrap();
}

#[test]
fn sqlite_leads_batch_covers_unopened_tables_and_keeps_distinct_storage_rows() {
    let (_dir, path) = sqlite_lead_fixture();
    let native =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let expected: i64 = native
        .query_row(
            r#"SELECT COUNT(*) FROM "be ta" WHERE typeof(id)='text' AND id='00077'"#,
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(expected, 1);
    let before = std::fs::read(&path).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_table(path.clone(), "alpha".into(), Some("SQLite"));
    let ctx = egui::Context::default();
    start_native_sqlite_batch(
        &mut app,
        &ctx,
        &path,
        "00077\n77\nshared@example.org\nview-decoy\ngenerated-decoy",
        batch::Mode::Exact,
        FieldScope::default(),
    );
    wait_lead(&mut app, &ctx);
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    assert_eq!(result.lanes.len(), 1);
    assert_eq!(result.lanes[0].tables, 2);
    assert!(!result.lanes[0].partial);
    let padded = result.summary(0);
    assert_eq!(padded.status, batch::Status::Found);
    assert_eq!(padded.hits.len() as i64, expected);
    assert_eq!(padded.hits[0].table, "main.\"be ta\"");
    assert_eq!(padded.hits[0].value, "00077");
    assert_eq!(padded.hits[0].path, path);
    assert_eq!(
        matches!(padded.hits[0].origin, Some(origin::Anchor::Sqlite(_))),
        cfg!(unix)
    );
    assert!(padded.hits[0].tab.is_none());
    let bare = result.summary(1);
    assert_eq!(bare.status, batch::Status::Ambiguous);
    assert_ne!(bare.hits[0].scan_row, bare.hits[1].scan_row);
    assert_eq!(result.summary(2).status, batch::Status::Found);
    assert_eq!(result.summary(3).status, batch::Status::Missing);
    assert_eq!(result.summary(4).status, batch::Status::Missing);
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn sqlite_leads_panel_uses_full_scope_unless_any_open_table_has_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("open.sqlite");
    let writer = rusqlite::Connection::open(&path).unwrap();
    writer
        .execute_batch(
            "CREATE TABLE alpha(id TEXT, email TEXT);
         CREATE TABLE peer(id TEXT, email TEXT);
         INSERT INTO alpha VALUES('visible','first@example.org');
         INSERT INTO peer VALUES('unopened','zero@example.org');",
        )
        .unwrap();
    drop(writer);
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_table(path.clone(), "alpha".into(), Some("SQLite"));
    let dirty = app.active_tab;
    assert_eq!(app.tabs[dirty].table.format_name.as_deref(), Some("SQLite"));
    let ctx = egui::Context::default();
    app.multi_search.query = "zero@example.org".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let result = &app.multi_search.lead.snapshot;
    assert!(result.finished && result.errors.is_empty());
    assert_eq!(result.hits.len(), 1);
    assert_eq!(result.hits[0].table, "main.\"peer\"");
    assert!(result.hits[0].tab.is_none());

    app.load_table(path.clone(), "peer".into(), Some("SQLite"));
    let clean = app.active_tab;
    let clean_id = app.tabs[clean].id.0;
    let dirty_id = app.tabs[dirty].id.0;
    app.tabs[dirty].table.set(
        0,
        1,
        dbmaster::data::CellValue::String("zero@example.org".into()),
    );
    assert_ne!(clean, dirty);
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let result = &app.multi_search.lead.snapshot;
    assert!(result.finished && result.errors.is_empty());
    assert!(
        result.tables.is_empty(),
        "dirty SQLite file must not also be scanned on disk"
    );
    assert_eq!(
        result
            .hits
            .iter()
            .filter_map(|hit| hit.tab)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([dirty_id, clean_id])
    );
}

#[test]
fn sqlite_leads_names_and_boolean_rules_share_the_native_ranker() {
    use details::Facet::{City, Company};
    let (_dir, path) = sqlite_lead_fixture();
    let scope = FieldScope {
        schema: "MAIN".into(),
        column: "COMPANY_NAME".into(),
        criteria: details::Criteria {
            rule: Some(and_rule(vec![
                leaf(Company, "Martha Corp"),
                leaf(City, "Zurich"),
            ])),
            ..Default::default()
        },
        ..Default::default()
    };
    let result = run_scoped(
        vec![path.clone()],
        "Marhta Corp",
        &Control::default(),
        &scope,
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert!(result.finished && result.errors.is_empty());
    assert_eq!(result.hits.len(), 1);
    let hit = &result.hits[0];
    assert_eq!(
        (&*hit.table, &*hit.column, hit.distance, hit.rule_mask),
        ("main.\"be ta\"", "company_name", 1, 3)
    );
    assert_eq!(
        matches!(hit.origin, Some(origin::Anchor::Sqlite(_))),
        cfg!(unix)
    );
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let ctx = egui::Context::default();
    start_native_sqlite_batch(
        &mut app,
        &ctx,
        &path,
        "Marhta Corp",
        batch::Mode::Company,
        FieldScope {
            table: "be ta".into(),
            ..FieldScope::default()
        },
    );
    wait_lead(&mut app, &ctx);
    let summary = app
        .multi_search
        .lead
        .batch
        .result
        .as_ref()
        .unwrap()
        .summary(0);
    assert_eq!(summary.status, batch::Status::Found);
    assert_eq!(summary.hits[0].distance, 1);
    assert_eq!(summary.hits[0].table, "main.\"be ta\"");
    assert_eq!(
        matches!(summary.hits[0].origin, Some(origin::Anchor::Sqlite(_))),
        cfg!(unix)
    );
}

#[cfg(unix)]
fn wait_sqlite_record(app: &mut OctaApp, ctx: &egui::Context) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        ctx.run_ui(Default::default(), |ui| app.poll_lead_origin(ui.ctx()))
            .textures_delta
            .clear();
        let lead = &app.multi_search.lead;
        assert!(lead.origin_error.is_none(), "{:?}", lead.origin_error);
        if lead
            .sqlite_origin
            .as_ref()
            .is_some_and(|view| view.record.is_some())
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("SQLite origin worker timed out");
}

#[test]
#[cfg(unix)]
fn sqlite_original_row_keyboard_opens_gapped_row_beyond_loaded_table() {
    use egui::accesskit::{Action, ActionRequest, Role as AxRole, TreeId};
    use dbmaster::data::CellValue;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("origins.sqlite");
    let writer = rusqlite::Connection::open(&path).unwrap();
    writer
        .execute_batch(
            "CREATE TABLE preview (id INTEGER, email TEXT);
         INSERT INTO preview VALUES (1, 'other@example.test');
         CREATE TABLE leads (id INTEGER PRIMARY KEY, email TEXT, company_name TEXT, note TEXT);
         WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<9000)
         INSERT INTO leads SELECT i*3, 'bulk@example.test', 'Bulk Co', '' FROM n;
         INSERT INTO leads VALUES (700007, '  Exact@Example.test ', 'Martha Corp', 'original');",
        )
        .unwrap();
    drop(writer);
    let before = std::fs::read(&path).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_table(path.clone(), "preview".into(), Some("SQLite"));
    let tab = app.tabs[app.active_tab].id;
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.multi_search.query = "exact@example.test".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let hit = app.multi_search.lead.snapshot.hits[0].clone();
    assert_eq!(hit.scan_row, Some(9000));
    assert_eq!(hit.value, "Exact@Example.test");
    assert!(matches!(hit.origin, Some(origin::Anchor::Sqlite(_))));
    assert_eq!(app.tabs.len(), 1);
    assert_eq!(app.tabs[app.active_tab].table.row_count(), 1);

    let frame = |app: &mut OctaApp, events| {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 980.0),
                )),
                events,
                ..Default::default()
            },
            |ui| app.render_lead_lookup(ui),
        );
        out.textures_delta.clear();
        out
    };
    let tree = frame(&mut app, vec![])
        .platform_output
        .accesskit_update
        .unwrap();
    let node = tree
        .nodes
        .iter()
        .find(|(_, n)| {
            n.role() == AxRole::Button
                && n.supports_action(Action::Focus)
                && matches!(n.label(), Some("Original row" | "Originalzeile"))
        })
        .expect("original row must have a keyboard-focusable control")
        .0;
    let out = frame(
        &mut app,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            target_tree: TreeId::ROOT,
            target_node: node,
            data: None,
            action: Action::Focus,
        })],
    );
    assert_eq!(out.platform_output.accesskit_update.unwrap().focus, node);
    frame(
        &mut app,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(app.multi_search.lead.sqlite_origin.is_some());
    wait_sqlite_record(&mut app, &ctx);
    let row = app
        .multi_search
        .lead
        .sqlite_origin
        .as_ref()
        .unwrap()
        .record
        .as_ref()
        .unwrap();
    assert_eq!(row.column, 1);
    assert!(matches!(row.table.get(0, 0), Some(CellValue::Int(700007))));
    assert!(
        matches!(row.table.get(0,1), Some(CellValue::String(raw)) if raw=="  Exact@Example.test ")
    );
    assert_eq!(row.table.get(0, 3).unwrap().to_string(), "original");
    assert_eq!(app.tabs[app.active_tab].id, tab);
    assert_eq!(app.tabs.len(), 1);
    assert_eq!(std::fs::read(&path).unwrap(), before);

    app.load_table(path.clone(), "leads".into(), Some("SQLite"));
    assert_eq!(app.tabs.len(), 2);
    app.tabs.retain(|entry| entry.id != tab);
    app.active_tab = 0;
    ctx.run_ui(Default::default(), |ui| app.poll_lead_origin(ui.ctx()))
        .textures_delta
        .clear();
    assert!(
        app.multi_search
            .lead
            .sqlite_origin
            .as_ref()
            .unwrap()
            .record
            .is_some()
    );

    app.tabs.clear();
    app.poll_lead_origin(&ctx);
    assert!(app.multi_search.lead.sqlite_origin.is_none());
    assert!(
        app.multi_search
            .lead
            .origin_error
            .as_deref()
            .unwrap()
            .contains("no longer open")
    );
    app.begin_lead_origin(hit);
    assert!(app.multi_search.lead.sqlite_origin.is_none());
}

#[test]
#[cfg(unix)]
fn sqlite_original_row_rejects_stale_file_but_keeps_oversize_email_searchable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source.sqlite");
    let writer = rusqlite::Connection::open(&path).unwrap();
    writer
        .execute_batch(
            "PRAGMA journal_mode=WAL;
         CREATE TABLE leads (id INTEGER PRIMARY KEY, email TEXT, company_name TEXT);
         INSERT INTO leads VALUES (9000, 'target@example.test', 'Martha Corp');",
        )
        .unwrap();
    let padded = format!("{}extra@example.test", " ".repeat(6000));
    writer
        .execute("INSERT INTO leads VALUES (9001, ?1, 'Other')", [&padded])
        .unwrap();
    let search = |q| {
        run_scoped(
            vec![path.clone()],
            q,
            &Control::default(),
            &FieldScope::default(),
            &mapping::Mappings::default(),
            None,
            |_| {},
        )
        .unwrap()
    };
    let wide = search("extra@example.test");
    assert_eq!(wide.hits.len(), 1);
    assert!(wide.hits[0].origin.is_none());
    let hits = search("Marhta Corp");
    assert_eq!(hits.hits[0].distance, 1);
    assert!(matches!(
        hits.hits[0].origin,
        Some(origin::Anchor::Sqlite(_))
    ));
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_table(path.clone(), "leads".into(), Some("SQLite"));
    writer
        .execute(
            "UPDATE leads SET email='changed@example.test' WHERE id=9000",
            [],
        )
        .unwrap();
    app.begin_lead_origin(hits.hits[0].clone());
    assert!(app.multi_search.lead.sqlite_origin.is_none());
    assert!(
        app.multi_search
            .lead
            .origin_error
            .as_deref()
            .unwrap()
            .contains("changed")
    );
}

#[test]
fn sqlite_leads_wal_change_invalidates_final_native_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir
        .path()
        .join("open.sqlite")
        .canonicalize()
        .unwrap_or_else(|_| dir.path().join("open.sqlite"));
    let writer = rusqlite::Connection::open(&path).unwrap();
    writer.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; CREATE TABLE leads(id TEXT); INSERT INTO leads VALUES('old');").unwrap();
    let mut snapshot = run_search(vec![path.clone()], "old", &Control::default(), |_| {}).unwrap();
    assert!(snapshot.finished);
    assert_eq!(snapshot.hits.len(), 1);
    assert!(!snapshot.native_bindings.is_empty());
    let before = std::fs::read(&path).unwrap();
    writer.execute("UPDATE leads SET id='new'", []).unwrap();
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "only WAL should have changed"
    );
    snapshot.deliver_native(None);
    assert!(snapshot.hits.is_empty() && snapshot.tables.is_empty());
    assert!(
        snapshot
            .native_files_failed
            .contains(&path.canonicalize().unwrap())
    );
}

#[test]
#[cfg(unix)]
#[ignore = "opt-in read-only benchmark; prints counts and timings only"]
fn benchmark_real_native_sqlite_leads() {
    let path = PathBuf::from(std::env::var_os("DBMASTER_BENCH_SQLITE").expect("benchmark fixture"));
    let path = path.canonicalize().ok().expect("SQLite benchmark path");
    let reference =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .ok()
            .expect("read-only SQLite reference");
    let rows: i64 = reference
        .query_row("SELECT COUNT(*) FROM status", [], |row| row.get(0))
        .ok()
        .expect("reference row count");
    assert_eq!(rows, 114_196);
    let terms = {
        let mut stmt = reference.prepare(
            "SELECT domain FROM status WHERE typeof(domain)='text' AND length(domain) BETWEEN 1 AND 256
             AND trim(domain) = domain AND instr(domain, char(10))=0 AND instr(domain, char(13))=0
             GROUP BY domain HAVING COUNT(*)=1 ORDER BY MAX(rowid) DESC LIMIT 32"
        ).ok().expect("reference keys");
        stmt.query_map([], |row| row.get::<_, String>(0))
            .ok()
            .expect("reference sample")
            .collect::<Result<Vec<_>, _>>()
            .ok()
            .expect("reference collect")
    };
    assert_eq!(terms.len(), 32);
    let earliest: i64 = reference
        .query_row("SELECT MIN(rowid) FROM status", [], |row| row.get(0))
        .ok()
        .expect("minimum row");
    for term in &terms {
        let row: i64 = reference
            .query_row(
                "SELECT rowid FROM status WHERE typeof(domain)='text' AND domain=?1",
                [term],
                |row| row.get(0),
            )
            .ok()
            .expect("reference match");
        assert!(row - earliest > 32);
    }
    let column_count: i64 = reference
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('status')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let column_count = usize::try_from(column_count).unwrap();
    // Bound the visible preview independently of the native search: only the
    // first 32 records and the one displayed field enter app memory here.
    let mut preview = dbmaster::data::DataTable::empty();
    preview.format_name = Some("SQLite".into());
    preview.columns.push(dbmaster::data::ColumnInfo {
        name: "domain".into(),
        data_type: "Utf8".into(),
    });
    {
        let mut stmt = reference
            .prepare("SELECT domain FROM status ORDER BY rowid LIMIT 32")
            .unwrap();
        preview.rows = stmt
            .query_map([], |row| {
                let domain = row.get::<_, Option<String>>(0)?;
                Ok(vec![domain.map_or(
                    dbmaster::data::CellValue::Null,
                    dbmaster::data::CellValue::String,
                )])
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
    }
    drop(reference);
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.apply_loaded_table(path.clone(), preview);
    assert_eq!(app.tabs.len(), 1);
    assert_eq!(app.tabs[0].table.row_count(), 32);
    let prefs = tempfile::tempdir().ok().expect("isolated config");
    let mut editor = mapping::Editor::at(Some(prefs.path().join("mappings.json")));
    editor
        .save_test_native(
            mapping::TableKey::native(&path, "main", "status"),
            BTreeMap::from([("domain".into(), mapping::Rule::Id)]),
        )
        .ok()
        .expect("isolated mapping");
    app.multi_search.lead.field_editor = editor;
    let ctx = egui::Context::default();
    let scope = FieldScope {
        table: "status".into(),
        column: "domain".into(),
        ..FieldScope::default()
    };
    let draft = terms.join("\n");
    let start = Instant::now();
    start_native_sqlite_batch(&mut app, &ctx, &path, &draft, batch::Mode::Exact, scope);
    wait_lead_for(&mut app, &ctx, Duration::from_secs(60));
    let search_us = start.elapsed().as_micros();
    let result = app
        .multi_search
        .lead
        .batch
        .result
        .as_ref()
        .expect("SQLite benchmark result");
    assert_eq!(result.lanes.len(), 1);
    assert_eq!(result.lanes[0].tables, 1);
    assert!(!result.lanes[0].partial);
    let mut witnesses = Vec::new();
    for (slot, term) in result.request.entries.iter().enumerate() {
        let summary = result.summary(slot);
        assert_eq!(summary.status, batch::Status::Found);
        assert!(summary.hits[0].value == *term && summary.hits[0].path == path);
        assert!(summary.hits[0].scan_row.is_some_and(|row| row > 32));
        assert!(matches!(
            summary.hits[0].origin,
            Some(origin::Anchor::Sqlite(_))
        ));
        witnesses.push(((*summary.hits[0]).clone(), term.to_owned()));
    }
    let mut lookup_us = Vec::new();
    for (hit, term) in witnesses {
        let start = Instant::now();
        app.begin_lead_origin(hit);
        wait_sqlite_record(&mut app, &ctx);
        lookup_us.push(start.elapsed().as_micros());
        let record = app
            .multi_search
            .lead
            .sqlite_origin
            .as_ref()
            .unwrap()
            .record
            .as_ref()
            .unwrap();
        assert_eq!(record.table.col_count(), column_count);
        assert_eq!(
            record
                .table
                .get(0, record.column)
                .map(ToString::to_string)
                .as_deref(),
            Some(term.as_str())
        );
    }
    lookup_us.sort_unstable();
    println!(
        "inputs=32 scanned_rows={rows} witnesses=32 beyond_page=32 verified_records=32 search_us={search_us} origin_p50_us={} origin_p95_us={}",
        (lookup_us[15] + lookup_us[16]) / 2,
        lookup_us[30],
    );
}

#[test]
#[cfg(unix)]
fn sqlite_leads_ui_keeps_selected_alias_through_result_delivery() {
    use egui::{Event as UiEvent, Key, Modifiers, RawInput};
    use std::os::unix::fs::symlink;

    for batch_mode in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("first.sqlite");
        let target = dir.path().join("other.sqlite");
        let alias = dir.path().join("alias.sqlite");
        for (file, value) in [(&source, "selected-id"), (&target, "other-id")] {
            let db = rusqlite::Connection::open(file).unwrap();
            db.execute("CREATE TABLE leads(id TEXT)", []).unwrap();
            db.execute("INSERT INTO leads VALUES(?1)", [value]).unwrap();
        }
        let source = source.canonicalize().unwrap();
        symlink(&source, &alias).unwrap();
        let mut app = OctaApp::new(
            vec![],
            Default::default(),
            dbmaster::ui::settings::IconVariant::Rose,
        );
        app.load_table(alias.clone(), "leads".into(), Some("SQLite"));
        let ctx = egui::Context::default();
        if batch_mode {
            app.open_lead_batch(&ctx);
            let frame = |app: &mut OctaApp, events| {
                ctx.run_ui(
                    RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1280.0, 900.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| app.render_lead_lookup(ui),
                )
                .textures_delta
                .clear();
            };
            frame(&mut app, vec![]);
            frame(&mut app, vec![UiEvent::Paste("selected-id".into())]);
            frame(
                &mut app,
                vec![UiEvent::Key {
                    key: Key::Enter,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::COMMAND,
                }],
            );
        } else {
            app.multi_search.query = "selected-id".into();
            submit_from_panel(&mut app, &ctx);
        }

        // Hold the real result between worker completion and delivery.
        let rx = app
            .multi_search
            .lead
            .rx
            .take()
            .expect("SQLite worker started");
        let message = loop {
            let event = rx
                .recv_timeout(Duration::from_secs(8))
                .expect("SQLite result");
            match &event {
                Event::Results(Ok(snapshot)) if snapshot.finished => {
                    assert_eq!(snapshot.hits.len(), 1);
                    assert_eq!(snapshot.hits[0].path, source);
                    break event;
                }
                Event::Batch(result, _) => {
                    let summary = result.summary(0);
                    assert_eq!(summary.status, batch::Status::Found);
                    assert_eq!(summary.hits[0].path, source);
                    break event;
                }
                _ => {}
            }
        };
        std::fs::remove_file(&alias).unwrap();
        symlink(&target, &alias).unwrap();
        let (reply, result) = std::sync::mpsc::channel();
        reply.send(message).unwrap();
        drop(reply);
        app.multi_search.lead.rx = Some(result);
        app.multi_search.lead.poll();
        if batch_mode {
            let summary = app
                .multi_search
                .lead
                .batch
                .result
                .as_ref()
                .unwrap()
                .summary(0);
            assert_eq!(summary.status, batch::Status::Unchecked);
            assert!(summary.hits.is_empty() && summary.partial);
        } else {
            let snapshot = &app.multi_search.lead.snapshot;
            assert!(snapshot.hits.is_empty() && snapshot.tables.is_empty());
            assert!(snapshot.native_files_failed.contains(&source));
        }
    }
}

fn xlsx_lead_fixture() -> (tempfile::TempDir, PathBuf) {
    use rust_xlsxwriter::{Formula, Workbook};
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("leads.xlsx");
    let mut book = Workbook::new();
    for (name, row, id, company) in [
        ("Nord", 4, "00077", "Martha Corp"),
        ("Süd Team", 300, "77", "Frida Services"),
    ] {
        let sheet = book.add_worksheet();
        sheet.set_name(name).unwrap();
        for (i, header) in ["lead_id", "email", "company_name", "city"]
            .into_iter()
            .enumerate()
        {
            sheet.write_string(1, (i + 2) as u16, header).unwrap();
        }
        sheet.write_string(row, 2, id).unwrap();
        sheet
            .write_formula(
                row,
                3,
                Formula::new("=\"not-calculated\"").set_result("cached@example.org"),
            )
            .unwrap();
        sheet.write_string(row, 4, company).unwrap();
        sheet.write_string(row, 5, "Zürich").unwrap();
    }
    book.save(&path).unwrap();
    (d, path.canonicalize().unwrap())
}

fn start_native_xlsx_batch(
    app: &mut OctaApp,
    ctx: &egui::Context,
    path: &std::path::Path,
    draft: &str,
    mode: batch::Mode,
    scope: FieldScope,
) {
    app.open_lead_batch(ctx);
    app.multi_search.lead.batch.draft = draft.into();
    app.multi_search.lead.batch.mode = mode;
    app.multi_search.lead.scope = scope.clone();
    app.multi_search
        .lead
        .start_batch_request(
            vec![path.to_owned()],
            vec![],
            scope,
            BTreeSet::from([SourceKey::Native(path.to_owned())]),
            &app.tabs,
            ctx.clone(),
        )
        .unwrap();
}

#[test]
fn xlsx_leads_batch_covers_unopened_sheets_and_matches_regular_reader() {
    use dbmaster::formats::{FormatReader, excel_reader::ExcelReader};
    let (_d, path) = xlsx_lead_fixture();
    let before = std::fs::read(&path).unwrap();
    let mut reference = BTreeMap::new();
    for sheet in ["Nord", "Süd Team"] {
        let opened = ExcelReader.read_table(&path, sheet).unwrap();
        assert_eq!(
            opened
                .columns
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            ["lead_id", "email", "company_name", "city"]
        );
        for (row, cells) in opened.rows.iter().enumerate() {
            if let dbmaster::data::CellValue::String(id) = &cells[0] {
                reference.insert(id.clone(), (sheet, row + 2));
            }
        }
    }
    assert_eq!(reference.len(), 2);

    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_table(path.clone(), "Nord".into(), Some("Excel"));
    assert_eq!(app.tabs[app.active_tab].sheet_name.as_deref(), Some("Nord"));
    let ctx = egui::Context::default();
    start_native_xlsx_batch(
        &mut app,
        &ctx,
        &path,
        "00077\n77\ncached@example.org\nnot-calculated\n0077",
        batch::Mode::Exact,
        FieldScope::default(),
    );
    wait_lead(&mut app, &ctx);
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    assert_eq!(result.lanes.len(), 1);
    assert_eq!(result.lanes[0].tables, 2);
    assert!(!result.lanes[0].partial);
    for (slot, id) in ["00077", "77"].into_iter().enumerate() {
        let summary = result.summary(slot);
        assert_eq!(summary.status, batch::Status::Found);
        let hit = summary.hits[0];
        let (sheet, row) = reference[id];
        assert_eq!(
            (hit.value.as_str(), hit.table.as_str(), hit.scan_row),
            (id, sheet, Some(row))
        );
        assert_eq!(hit.path, path);
        assert!(hit.tab.is_none());
        #[cfg(unix)]
        {
            let Some(origin::Anchor::Xlsx(bookmark)) = &hit.origin else {
                panic!("exact Excel hit missing its workbook record");
            };
            let record = bookmark
                .read_checked(&Control::default(), &hit.table, &hit.column)
                .unwrap();
            assert_eq!(record.table.get(0, record.column).unwrap().to_string(), id);
            assert!(!record.cached_formula);
            assert!(
                bookmark
                    .read_checked(&Control::default(), "Wrong worksheet", &hit.column)
                    .is_err()
            );
            assert!(
                bookmark
                    .read_checked(&Control::default(), &hit.table, "city")
                    .is_err()
            );
        }
        #[cfg(not(unix))]
        assert!(hit.origin.is_none());
    }
    let cached = result.summary(2);
    assert_eq!(cached.status, batch::Status::Ambiguous);
    assert!(cached.hits.iter().all(|hit| hit.role == Role::Email));
    #[cfg(unix)]
    for hit in cached.hits {
        let Some(origin::Anchor::Xlsx(bookmark)) = &hit.origin else {
            panic!("saved formula hit missing its workbook record");
        };
        let row = bookmark
            .read_checked(&Control::default(), &hit.table, &hit.column)
            .unwrap();
        assert_eq!(
            row.table.get(0, row.column).unwrap().to_string(),
            "cached@example.org"
        );
        assert!(row.cached_formula && !bookmark.literal());
    }
    assert_eq!(result.summary(3).status, batch::Status::Missing);
    assert_eq!(result.summary(4).status, batch::Status::Missing);
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn xlsx_leads_applies_same_row_rules_on_the_scoped_sheet() {
    use details::Facet::{City, Company};
    let (_d, path) = xlsx_lead_fixture();
    let scope = FieldScope {
        table: "süd team".into(),
        column: "COMPANY_NAME".into(),
        criteria: details::Criteria {
            rule: Some(and_rule(vec![
                leaf(Company, "Frida Services"),
                leaf(City, "Zurich"),
            ])),
            ..Default::default()
        },
        ..FieldScope::default()
    };
    let result = run_scoped(
        vec![path.clone()],
        "Firda Services",
        &Control::default(),
        &scope,
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert!(result.finished && result.errors.is_empty());
    assert_eq!(result.hits.len(), 1);
    let hit = &result.hits[0];
    assert_eq!(
        (&*hit.table, &*hit.column, hit.distance, hit.rule_mask),
        ("Süd Team", "company_name", 1, 3)
    );
    assert_eq!(hit.scan_row, Some(300));
    #[cfg(unix)]
    {
        let Some(origin::Anchor::Xlsx(bookmark)) = &hit.origin else {
            panic!("similar Excel hit missing its workbook record");
        };
        let row = bookmark
            .read_checked(&Control::default(), &hit.table, &hit.column)
            .unwrap();
        assert_eq!(
            row.table.get(0, row.column).unwrap().to_string(),
            "Frida Services"
        );
        assert_eq!(row.table.get(0, 3).unwrap().to_string(), "Zürich");
    }
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let ctx = egui::Context::default();
    start_native_xlsx_batch(
        &mut app,
        &ctx,
        &path,
        "Firda Services",
        batch::Mode::Company,
        FieldScope {
            table: "Süd Team".into(),
            ..FieldScope::default()
        },
    );
    wait_lead(&mut app, &ctx);
    let result = app
        .multi_search
        .lead
        .batch
        .result
        .as_ref()
        .unwrap()
        .summary(0);
    assert_eq!(result.status, batch::Status::Found);
    assert_eq!(result.hits[0].distance, 1);
    assert_eq!(result.hits[0].table, "Süd Team");
}

#[test]
fn xlsx_leads_panel_uses_full_workbook_without_overriding_edits_or_legacy_scope() {
    let (_d, path) = xlsx_lead_fixture();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_table(path.clone(), "Nord".into(), Some("Excel"));
    let tab = app.active_tab;
    let key = SourceKey::Loaded(app.tabs[tab].id.0);
    let ctx = egui::Context::default();

    let configured = LeadLookup::default();
    let single_sheet = BTreeMap::from([(key.clone(), ("Nord".into(), path.clone()))]);
    let old = configured
        .snapshot_preset(
            "77",
            &single_sheet,
            &presets::Catalogue::new(&app.tabs, &single_sheet),
        )
        .unwrap();
    app.multi_search.lead.apply_preset(
        &mut app.multi_search.query,
        presets::Template {
            name: "Previous sheet-only template".into(),
            search: old,
        },
    );
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    assert!(app.multi_search.lead.snapshot.finished);
    assert!(app.multi_search.lead.snapshot.hits.is_empty());
    assert_eq!(
        app.multi_search.lead.submitted_sources,
        BTreeSet::from([key.clone()])
    );

    app.multi_search.lead.preset_scope = None;
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    assert_eq!(app.multi_search.lead.snapshot.hits[0].table, "Süd Team");
    assert!(app.multi_search.lead.snapshot.hits[0].tab.is_none());

    app.tabs[tab]
        .table
        .set(2, 0, dbmaster::data::CellValue::String("local-edit".into()));
    app.multi_search.query = "local-edit".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let out = &app.multi_search.lead.snapshot;
    assert!(out.finished && out.tables.is_empty());
    assert_eq!(out.hits.len(), 1);
    assert_eq!(out.hits[0].tab, Some(app.tabs[tab].id.0));
    assert_eq!(out.hits[0].value, "local-edit");
}

#[test]
fn xlsx_leads_delivery_withdraws_stale_file_evidence() {
    let (_d, path) = xlsx_lead_fixture();
    let mut snapshot =
        run_search(vec![path.clone()], "00077", &Control::default(), |_| {}).unwrap();
    assert!(snapshot.finished);
    assert_eq!(snapshot.hits.len(), 1);
    assert_eq!(snapshot.native_bindings.len(), 1);
    std::fs::write(&path, b"source replaced").unwrap();
    snapshot.deliver_native(None);
    assert!(snapshot.hits.is_empty() && snapshot.tables.is_empty());
    assert!(snapshot.native_files_failed.contains(&path));
}

#[test]
#[ignore = "opt-in read-only benchmark; prints counts and timings only"]
fn benchmark_real_native_xlsx_leads() {
    use dbmaster::formats::{FormatReader, excel_reader::ExcelReader};
    let path = PathBuf::from(std::env::var_os("DBMASTER_BENCH_XLSX").expect("benchmark fixture"));
    let path = path.canonicalize().ok().expect("Excel benchmark path");
    let sheet = "Domains";
    let regular = Instant::now();
    let source = ExcelReader
        .read_table(&path, sheet)
        .ok()
        .expect("ordinary reference reader");
    let regular_us = regular.elapsed().as_micros();
    let rows = source.row_count();
    assert_eq!(rows, 114_196);
    let domain = source
        .columns
        .iter()
        .position(|column| column.name == "Domain")
        .expect("reference key column");
    let mut counts = BTreeMap::new();
    for row in &source.rows {
        if let Some(dbmaster::data::CellValue::String(value)) = row.get(domain) {
            *counts.entry(value).or_insert(0_u32) += 1;
        }
    }
    let reference: Vec<_> = source
        .rows
        .iter()
        .enumerate()
        .rev()
        .filter_map(|(row, cells)| {
            let dbmaster::data::CellValue::String(value) = cells.get(domain)? else {
                return None;
            };
            (value.trim() == value
                && !value.is_empty()
                && value.len() <= 256
                && !value.contains(['\n', '\r'])
                && counts[value] == 1)
                .then(|| (value.clone(), row + 1))
        })
        .take(32)
        .collect();
    drop(counts);
    drop(source);
    assert_eq!(reference.len(), 32);

    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let prefs = tempfile::tempdir().ok().expect("isolated config");
    let mut editor = mapping::Editor::at(Some(prefs.path().join("mappings.json")));
    editor
        .save_test_native(
            mapping::TableKey::native(&path, "", sheet),
            BTreeMap::from([("Domain".into(), mapping::Rule::Id)]),
        )
        .ok()
        .expect("isolated mapping");
    app.multi_search.lead.field_editor = editor;
    let ctx = egui::Context::default();
    let scope = FieldScope {
        table: sheet.into(),
        column: "Domain".into(),
        ..FieldScope::default()
    };
    let draft = reference
        .iter()
        .map(|(value, _)| value.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let start = Instant::now();
    start_native_xlsx_batch(&mut app, &ctx, &path, &draft, batch::Mode::Exact, scope);
    wait_lead_for(&mut app, &ctx, Duration::from_secs(85));
    let search_us = start.elapsed().as_micros();

    let result = app
        .multi_search
        .lead
        .batch
        .result
        .as_ref()
        .expect("Excel benchmark result");
    assert_eq!(result.lanes.len(), 1);
    assert_eq!(result.lanes[0].tables, 1);
    assert!(!result.lanes[0].partial);
    #[cfg(unix)]
    let mut opens = Vec::new();
    #[cfg(unix)]
    let control = Control::default();
    for (slot, (term, row)) in reference.iter().enumerate() {
        let summary = result.summary(slot);
        assert_eq!(summary.status, batch::Status::Found);
        assert!(summary.hits[0].value == *term && summary.hits[0].path == path);
        let hit = summary.hits[0];
        assert_eq!(hit.scan_row, Some(*row));
        assert!(*row > 32);
        #[cfg(unix)]
        {
            let Some(origin::Anchor::Xlsx(bookmark)) = &hit.origin else {
                panic!("real Excel match missing its physical worksheet record");
            };
            // Independently reopen every fourth result; each read starts
            // from a fresh workbook reader and streams the compressed sheet.
            if slot % 4 == 0 {
                let started = Instant::now();
                let record = bookmark.read_checked(&control, sheet, &hit.column).unwrap();
                opens.push(started.elapsed().as_micros());
                assert_eq!(
                    record.table.get(0, record.column).unwrap().to_string(),
                    *term
                );
                assert!(!record.cached_formula);
            }
        }
        #[cfg(not(unix))]
        assert!(hit.origin.is_none());
    }
    #[cfg(unix)]
    {
        assert_eq!(opens.len(), 8);
        opens.sort_unstable();
        let pct = |percent: usize| opens[(opens.len() * percent).div_ceil(100) - 1];
        println!(
            "\ninputs=32 scanned_rows={rows} witnesses=32 beyond_page=32 verified_records={} search_us={search_us} regular_import_us={regular_us} origin_p50_us={} origin_p95_us={}",
            opens.len(),
            pct(50),
            pct(95)
        );
    }
    #[cfg(not(unix))]
    println!(
        "inputs=32 scanned_rows={rows} witnesses=32 beyond_page=32 search_us={search_us} regular_import_us={regular_us}"
    );
}

#[test]
fn xlsx_field_catalogue_limits_total_expanded_shared_labels() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wide.xlsx");
    let mut book = rust_xlsxwriter::Workbook::new();
    let label = "X".repeat(32_767);
    for name in ["North", "South", "West"] {
        let sheet = book.add_worksheet();
        sheet.set_name(name).unwrap();
        for col in 0..200 {
            sheet.write_string(0, col, &label).unwrap();
        }
    }
    book.save(&path).unwrap();
    assert!(std::fs::metadata(&path).unwrap().len() < 1_000_000);
    let error = mapping::catalogue(&path).unwrap_err();
    assert_eq!(
        error.to_string(),
        "Excel field catalogue exceeds its size limit."
    );
}

#[test]
fn xlsx_fast_named_lookup_and_numbered_fallback_match_full_layout() {
    use dbmaster::formats::{FormatReader, excel_reader::ExcelReader};
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("shifted.xlsx");
    let mut book = rust_xlsxwriter::Workbook::new();
    let sheet = book.add_worksheet();
    sheet.write_string(0, 4, "lead_id").unwrap(); // E1 is the only header.
    sheet.write_string(12, 0, "synthetic-007").unwrap(); // A now defines the left bound.
    sheet.write_string(12, 4, "00077").unwrap();
    book.save(&path).unwrap();
    let reference = ExcelReader.read_table(&path, "Sheet1").unwrap();
    assert_eq!(reference.columns[0].name, "Column1");
    assert_eq!(reference.columns[4].name, "lead_id");

    let named = run_search(vec![path.clone()], "00077", &Control::default(), |_| {}).unwrap();
    assert_eq!(named.hits.len(), 1);
    assert_eq!(
        (&*named.hits[0].column, named.hits[0].scan_row),
        ("lead_id", Some(12))
    );

    let mut editor = mapping::Editor::at(Some(d.path().join("mappings.json")));
    editor
        .save_test_native(
            mapping::TableKey::native(&path.canonicalize().unwrap(), "", "Sheet1"),
            BTreeMap::from([("Column1".into(), mapping::Rule::Id)]),
        )
        .unwrap();
    let result = run_scoped(
        vec![path],
        "synthetic-007",
        &Control::default(),
        &FieldScope::default(),
        &editor.mappings,
        None,
        |_| {},
    )
    .unwrap();
    assert_eq!(result.hits.len(), 1);
    assert_eq!(
        (&*result.hits[0].column, result.hits[0].scan_row),
        ("Column1", Some(12))
    );
}

pub(super) fn parquet_lead_fixture() -> (tempfile::TempDir, PathBuf) {
    use arrow::array::{ArrayRef, RecordBatch, StringArray, UInt64Array};
    use arrow::datatypes::{DataType, Field, Schema};
    use parquet::{arrow::ArrowWriter, file::properties::WriterProperties};
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("prospects.parquet");
    let schema = Arc::new(Schema::new(vec![
        Field::new("id", DataType::Utf8, true),
        Field::new("record_id", DataType::UInt64, true),
        Field::new("email", DataType::Utf8, true),
        Field::new("company_name", DataType::Utf8, true),
        Field::new("city", DataType::Utf8, true),
    ]));
    let string = |v: Vec<Option<&str>>| Arc::new(StringArray::from(v)) as ArrayRef;
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![
            string(vec![
                Some("a-01"),
                Some("a-02"),
                None,
                Some("00077"),
                Some("77"),
            ]),
            Arc::new(UInt64Array::from(vec![
                Some(5),
                None,
                Some(11),
                Some(u64::MAX),
                None,
            ])),
            string(vec![
                Some("same@example.org"),
                Some("other@example.org"),
                None,
                Some("  Deep@EXAMPLE.ORG  "),
                Some("same@example.org"),
            ]),
            string(vec![
                Some("Martha Corp"),
                Some("Frida Services"),
                None,
                Some("Martha Corp"),
                Some("Other"),
            ]),
            string(vec![
                Some("Bern"),
                Some("Bonn"),
                None,
                Some("Zürich"),
                Some("Bonn"),
            ]),
        ],
    )
    .unwrap();
    let props = WriterProperties::builder()
        .set_max_row_group_row_count(Some(2))
        .build();
    let mut writer =
        ArrowWriter::try_new(std::fs::File::create(&path).unwrap(), schema, Some(props)).unwrap();
    writer.write(&batch).unwrap();
    writer.close().unwrap();
    (d, path.canonicalize().unwrap())
}

fn start_native_parquet_batch(
    app: &mut OctaApp,
    ctx: &egui::Context,
    path: &std::path::Path,
    draft: &str,
    mode: batch::Mode,
    scope: FieldScope,
) {
    app.open_lead_batch(ctx);
    app.multi_search.lead.batch.draft = draft.into();
    app.multi_search.lead.batch.mode = mode;
    app.multi_search.lead.scope = scope.clone();
    app.multi_search
        .lead
        .start_batch_request(
            vec![path.to_owned()],
            vec![],
            scope,
            BTreeSet::from([SourceKey::Native(path.to_owned())]),
            &app.tabs,
            ctx.clone(),
        )
        .unwrap();
}

#[test]
fn parquet_leads_match_exact_sql_across_row_groups_and_keep_uint64() {
    let (_d, path) = parquet_lead_fixture();
    let before = std::fs::read(&path).unwrap();
    let independent = Connection::open_in_memory().unwrap();
    let path_text = path.to_str().unwrap();
    let checked: i64 = independent.query_row(
        "SELECT COUNT(*) FROM read_parquet(?1) WHERE id = '00077' AND record_id = 18446744073709551615::UBIGINT",
        [path_text], |row| row.get(0),
    ).unwrap();
    assert_eq!(checked, 1);
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let ctx = egui::Context::default();
    let draft = "00077\n77\n18446744073709551615\ndeep@example.org\n0077\nsame@example.org";
    start_native_parquet_batch(
        &mut app,
        &ctx,
        &path,
        draft,
        batch::Mode::Exact,
        FieldScope::default(),
    );
    wait_lead(&mut app, &ctx);
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    assert_eq!(result.lanes.len(), 1);
    assert_eq!(result.lanes[0].tables, 1);
    assert!(!result.lanes[0].partial);
    for (slot, (value, field, row)) in [
        ("00077", "id", 3),
        ("77", "id", 4),
        ("18446744073709551615", "record_id", 3),
        ("Deep@EXAMPLE.ORG", "email", 3),
    ]
    .into_iter()
    .enumerate()
    {
        let summary = result.summary(slot);
        assert_eq!(summary.status, batch::Status::Found);
        let hit = summary.hits[0];
        assert_eq!(
            (&*hit.value, &*hit.column, hit.scan_row),
            (value, field, Some(row))
        );
        assert_eq!((&*hit.table, &hit.path), ("prospects.parquet", &path));
        assert_eq!(
            matches!(hit.origin, Some(origin::Anchor::Parquet(_))),
            cfg!(unix)
        );
        assert!(hit.tab.is_none());
    }
    assert_eq!(result.summary(4).status, batch::Status::Missing);
    assert_eq!(result.summary(5).status, batch::Status::Ambiguous);
    assert_eq!(
        result
            .summary(5)
            .hits
            .iter()
            .filter_map(|hit| hit.scan_row)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([0, 4])
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn parquet_leads_fuzzy_rules_read_the_same_physical_row() {
    use details::Facet::{City, Company};
    let (_d, path) = parquet_lead_fixture();
    let scope = FieldScope {
        table: "prospects.parquet".into(),
        column: "COMPANY_NAME".into(),
        criteria: details::Criteria {
            rule: Some(and_rule(vec![
                leaf(Company, "Martha Corp"),
                leaf(City, "Zurich"),
            ])),
            ..Default::default()
        },
        ..Default::default()
    };
    let result = run_scoped(
        vec![path.clone()],
        "Marhta Corp",
        &Control::default(),
        &scope,
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert!(result.finished && result.errors.is_empty());
    assert_eq!(result.hits.len(), 1);
    let hit = &result.hits[0];
    assert_eq!(
        (&*hit.table, &*hit.column, hit.distance, hit.rule_mask),
        ("prospects.parquet", "company_name", 1, 3)
    );
    assert_eq!(hit.scan_row, Some(3));
    assert_eq!(
        matches!(hit.origin, Some(origin::Anchor::Parquet(_))),
        cfg!(unix)
    );

    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let ctx = egui::Context::default();
    start_native_parquet_batch(
        &mut app,
        &ctx,
        &path,
        "Frdia Services",
        batch::Mode::Company,
        FieldScope::default(),
    );
    wait_lead(&mut app, &ctx);
    let result = app
        .multi_search
        .lead
        .batch
        .result
        .as_ref()
        .unwrap()
        .summary(0);
    assert_eq!(result.status, batch::Status::Found);
    assert_eq!(
        (result.hits[0].distance, result.hits[0].scan_row),
        (1, Some(1))
    );
}

#[test]
fn parquet_leads_panel_uses_full_file_but_legacy_template_and_edits_keep_page_scope() {
    let (_d, path) = parquet_lead_fixture();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(path.clone());
    let tab = app.active_tab;
    assert_eq!(app.tabs[tab].table.format_name.as_deref(), Some("Parquet"));
    app.tabs[tab].table.rows.truncate(1);
    app.tabs[tab].table.total_rows = Some(5);
    app.tabs[tab].bg_can_load_more = true;
    let key = SourceKey::Loaded(app.tabs[tab].id.0);
    let ctx = egui::Context::default();

    let configured = LeadLookup::default();
    let original_tab = BTreeMap::from([(key.clone(), ("Original tab".into(), path.clone()))]);
    let old = configured
        .snapshot_preset(
            "00077",
            &original_tab,
            &presets::Catalogue::new(&app.tabs, &original_tab),
        )
        .unwrap();
    app.multi_search.lead.apply_preset(
        &mut app.multi_search.query,
        presets::Template {
            name: "Original page binding".into(),
            search: old,
        },
    );
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    assert!(
        app.multi_search.lead.snapshot.finished && app.multi_search.lead.snapshot.hits.is_empty()
    );
    assert_eq!(
        app.multi_search.lead.submitted_sources,
        BTreeSet::from([key.clone()])
    );

    app.multi_search.lead.preset_scope = None;
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let hits = &app.multi_search.lead.snapshot.hits;
    assert_eq!(hits.len(), 1);
    assert_eq!((hits[0].tab, hits[0].scan_row), (None, Some(3)));
    assert_eq!(app.tabs[tab].table.rows.len(), 1);

    app.tabs[tab]
        .table
        .set(0, 0, dbmaster::data::CellValue::String("local-edit".into()));
    app.multi_search.query = "local-edit".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let out = &app.multi_search.lead.snapshot;
    assert!(out.finished && out.tables.is_empty());
    assert_eq!(out.hits.len(), 1);
    assert_eq!(
        (out.hits[0].tab, out.hits[0].value.as_str()),
        (Some(app.tabs[tab].id.0), "local-edit")
    );
    assert!(out.loaded[&app.tabs[tab].id.0].partial);
}

#[test]
fn parquet_leads_withdraw_changed_evidence_before_delivery() {
    let (_d, path) = parquet_lead_fixture();
    let mut snapshot =
        run_search(vec![path.clone()], "00077", &Control::default(), |_| {}).unwrap();
    assert!(snapshot.finished);
    assert_eq!(snapshot.hits.len(), 1);
    assert_eq!(snapshot.native_bindings.len(), 1);
    std::fs::write(&path, b"source replaced").unwrap();
    snapshot.deliver_native(None);
    assert!(snapshot.hits.is_empty() && snapshot.tables.is_empty());
    assert!(snapshot.native_files_failed.contains(&path));
}

#[test]
fn parquet_leads_report_unsupported_identity_type_as_incomplete() {
    use arrow::array::{ArrayRef, BinaryArray, RecordBatch, StringArray};
    use arrow::datatypes::{DataType, Field, Schema};
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("typed.parquet");
    let schema = Arc::new(Schema::new(vec![
        Field::new("id", DataType::Utf8, false),
        Field::new("record_id", DataType::Binary, false),
    ]));
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![
            Arc::new(StringArray::from(vec!["valid-id"])) as ArrayRef,
            Arc::new(BinaryArray::from_vec(vec![b"hidden-binary" as &[u8]])),
        ],
    )
    .unwrap();
    let mut writer =
        parquet::arrow::ArrowWriter::try_new(std::fs::File::create(&path).unwrap(), schema, None)
            .unwrap();
    writer.write(&batch).unwrap();
    writer.close().unwrap();
    let path = path.canonicalize().unwrap();

    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let ctx = egui::Context::default();
    start_native_parquet_batch(
        &mut app,
        &ctx,
        &path,
        "valid-id\nhidden-binary\nabsent",
        batch::Mode::Exact,
        FieldScope::default(),
    );
    wait_lead(&mut app, &ctx);
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    assert_eq!(result.summary(0).status, batch::Status::Found);
    assert!(result.summary(0).partial);
    for slot in 1..3 {
        let summary = result.summary(slot);
        assert_eq!(summary.status, batch::Status::Unchecked);
        assert!(summary.hits.is_empty() && summary.partial);
    }
}

#[test]
#[ignore = "opt-in read-only benchmark; temporary private projection, counts and timings only"]
#[cfg(unix)]
fn benchmark_real_native_parquet_leads() {
    let source =
        PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").expect("benchmark fixture"));
    let source = source.canonicalize().ok().expect("benchmark source");
    let before = origin::SourceVersion::read(&source)
        .ok()
        .expect("benchmark source metadata");
    let dir = tempfile::tempdir()
        .ok()
        .expect("private temporary directory");
    let path = dir.path().join("ids.parquet");
    let path_arg = path.to_str().expect("temporary path encoding").to_owned();
    let conn = Connection::open_with_flags(
        &source,
        Config::default().access_mode(AccessMode::ReadOnly).unwrap(),
    )
    .ok()
    .expect("read-only benchmark connection");
    conn.execute_batch("SET threads=2; SET preserve_insertion_order=true;")
        .ok()
        .expect("benchmark settings");
    let rows: usize = conn
        .query_row("SELECT COUNT(*) FROM main.leads", [], |row| row.get(0))
        .ok()
        .expect("source row count");
    assert_eq!(rows, 12_010_444);
    let pool: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT DISTINCT id FROM main.leads
             WHERE rowid > (SELECT MAX(rowid)-800 FROM main.leads)
               AND id IS NOT NULL AND length(id) BETWEEN 1 AND 256 AND trim(id) <> ''
               AND NOT contains(id, chr(10)) AND NOT contains(id, chr(13))
             LIMIT 72",
            )
            .ok()
            .expect("reference sample prepare");
        stmt.query_map([], |row| row.get(0))
            .ok()
            .expect("sample query")
            .collect::<Result<Vec<_>, _>>()
            .ok()
            .expect("sample rows")
    };
    assert!(pool.len() >= 32);
    let begin = Instant::now();
    conn.execute_batch(&format!(
        "COPY (SELECT id FROM main.leads) TO '{}' (FORMAT PARQUET, COMPRESSION ZSTD, ROW_GROUP_SIZE 120000)",
        path_arg.replace('\'', "''"),
    )).ok().expect("temporary projection");
    let projection_us = begin.elapsed().as_micros();
    drop(conn);

    let independent = Connection::open_in_memory()
        .ok()
        .expect("independent Parquet connection");
    independent
        .execute_batch("SET threads=2")
        .ok()
        .expect("independent settings");
    let projected_rows: usize = independent
        .query_row(
            "SELECT COUNT(*) FROM read_parquet(?1)",
            [&path_arg],
            |row| row.get(0),
        )
        .ok()
        .expect("independent projection row count");
    assert_eq!(rows, projected_rows);
    let reference = |terms: &[String]| -> Vec<(usize, usize)> {
        let mut stmt = independent
            .prepare(
                "SELECT ordinality-1, COUNT(*) FROM read_parquet(?1) p
             JOIN UNNEST(?2::VARCHAR[]) WITH ORDINALITY AS t(value, ordinality)
               ON encode(p.id) = encode(t.value)
             GROUP BY ordinality ORDER BY ordinality",
            )
            .ok()
            .expect("independent reference prepare");
        let vals = [
            Value::Text(path_arg.clone()),
            Value::List(terms.iter().cloned().map(Value::Text).collect()),
        ];
        stmt.query_map(params_from_iter(vals), |row| Ok((row.get(0)?, row.get(1)?)))
            .ok()
            .expect("independent reference query")
            .collect::<Result<_, _>>()
            .ok()
            .expect("independent reference rows")
    };
    let terms: Vec<_> = reference(&pool)
        .into_iter()
        .filter(|(_, count)| *count == 1)
        .map(|(slot, _)| pool[slot].clone())
        .take(32)
        .collect();
    assert_eq!(terms.len(), 32);
    let begin = Instant::now();
    let reference_counts = reference(&terms);
    let reference_us = begin.elapsed().as_micros();
    assert!(
        reference_counts.len() == 32
            && reference_counts
                .iter()
                .enumerate()
                .all(|(i, row)| *row == (i, 1))
    );
    let first_page: Vec<String> = {
        let mut stmt = independent
            .prepare("SELECT coalesce(id, '') FROM read_parquet(?1) LIMIT 32")
            .unwrap();
        stmt.query_map([&path_arg], |row| row.get(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    assert_eq!(first_page.len(), 32);
    assert!(terms.iter().all(|term| !first_page.contains(term)));
    drop(independent);

    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let mut preview = dbmaster::data::DataTable::empty();
    preview.format_name = Some("Parquet".into());
    preview.columns.push(dbmaster::data::ColumnInfo {
        name: "id".into(),
        data_type: "Utf8".into(),
    });
    preview.rows = first_page
        .into_iter()
        .map(|value| vec![dbmaster::data::CellValue::String(value)])
        .collect();
    app.apply_loaded_table(path.clone(), preview);
    assert_eq!(app.tabs[0].table.row_count(), 32);
    let ctx = egui::Context::default();
    let begin = Instant::now();
    start_native_parquet_batch(
        &mut app,
        &ctx,
        &path,
        &terms.join("\n"),
        batch::Mode::Exact,
        FieldScope::default(),
    );
    wait_lead_for(&mut app, &ctx, Duration::from_secs(85));
    let search_us = begin.elapsed().as_micros();
    let result = app
        .multi_search
        .lead
        .batch
        .result
        .as_ref()
        .expect("benchmark result");
    assert_eq!(result.lanes.len(), 1);
    assert!(!result.lanes[0].partial);
    let mut witnesses = Vec::new();
    for (slot, term) in result.request.entries.iter().enumerate() {
        let summary = result.summary(slot);
        assert_eq!(summary.status, batch::Status::Found);
        assert!(
            summary.hits[0].value == *term && summary.hits[0].scan_row.is_some_and(|row| row > 32)
        );
        assert!(matches!(
            summary.hits[0].origin,
            Some(origin::Anchor::Parquet(_))
        ));
        witnesses.push(((*summary.hits[0]).clone(), term.to_owned()));
    }
    let mut open_us = Vec::new();
    for (hit, term) in witnesses {
        let started = Instant::now();
        app.begin_lead_origin(hit);
        wait_parquet_record(&mut app, &ctx);
        open_us.push(started.elapsed().as_micros());
        let record = app
            .multi_search
            .lead
            .parquet_origin
            .as_ref()
            .unwrap()
            .record
            .as_ref()
            .unwrap();
        assert_eq!(record.omitted, 0);
        assert!(record.table.get(0, record.column).is_some_and(
            |cell| matches!(cell, dbmaster::data::CellValue::String(value) if value == &term)
        ));
    }
    open_us.sort_unstable();
    let bytes = std::fs::metadata(&path).unwrap().len();
    before.check(&source).ok().expect("source unchanged");
    dir.close()
        .ok()
        .expect("private temporary projection removed");
    assert!(!path.exists());
    println!(
        "\ninputs=32 scanned_rows={rows} witnesses=32 beyond_page=32 opened=32 search_us={search_us} projection_us={projection_us} reference_us={reference_us} origin_p50_us={} origin_p95_us={} bytes={bytes}",
        (open_us[15] + open_us[16]) / 2,
        open_us[30],
    );
}

fn company_alias_expan(book: &aliases::Book, query: &str) -> Option<aliases::Expansion> {
    match Query::with_details(query, &details::Criteria::default())
        .unwrap()
        .alias_decision(book)
    {
        aliases::Decision::Unique(expansion) => Some(expansion),
        _ => None,
    }
}

#[test]
fn company_alias_native_preserves_raw_origin_ranking_filters_and_cache_isolation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("companies.duckdb");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE leads (lead_id VARCHAR, company_name VARCHAR, contact_name VARCHAR, city VARCHAR);
         INSERT INTO leads VALUES
          ('Old Harbor', 'Other concern', 'A', 'Bern'),
          ('2', 'New — Holding', 'B', 'Bern'),
          ('3', 'Old Harbor', 'C', 'Bern'),
          ('4', 'Old Harcor', 'D', 'Bern'),
          ('5', 'New Holding', 'New Holding', 'Luzern'),
          ('6', 'Port Legacy', 'F', 'Bern');
         CHECKPOINT;",
    ).unwrap();
    drop(conn);
    let initial = std::fs::read(&path).unwrap();
    let old_name = "Old Harbor";
    let book = aliases::Book::test_groups(&[("New Holding", &[old_name])]);
    let shared = Arc::new(Mutex::new(cache::Cache::default()));
    let lookup = |book: &aliases::Book| {
        let control = Control {
            company_aliases: company_alias_expan(book, old_name),
            ..Control::reusing(shared.clone())
        };
        let result = run_search(vec![path.clone()], old_name, &control, |_| {}).unwrap();
        // The real search worker publishes only completed, clean scans.
        control.publish_native(&result);
        result
    };
    let first = lookup(&book);
    assert!(
        first.finished && first.errors.is_empty(),
        "{:?}",
        first.errors
    );
    let hits = &first.hits;
    assert_eq!(hits[0].role, Role::Id);
    assert_eq!(hits[1].value, "Old Harbor");
    assert!(!hits[1].alias_match);
    let alias = hits
        .iter()
        .find(|h| h.alias_match && h.value == "New — Holding")
        .unwrap();
    assert_eq!(alias.path, path.canonicalize().unwrap());
    assert_eq!(alias.table, r#""main"."leads""#);
    assert_eq!(alias.column, "company_name");
    assert!(matches!(alias.origin, Some(origin::Anchor::Native { .. })));
    assert!(
        hits.iter()
            .all(|h| h.role == Role::Company || !h.alias_match)
    );
    assert!(
        hits.iter().position(|h| h.value == "Old Harcor").unwrap()
            > hits.iter().position(|h| h.alias_match).unwrap()
    );
    let warm = lookup(&book);
    assert!(warm.repeated_native_scans > 0);
    assert_eq!(
        warm.hits.iter().filter(|h| h.alias_match).count(),
        first.hits.iter().filter(|h| h.alias_match).count()
    );
    let edited = aliases::Book::test_groups(&[("Port Legacy", &[old_name])]);
    let changed = lookup(&edited);
    assert!(
        changed
            .hits
            .iter()
            .any(|h| h.alias_match && h.value == "Port Legacy")
    );
    assert!(
        !changed
            .hits
            .iter()
            .any(|h| h.alias_match && h.value.contains("Holding"))
    );
    let colliding =
        aliases::Book::test_groups(&[("New Holding", &[old_name]), ("Port Legacy", &[old_name])]);
    assert!(matches!(
        colliding.resolve(old_name),
        aliases::Decision::Conflict
    ));
    let ambiguous = lookup(&colliding);
    assert!(ambiguous.hits.iter().all(|h| !h.alias_match));
    assert_eq!(ambiguous.hits[0].role, Role::Id);

    let criteria = details::Criteria {
        rule: Some(rules::Rule::Match {
            facet: details::Facet::City,
            term: "Bern".into(),
        }),
        ..Default::default()
    };
    let control = Control {
        company_aliases: company_alias_expan(&book, old_name),
        ..Default::default()
    };
    let scoped = run_scoped(
        vec![path.clone()],
        old_name,
        &control,
        &FieldScope {
            criteria,
            ..Default::default()
        },
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert!(
        scoped.finished && scoped.errors.is_empty(),
        "{:?}",
        scoped.errors
    );
    let aliases: Vec<_> = scoped.hits.iter().filter(|h| h.alias_match).collect();
    assert_eq!(aliases.len(), 1);
    assert_eq!(aliases[0].value, "New — Holding");
    assert_ne!(aliases[0].rule_mask, 0);
    assert_eq!(std::fs::read(path).unwrap(), initial);
}

#[test]
fn company_alias_loaded_uses_same_sql_and_never_extends_email_or_person_primary() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("companies.csv");
    std::fs::write(&path, "company_name,contact_name,email,city\nSüd Werk,Old Forge,old@example.org,Bern\nOld Forge,Someone,other@example.org,Luzern\n").unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(path.clone());
    let book = aliases::Book::test_groups(&[("Süd Werk", &["Old Forge"])]);
    let criteria = details::Criteria {
        rule: Some(rules::Rule::Match {
            facet: details::Facet::City,
            term: "Bern".into(),
        }),
        ..Default::default()
    };
    let q = Query::with_details("Old Forge", &criteria).unwrap();
    let decision = q.alias_decision(&book);
    let aliases::Decision::Unique(expansion) = &decision else {
        panic!("no alias expansion")
    };
    let q = q.with_company_aliases(Some(expansion));
    let target = loaded::Target::from_tab(&app.tabs[app.active_tab], &mapping::Mappings::default());
    let (hits, incomplete) =
        loaded::model_preview(&app.tabs, &BTreeMap::new(), vec![target], &q, false).unwrap();
    assert!(incomplete.is_empty());
    let found = hits.iter().find(|h| h.alias_match).unwrap();
    assert_eq!(found.role, Role::Company);
    assert_eq!(found.value, "Süd Werk");
    assert_eq!(found.column, "company_name");
    assert_ne!(found.rule_mask, 0);
    assert_eq!(found.scan_row, Some(0));
    assert!(evidence_label(found, false).contains(&dbmaster::i18n::t("lead_alias.hit")));
    let email = Query::with_details("old@example.org", &criteria).unwrap();
    assert_eq!(email.alias_decision(&book), aliases::Decision::None);
    let person = details::Criteria {
        person: "Old Forge".into(),
        ..Default::default()
    };
    let person = Query::with_details("", &person).unwrap();
    assert_eq!(person.alias_decision(&book), aliases::Decision::None);
}

#[test]
#[ignore = "opt-in read-only benchmark; prints counts and timings only"]
fn benchmark_real_lead_company_aliases() {
    let db = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap());
    let before = origin::SourceVersion::read(&db).unwrap();
    let conn = open(&db).unwrap();
    let canonical: String = conn.query_row(
        "SELECT company_name FROM leads WHERE regexp_full_match(company_name, '[A-Za-z]{6,12}') LIMIT 1",
        [], |row| row.get(0),
    ).unwrap();
    drop(conn);
    let raw = "Dbmaster Preview Catalog Spelling";
    let book = aliases::Book::test_groups(&[(
        &canonical,
        &[
            raw,
            "Dbmaster Reserved Secondary Spelling",
            "Dbmaster Reserved Former Name",
        ],
    )]);
    let fields = FieldScope {
        criteria: details::Criteria {
            company: raw.into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let matcher = Query::with_details("", &fields.criteria)
        .unwrap()
        .alias_decision(&book);
    let aliases::Decision::Unique(expansion) = matcher else {
        panic!("fixture alias not resolved")
    };
    for (serial, active) in [false, true, true, false].into_iter().enumerate() {
        let control = Control {
            company_aliases: active.then(|| expansion.clone()),
            ..Default::default()
        };
        let start = Instant::now();
        let result = run_scoped(
            vec![db.clone()],
            "",
            &control,
            &fields,
            &mapping::Mappings::default(),
            None,
            |_| {},
        )
        .unwrap();
        assert!(
            result.finished && result.errors.is_empty(),
            "source search incomplete"
        );
        let aliases = result.hits.iter().filter(|hit| hit.alias_match).count();
        assert_eq!(aliases > 0, active);
        assert!(
            result
                .hits
                .iter()
                .filter(|h| h.alias_match)
                .all(|h| h.role == Role::Company && h.origin.is_some())
        );
        println!(
            "series={} aliases_enabled={active} elapsed_ms={} alias_hits={aliases} hits={} tables={}",
            serial + 1,
            start.elapsed().as_millis(),
            result.hits.len(),
            result.tables.len()
        );
    }
    assert!(before.check(&db).is_ok(), "benchmark source was modified");
}

fn run_typed_leads(paths: Vec<PathBuf>, input: &str, target: Option<details::Facet>) -> Snapshot {
    run_scoped(
        paths,
        input,
        &Control::default(),
        &FieldScope {
            target,
            ..Default::default()
        },
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap()
}

#[test]
fn lead_target_is_applied_before_top_n_across_native_tables() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("typed.duckdb");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE companies AS
           SELECT i AS lead_id, 'COMMON'::VARCHAR AS company_name FROM range(80) r(i);
         CREATE TABLE contacts (contact_name VARCHAR, city VARCHAR, email VARCHAR);
         INSERT INTO contacts VALUES
            ('COMMON', 'München', 'lead@example.test'),
            ('MÜNCHEN', 'Munhcen', 'typo@example.test');
         CHECKPOINT;",
    )
    .unwrap();
    drop(conn);
    let all = run_typed_leads(vec![path.clone()], "COMMON", None);
    assert!(all.finished && all.errors.is_empty());
    assert_eq!(all.hits.len(), MAX_HITS);
    assert!(all.hits.iter().all(|hit| hit.role == Role::Company));

    let people = run_typed_leads(vec![path.clone()], "COMMON", Some(details::Facet::Person));
    assert!(people.finished && people.errors.is_empty());
    assert_eq!(people.hits.len(), 1);
    assert_eq!(people.hits[0].role, Role::Person);
    assert_eq!(people.hits[0].table, r#""main"."contacts""#);
    assert!(people.hits[0].origin.is_some());

    let places = run_typed_leads(vec![path.clone()], "MUNCHEN!", Some(details::Facet::City));
    assert!(places.finished && places.errors.is_empty());
    assert_eq!(
        places.hits.len(),
        1,
        "city differs only by normalized punctuation or accent, never by edits"
    );
    assert_eq!(places.hits[0].role, Role::City);
    assert_eq!(places.hits[0].value, "München");
    assert_eq!(places.hits[0].distance, 0);

    let exact = run_typed_leads(vec![path], "lead@example.test", None);
    assert_eq!(exact.hits[0].role, Role::Email);
}

#[test]
fn lead_target_uses_selected_detail_and_restricts_rule_witnesses_without_rewriting_rules() {
    use details::Facet::{City, Company, Person};
    let scope = FieldScope {
        target: Some(Company),
        criteria: details::Criteria {
            person: "Anja".into(),
            company: "Werke".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let q = Query::for_scope("", &scope).unwrap();
    assert_eq!(q.text, "Werke");
    assert_eq!(q.primary, Some(Company));
    assert_eq!(q.conditions, [(Person, "Anja")]);

    let scope = FieldScope {
        target: Some(City),
        criteria: details::Criteria {
            company: "Werke".into(),
            rule: Some(or_rule(vec![leaf(Person, "Anja"), leaf(City, "Bern")])),
            ..Default::default()
        },
        ..Default::default()
    };
    let q = Query::for_scope("", &scope).unwrap();
    assert!(q.rules_only);
    assert_eq!(q.conditions, [(Company, "Werke")]);
    assert!(q.accepts(Phase::Similar, Role::City));
    assert!(!q.accepts(Phase::Similar, Role::Person));
    assert_eq!(q.check_facets, [Person, Company, City]);
    let invalid = FieldScope {
        target: Some(Company),
        ..scope
    };
    assert!(
        Query::for_scope("", &invalid).is_ok(),
        "company detail is promoted to the primary phrase"
    );
    let invalid = FieldScope {
        target: Some(Company),
        criteria: details::Criteria {
            rule: Some(leaf(Person, "Anja")),
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(Query::for_scope("", &invalid).is_err());
    let invalid = FieldScope {
        target: Some(City),
        criteria: details::Criteria {
            person: "Anja".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    assert!(Query::for_scope("", &invalid).is_err());
}

#[test]
fn lead_target_keyboard_selects_locations_and_restores_all_for_loaded_sources() {
    use egui::accesskit::{Action, ActionRequest, TreeId};

    fn frame(app: &mut OctaApp, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 900.0),
                )),
                events,
                ..Default::default()
            },
            |ui| app.render_lead_lookup(ui),
        );
        out.textures_delta.clear();
        out
    }

    fn choose(app: &mut OctaApp, ctx: &egui::Context, target: Option<details::Facet>) {
        let tree = frame(app, ctx, vec![])
            .platform_output
            .accesskit_update
            .unwrap();
        let wanted = target_title(target);
        // The separate result filter also has an All control once results
        // exist. The type selector is earlier in the form, before the query.
        let id = tree
            .nodes
            .iter()
            .find(|(_, n)| {
                n.label() == Some(wanted.as_str())
                    && n.supports_action(Action::Focus)
                    && n.role() == egui::accesskit::Role::RadioButton
            })
            .expect("focusable result type")
            .0;
        let focused = frame(
            app,
            ctx,
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Focus,
                target_tree: TreeId::ROOT,
                target_node: id,
                data: None,
            })],
        );
        assert_eq!(focused.platform_output.accesskit_update.unwrap().focus, id);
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
        assert_eq!(app.multi_search.lead.scope.target, target);
        assert!(
            app.multi_search.lead.rx.is_none(),
            "choosing a type should not run a search"
        );
    }

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source.csv");
    std::fs::write(
        &path,
        "company_name,contact_name,city,email
Bern,Bern,Bérn!,lead@example.test
Rome,Rom,Brne,other@example.test
",
    )
    .unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(path.clone());
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    frame(&mut app, &ctx, vec![]);
    choose(&mut app, &ctx, Some(details::Facet::City));
    app.multi_search.query = "Bern".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let hits = &app.multi_search.lead.snapshot.hits;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].role, Role::City);
    assert_eq!(hits[0].value, "Bérn!");
    assert_eq!(hits[0].scan_row, Some(0));
    choose(&mut app, &ctx, None);
    app.multi_search.query = "lead@example.test".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    assert_eq!(app.multi_search.lead.snapshot.hits[0].role, Role::Email);
}

#[test]
fn lead_target_is_shared_by_the_native_sqlite_projection() {
    let (_dir, path) = sqlite_lead_fixture();
    let source_before = std::fs::read(&path).unwrap();
    let out = run_typed_leads(vec![path.clone()], "Zurich", Some(details::Facet::City));
    assert!(out.finished && out.errors.is_empty(), "{:?}", out.errors);
    assert!(!out.hits.is_empty());
    assert!(out.hits.iter().all(|hit| hit.role == Role::City
        && hit.distance == 0
        && hit.tab.is_none()
        && hit.path == path.canonicalize().unwrap()
        && hit.column.eq_ignore_ascii_case("city")));
    assert_eq!(std::fs::read(path).unwrap(), source_before);
}

#[test]
#[ignore = "opt-in read-only benchmark; prints counts and timings only"]
fn benchmark_real_lead_target_company() {
    let db = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap());
    let before = origin::SourceVersion::read(&db).unwrap();
    let conn = open(&db).unwrap();
    let raw: String = conn.query_row(
        "SELECT company_name FROM leads WHERE regexp_full_match(company_name, '[A-Za-z]{6,12}') LIMIT 1",
        [], |row| row.get(0),
    ).unwrap();
    drop(conn);
    let mut letters: Vec<_> = raw.chars().collect();
    let i = (0..letters.len() - 1)
        .find(|&i| letters[i] != letters[i + 1])
        .unwrap();
    letters.swap(i, i + 1);
    let needle: String = letters.into_iter().collect();
    for (serial, scoped) in [false, true, true, false].into_iter().enumerate() {
        let start = Instant::now();
        let out = run_typed_leads(
            vec![db.clone()],
            &needle,
            scoped.then_some(details::Facet::Company),
        );
        assert!(
            out.finished && out.errors.is_empty(),
            "source search incomplete"
        );
        let matches = out
            .hits
            .iter()
            .filter(|hit| hit.role == Role::Company && hit.distance == 1 && hit.origin.is_some())
            .count();
        assert!(
            matches > 0,
            "expected company with verified source not found"
        );
        if scoped {
            assert!(out.hits.iter().all(|hit| hit.role == Role::Company));
        }
        println!(
            "series={} typed_company={scoped} elapsed_ms={} proven_typos={matches} hits={} tables={}",
            serial + 1,
            start.elapsed().as_millis(),
            out.hits.len(),
            out.tables.len()
        );
    }
    assert!(before.check(&db).is_ok(), "benchmark source was modified");
}

#[test]
#[cfg(unix)]
fn verified_contact_keyboard_checks_then_confirms_and_rejects_a_changed_peer_source() {
    use egui::accesskit::{Action, ActionRequest, NodeId, Role as AxRole, TreeId};

    fn frame(app: &mut OctaApp, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 980.0),
                )),
                events,
                ..Default::default()
            },
            |ui| app.render_lead_lookup(ui),
        );
        out.textures_delta.clear();
        out
    }

    fn button(out: &egui::FullOutput, label: &str) -> Option<NodeId> {
        out.platform_output
            .accesskit_update
            .as_ref()?
            .nodes
            .iter()
            .find_map(|(id, node)| {
                (node.role() == AxRole::Button
                    && node.label() == Some(label)
                    && node.supports_action(Action::Focus)
                    && !node.is_disabled())
                .then_some(*id)
            })
    }

    fn focus(id: NodeId) -> egui::Event {
        egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
        })
    }

    fn enter(pressed: bool) -> egui::Event {
        egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    for peer_changes in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("recipient.sqlite");
        let peer = dir.path().join("peer.sqlite");
        for (path, email) in [
            (&source, "receiver@example.test"),
            (&peer, "other@example.test"),
        ] {
            let conn = rusqlite::Connection::open(path).unwrap();
            conn.execute_batch("CREATE TABLE leads (id INTEGER PRIMARY KEY, email TEXT);")
                .unwrap();
            conn.execute("INSERT INTO leads VALUES (700007, ?1)", [email])
                .unwrap();
        }
        let source_before = std::fs::read(&source).unwrap();
        let peer_before = std::fs::read(&peer).unwrap();
        let mut app = OctaApp::new(
            vec![],
            Default::default(),
            dbmaster::ui::settings::IconVariant::Rose,
        );
        app.load_table(source.clone(), "leads".into(), Some("SQLite"));
        app.load_table(peer.clone(), "leads".into(), Some("SQLite"));
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        app.multi_search.query = "receiver@example.test".into();
        submit_from_panel(&mut app, &ctx);
        wait_lead(&mut app, &ctx);

        let lead = &app.multi_search.lead;
        assert!(lead.contact_scope_current(&lead.submitted_sources, &app.tabs));
        assert_eq!(lead.snapshot.hits.len(), 1);
        assert!(lead.contact_dispatched.is_empty());

        let action = dbmaster::i18n::t("lead_contact.action");
        let initial = frame(&mut app, &ctx, vec![]);
        let start = button(&initial, &action).expect("keyboard-accessible contact check");
        let focused = frame(&mut app, &ctx, vec![focus(start)]);
        assert_eq!(
            focused.platform_output.accesskit_update.unwrap().focus,
            start
        );
        let mut out = frame(&mut app, &ctx, vec![enter(true)]);
        assert!(app.multi_search.lead.contact_dispatched.is_empty());
        let open = dbmaster::i18n::t("lead_contact.open");
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut confirm = button(&out, &open);
        let mut recipient_visible = false;
        while confirm.is_none() && Instant::now() < deadline {
            out = frame(&mut app, &ctx, vec![enter(false)]);
            recipient_visible |= out.shapes.iter().any(|shape| matches!(
                &shape.shape, egui::Shape::Text(text) if text.galley.text() == "receiver@example.test"));
            confirm = button(&out, &open);
            std::thread::sleep(Duration::from_millis(5));
        }
        let confirm = confirm.expect("explicit confirmation appears after row verification");
        assert!(recipient_visible || out.shapes.iter().any(|shape| matches!(
            &shape.shape, egui::Shape::Text(text) if text.galley.text().contains("receiver@example.test"))));
        let focused = frame(&mut app, &ctx, vec![focus(confirm)]);
        assert_eq!(
            focused.platform_output.accesskit_update.unwrap().focus,
            confirm
        );
        assert!(app.multi_search.lead.contact_dispatched.is_empty());

        if peer_changes {
            let conn = rusqlite::Connection::open(&peer).unwrap();
            conn.execute("UPDATE leads SET email='receiver@example.test'", [])
                .unwrap();
        }
        frame(&mut app, &ctx, vec![enter(true)]);
        frame(&mut app, &ctx, vec![enter(false)]);
        if peer_changes {
            assert!(app.multi_search.lead.contact_dispatched.is_empty());
            assert_ne!(std::fs::read(&peer).unwrap(), peer_before);
        } else {
            assert_eq!(
                app.multi_search.lead.contact_dispatched,
                ["mailto:receiver@example.test"]
            );
            assert_eq!(std::fs::read(&peer).unwrap(), peer_before);
        }
        assert_eq!(std::fs::read(&source).unwrap(), source_before);
        assert_eq!(app.tabs.len(), 2);
    }
}

#[test]
fn loaded_fuzzy_batch_spelling_reserve_keeps_both_witnesses_and_opens_alternative() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("names.csv");
    let long = format!("Bob{}Jones", "-".repeat(256));
    let long_variant = format!("Bob{}Jonas", "-".repeat(256));
    let csv = format!("full_name,city\nAnne Marie,Bonn\nAnne Marie,Kiel\nAnne-Marie,Berlin\n{long},Bonn\n{long},Kiel\n{long_variant},Berlin\n");
    std::fs::write(&path, &csv).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(path.clone());
    let ctx = egui::Context::default();
    app.open_lead_batch(&ctx);
    let target = loaded::Target::from_tab(&app.tabs[0], &mapping::Mappings::default());
    let sources = BTreeSet::from([SourceKey::Loaded(app.tabs[0].id.0)]);
    app.multi_search.lead.batch.mode = batch::Mode::Person;
    app.multi_search.lead.batch.draft = "Anne Marie\nBob Jones".into();
    app.multi_search
        .lead
        .start_batch_request(
            Vec::<PathBuf>::new(),
            vec![target],
            FieldScope::default(),
            sources,
            &app.tabs,
            ctx.clone(),
        )
        .unwrap();
    wait_lead(&mut app, &ctx);
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    let mut alternates = Vec::new();
    for (slot, (primary_raw, other_raw)) in
        [("Anne Marie", "Anne-Marie"), (&long, &long_variant)].into_iter().enumerate()
    {
        let summary = result.summary(slot);
        assert_eq!(summary.status, batch::Status::Ambiguous);
        let row = slot * 3;
        assert_eq!(summary.hits.iter().map(|h| h.scan_row).collect::<Vec<_>>(), [Some(row), Some(row+1)]);
        let primary: String = primary_raw.chars().take(256).collect();
        assert!(summary.hits.iter().all(|h| h.value == primary));
        let other = summary.alternative_spelling.expect("another original spelling");
        assert_eq!(other.raw, other_raw);
        assert_eq!(other.hit.distance, slot as u32);
        assert_eq!(other.hit.path, path);
        assert!(matches!(other.hit.origin, Some(origin::Anchor::Loaded(_))));
        alternates.push(other.hit.clone());
    }
    for (slot, other) in alternates.into_iter().enumerate() {
        app.begin_lead_origin(other);
        app.poll_lead_origin(&ctx);
        assert_eq!(app.tabs[app.active_tab].table_state.selected_cell, Some((slot*3+2,0)));
    }
    assert_eq!(std::fs::read_to_string(path).unwrap(), csv);
}

#[test]
fn loaded_batch_unicode_emails_keep_exact_originals_without_folding_accents() {
    let dir = tempfile::tempdir().unwrap();
    let paths = [dir.path().join("europe.csv"), dir.path().join("ascii.csv")];
    let records = [
        "email,id\nKai@EXAMPLE.test,A\nÄNNE@MÜNCHEN.example,B\n",
        "email,id\nkate@example.test,C\nalex@korp.example,D\n",
    ];
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    for (path, data) in paths.iter().zip(records) {
        std::fs::write(path, data).unwrap();
        app.load_file(path.clone());
    }
    let ctx = egui::Context::default();
    let run = |app: &mut OctaApp, draft: &str| {
        let targets = app
            .tabs
            .iter()
            .map(|tab| loaded::Target::from_tab(tab, &mapping::Mappings::default()))
            .collect();
        let sources = app
            .tabs
            .iter()
            .map(|tab| SourceKey::Loaded(tab.id.0))
            .collect();
        app.open_lead_batch(&ctx);
        app.multi_search.lead.batch.draft = draft.into();
        app.multi_search
            .lead
            .start_batch_request(
                Vec::<PathBuf>::new(),
                targets,
                FieldScope::default(),
                sources,
                &app.tabs,
                ctx.clone(),
            )
            .unwrap();
        wait_lead(app, &ctx);
    };
    let evidence = |result: &batch::ResultSet, slot, value: &str, path: &std::path::Path| {
        let summary = result.summary(slot);
        assert_eq!(summary.status, batch::Status::Found);
        assert_eq!(summary.hits.len(), 1);
        let hit = summary.hits[0];
        assert_eq!(hit.role, Role::Email);
        assert_eq!(hit.distance, 0);
        assert_eq!((hit.value.as_str(), hit.path.as_path()), (value, path));
        assert!(
            matches!(hit.origin, Some(origin::Anchor::Loaded(_))),
            "exact E-mail hit lost its row"
        );
        hit.clone()
    };
    // ASCII-only input still finds the Unicode Kelvin sign with evidence.
    run(&mut app, "kai@example.test");
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    let hit = evidence(result, 0, "Kai@EXAMPLE.test", &paths[0]);
    assert!(contact::Offer::batch(result, 0).is_none());
    app.begin_lead_origin(hit);
    app.poll_lead_origin(&ctx);
    assert_eq!(
        app.tabs[app.active_tab].table_state.selected_cell,
        Some((0, 0))
    );

    // Isolate Unicode in the local part from the conservative domain
    // fallback. The ASCII row needs a witness in this one-needle batch too.
    run(&mut app, "Kate@example.test");
    evidence(
        app.multi_search.lead.batch.result.as_ref().unwrap(),
        0,
        "kate@example.test",
        &paths[1],
    );

    run(
        &mut app,
        "\u{a0}änne@münchen.example\u{2002}\nalex@Korp.example\nanne@münchen.example",
    );
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    let original = evidence(result, 0, "ÄNNE@MÜNCHEN.example", &paths[0]);
    evidence(result, 1, "alex@korp.example", &paths[1]);
    assert_eq!(result.summary(2).status, batch::Status::Missing);
    assert!(result.summary(2).hits.is_empty());
    assert!(contact::Offer::batch(result, 0).is_none());
    app.begin_lead_origin(original);
    app.poll_lead_origin(&ctx);
    assert_eq!(
        app.tabs[app.active_tab].table_state.selected_cell,
        Some((1, 0))
    );
    for (path, expected) in paths.iter().zip(records) {
        assert_eq!(std::fs::read_to_string(path).unwrap(), expected);
    }
}

#[test]
fn verified_contact_for_loaded_batch_captures_mail_proof_and_rejects_later_edits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("contacts.csv");
    std::fs::write(
        &path,
        "email,id\nfixture@example.test,0001\nother@example.test,0002\n",
    )
    .unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(path.canonicalize().unwrap());
    let id = app.tabs[0].id.0;
    let ctx = egui::Context::default();
    app.open_lead_batch(&ctx);
    let target = loaded::Target::from_tab(&app.tabs[0], &mapping::Mappings::default());
    let sources = BTreeSet::from([SourceKey::Loaded(id)]);
    app.multi_search.lead.batch.draft = "fixture@example.test".into();
    app.multi_search
        .lead
        .start_batch_request(
            Vec::<PathBuf>::new(),
            vec![target],
            FieldScope::default(),
            sources.clone(),
            &app.tabs,
            ctx.clone(),
        )
        .unwrap();
    wait_lead(&mut app, &ctx);
    let lead = &app.multi_search.lead;
    assert!(lead.contact_scope_current(&sources, &app.tabs));
    let result = lead.batch.result.as_ref().unwrap();
    let hits = result.summary(0);
    assert_eq!(hits.status, batch::Status::Found);
    assert!(matches!(
        hits.hits[0].origin,
        Some(origin::Anchor::Loaded(_))
    ));
    assert!(contact::Offer::batch(result, 0).is_some());
    app.tabs[0].table.set(
        1,
        0,
        dbmaster::data::CellValue::String("fixture@example.test".into()),
    );
    assert!(
        !app.multi_search
            .lead
            .contact_scope_current(&sources, &app.tabs)
    );
    assert!(app.multi_search.lead.contact_dispatched.is_empty());
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "email,id\nfixture@example.test,0001\nother@example.test,0002\n"
    );
}

#[test]
#[cfg(unix)]
fn verified_contact_rejects_same_size_same_mtime_replacement_before_search() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("contacts.csv");
    let other = dir.path().join("replacement.csv");
    let old = "email,id\nfirst@example.test,1\n";
    let new = "email,id\nother@example.test,1\n";
    assert_eq!(old.len(), new.len());
    std::fs::write(&path, old).unwrap();
    let path = path.canonicalize().unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(path.clone());
    let id = app.tabs[0].id.0;
    let original = loaded::Target::from_tab(&app.tabs[0], &mapping::Mappings::default());
    assert!(original.contact_bound() && original.contact_current(&app.tabs));
    let before = crate::app::file_io::file_stamp(&path).unwrap();
    std::fs::write(&other, new).unwrap();
    std::fs::File::open(&other)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(before.0))
        .unwrap();
    std::fs::rename(other, &path).unwrap();
    assert_eq!(crate::app::file_io::file_stamp(&path), Some(before));
    assert_eq!(
        app.tabs[0].table.get(0, 0).unwrap().to_string(),
        "first@example.test"
    );

    let stale = loaded::Target::from_tab(&app.tabs[0], &mapping::Mappings::default());
    assert!(!stale.contact_bound() && !stale.contact_current(&app.tabs));
    let ctx = egui::Context::default();
    app.multi_search.query = "first@example.test".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let lead = &app.multi_search.lead;
    assert!(!lead.contact_scope_possible(&BTreeSet::from([SourceKey::Loaded(id)])));
    assert!(lead.contact_dispatched.is_empty());
    assert_eq!(std::fs::read_to_string(path).unwrap(), new);
}

#[cfg(unix)]
fn wait_parquet_record(app: &mut OctaApp, ctx: &egui::Context) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        ctx.run_ui(Default::default(), |ui| app.poll_lead_origin(ui.ctx()))
            .textures_delta
            .clear();
        let lead = &app.multi_search.lead;
        assert!(lead.origin_error.is_none(), "{:?}", lead.origin_error);
        if lead
            .parquet_origin
            .as_ref()
            .is_some_and(|view| view.record.is_some())
        {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("Parquet original row did not load");
}

#[test]
#[cfg(unix)]
fn parquet_original_keyboard_reads_a_later_group_and_blocks_stale_or_closed_source() {
    use egui::accesskit::{Action, ActionRequest, Role as AxRole, TreeId};
    use dbmaster::data::CellValue;

    let (_d, path) = parquet_lead_fixture();
    let before = std::fs::read(&path).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(path.clone());
    let tab = app.tabs[app.active_tab].id;
    app.tabs[app.active_tab].table.rows.truncate(1);
    app.multi_search.query = "18446744073709551615".into();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let hit = app.multi_search.lead.snapshot.hits[0].clone();
    assert_eq!(hit.scan_row, Some(3));
    assert!(matches!(hit.origin, Some(origin::Anchor::Parquet(_))));

    let frame = |app: &mut OctaApp, events| {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 980.0),
                )),
                events,
                ..Default::default()
            },
            |ui| app.render_lead_lookup(ui),
        );
        out.textures_delta.clear();
        out
    };
    let tree = frame(&mut app, vec![])
        .platform_output
        .accesskit_update
        .unwrap();
    let action = tree
        .nodes
        .iter()
        .find(|(_, n)| {
            n.role() == AxRole::Button
                && n.supports_action(Action::Focus)
                && matches!(n.label(), Some("Original row" | "Originalzeile"))
        })
        .expect("keyboard-focusable original row")
        .0;
    let out = frame(
        &mut app,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            target_tree: TreeId::ROOT,
            target_node: action,
            data: None,
            action: Action::Focus,
        })],
    );
    assert_eq!(out.platform_output.accesskit_update.unwrap().focus, action);
    frame(
        &mut app,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    wait_parquet_record(&mut app, &ctx);
    let record = app
        .multi_search
        .lead
        .parquet_origin
        .as_ref()
        .unwrap()
        .record
        .as_ref()
        .unwrap();
    assert_eq!(record.table.columns[record.column].name, "record_id");
    assert!(
        matches!(record.table.get(0,record.column), Some(CellValue::String(raw)) if raw=="18446744073709551615")
    );
    assert_eq!(
        record.table.get(0, 2).unwrap().to_string(),
        "  Deep@EXAMPLE.ORG  "
    );
    assert_eq!(app.tabs.len(), 1);
    assert_eq!(app.tabs[app.active_tab].id, tab);
    assert_eq!(app.tabs[app.active_tab].table.row_count(), 1);
    assert_eq!(std::fs::read(&path).unwrap(), before);

    let mut false_ordinal = hit.clone();
    false_ordinal.scan_row = Some(0);
    app.begin_lead_origin(false_ordinal);
    wait_parquet_record(&mut app, &ctx);
    let record = app
        .multi_search
        .lead
        .parquet_origin
        .as_ref()
        .unwrap()
        .record
        .as_ref()
        .unwrap();
    assert_eq!(record.table.get(0, 0).unwrap().to_string(), "00077");
    let tabs = std::mem::take(&mut app.tabs);
    app.poll_lead_origin(&ctx);
    assert!(app.multi_search.lead.parquet_origin.is_none());
    app.tabs = tabs;

    let replacement = path.with_extension("replacement");
    std::fs::write(&replacement, &before).unwrap();
    std::fs::rename(replacement, &path).unwrap();
    app.begin_lead_origin(hit);
    assert!(app.multi_search.lead.origin_error.is_some());
    assert!(app.multi_search.lead.parquet_origin.is_none());
}

#[test]
#[cfg(unix)]
fn verified_contact_can_bind_a_parquet_original_email() {
    let (_d, path) = parquet_lead_fixture();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(path.clone());
    let ctx = egui::Context::default();
    start_native_parquet_batch(
        &mut app,
        &ctx,
        &path,
        "Deep@example.org",
        batch::Mode::Exact,
        FieldScope::default(),
    );
    wait_lead(&mut app, &ctx);
    let lead = &app.multi_search.lead;
    let result = lead.batch.result.as_ref().unwrap();
    let hits = result.summary(0);
    assert_eq!(hits.status, batch::Status::Found);
    assert!(!hits.partial);
    assert!(matches!(
        hits.hits[0].origin,
        Some(origin::Anchor::Parquet(_))
    ));
    assert!(contact::Offer::batch(result, 0).is_some());
    assert!(lead.contact_scope_current(&lead.batch.submitted_sources, &app.tabs));
    assert!(lead.contact_dispatched.is_empty());
}

#[test]
#[cfg(unix)]
fn delimited_original_keyboard_reads_the_parser_record_and_fences_old_sources() {
    use egui::accesskit::{Action, ActionRequest, Role as AxRole, TreeId};
    use dbmaster::data::CellValue;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prospects.csv");
    let raw = "\u{feff}id;email;company_name;notes\r\n100;one@example.org;Other;start\r\n00077;two@example.org;Martha Corp;\"a;b\r\nc\"\r\n";
    std::fs::write(&path, raw).unwrap();
    let path = path.canonicalize().unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let id = park_delimited_fixture(&mut app, &path, 2);
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.multi_search.query = "00077".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let hit = app.multi_search.lead.snapshot.hits[0].clone();
    assert_eq!(hit.scan_row, Some(1));
    assert!(matches!(hit.origin, Some(origin::Anchor::Delimited(_))));
    // The ranker's row ordinal is only descriptive, not an address.
    app.multi_search.lead.snapshot.hits[0].scan_row = Some(0);

    let frame = |app: &mut OctaApp, events| {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 980.0),
                )),
                events,
                ..Default::default()
            },
            |ui| app.render_lead_lookup(ui),
        );
        out.textures_delta.clear();
        out
    };
    let tree = frame(&mut app, vec![])
        .platform_output
        .accesskit_update
        .unwrap();
    let target = tree
        .nodes
        .iter()
        .find(|(_, node)| {
            node.role() == AxRole::Button
                && node.supports_action(Action::Focus)
                && matches!(node.label(), Some("Original row" | "Originalzeile"))
        })
        .expect("keyboard focusable CSV original")
        .0;
    let focused = frame(
        &mut app,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            target_tree: TreeId::ROOT,
            target_node: target,
            data: None,
            action: Action::Focus,
        })],
    );
    assert_eq!(
        focused.platform_output.accesskit_update.unwrap().focus,
        target
    );
    frame(
        &mut app,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );

    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        ctx.run_ui(Default::default(), |ui| app.poll_lead_origin(ui.ctx()))
            .textures_delta
            .clear();
        let lead = &app.multi_search.lead;
        assert!(lead.origin_error.is_none(), "{:?}", lead.origin_error);
        if let Some(record) = lead
            .delimited_origin
            .as_ref()
            .and_then(|view| view.record.as_ref())
        {
            assert_eq!(
                record.table.get(0, record.column),
                Some(&CellValue::String("00077".into()))
            );
            assert_eq!(
                record.table.get(0, 3),
                Some(&CellValue::String("a;b\r\nc".into()))
            );
            break;
        }
        assert!(Instant::now() < deadline, "CSV original did not open");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(app.tabs[app.active_tab].id.0, id);
    assert_eq!(app.tabs[app.active_tab].table.row_count(), 1);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);

    let tabs = std::mem::take(&mut app.tabs);
    app.poll_lead_origin(&ctx);
    assert!(app.multi_search.lead.delimited_origin.is_none());
    assert!(app.multi_search.lead.origin_error.is_some());
    app.tabs = tabs;

    let old_delimiter = app.tabs[app.active_tab].csv_delimiter;
    app.tabs[app.active_tab].csv_delimiter = b',';
    app.begin_lead_origin(hit.clone());
    assert!(app.multi_search.lead.origin_error.is_some());
    app.tabs[app.active_tab].csv_delimiter = old_delimiter;

    let replacement = path.with_extension("replacement");
    std::fs::write(&replacement, raw).unwrap();
    std::fs::rename(replacement, &path).unwrap();
    app.begin_lead_origin(hit);
    assert!(app.multi_search.lead.delimited_origin.is_none());
    assert!(app.multi_search.lead.origin_error.is_some());
}

#[test]
#[cfg(unix)]
fn delimited_contact_verifies_the_raw_beyond_page_address_without_dispatch() {
    use egui::accesskit::Role as AxRole;
    use dbmaster::i18n::t;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prospects.tsv");
    let raw = "id\temail\n001\tfirst@example.org\n007\t\"  second@example.org  \"\n";
    std::fs::write(&path, raw).unwrap();
    let path = path.canonicalize().unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let id = park_delimited_fixture(&mut app, &path, 2);
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    start_delimited_batch(&mut app, &ctx, "second@example.org", batch::Mode::Exact);
    wait_lead(&mut app, &ctx);
    let selected = BTreeSet::from([SourceKey::Loaded(id)]);
    let lead = &mut app.multi_search.lead;
    let result = lead.batch.result.as_ref().unwrap();
    let row = result.summary(0);
    assert!(!row.partial);
    assert!(matches!(
        row.hits[0].origin,
        Some(origin::Anchor::Delimited(_))
    ));
    assert_eq!(row.hits[0].scan_row, Some(1));
    let offer = contact::Offer::batch(result, 0).expect("one exact beyond-page address");
    assert!(lead.contact_scope_current(&selected, &app.tabs));
    lead.begin_contact(offer.clone(), &selected, &app.tabs);

    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let mut out = ctx.run_ui(Default::default(), |ui| {
            assert!(
                lead.poll_contact(ui.ctx(), Some(&offer), &selected, &app.tabs)
                    .is_none()
            );
        });
        out.textures_delta.clear();
        let tree = out.platform_output.accesskit_update.unwrap();
        if tree.nodes.iter().any(|(_, node)| {
            node.role() == AxRole::Button
                && node.label() == Some(t("lead_contact.open").as_str())
                && !node.is_disabled()
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "CSV/TSV recipient was not verified"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(lead.contact_dispatched.is_empty());

    let replacement = path.with_extension("replacement");
    std::fs::write(&replacement, raw).unwrap();
    std::fs::rename(replacement, &path).unwrap();
    assert!(!lead.contact_scope_current(&selected, &app.tabs));
    assert_eq!(std::fs::read_to_string(path).unwrap(), raw);
}

#[test]
#[cfg(unix)]
fn xlsx_original_keyboard_reopens_an_unopened_sheet_and_fences_old_sources() {
    use egui::accesskit::{Action, ActionRequest, Role as AxRole, TreeId};

    let (_dir, path) = xlsx_lead_fixture();
    let before = std::fs::read(&path).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_table(path.clone(), "Nord".into(), Some("Excel"));
    assert_eq!(app.tabs[app.active_tab].sheet_name.as_deref(), Some("Nord"));
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.multi_search.lead.scope.table = "Süd Team".into();
    app.multi_search.query = "Firda Services".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let hit = app.multi_search.lead.snapshot.hits[0].clone();
    assert_eq!(
        (hit.table.as_str(), hit.distance, hit.scan_row),
        ("Süd Team", 1, Some(300))
    );
    let Some(origin::Anchor::Xlsx(bookmark)) = &hit.origin else {
        panic!("no native Excel bookmark");
    };
    // A changed visible ordinal must not change the worksheet coordinate.
    app.multi_search.lead.snapshot.hits[0].scan_row = Some(0);

    let frame = |app: &mut OctaApp, events| {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 980.0),
                )),
                events,
                ..Default::default()
            },
            |ui| app.render_lead_lookup(ui),
        );
        out.textures_delta.clear();
        out
    };
    let tree = frame(&mut app, vec![])
        .platform_output
        .accesskit_update
        .unwrap();
    let id = tree
        .nodes
        .iter()
        .find(|(_, node)| {
            node.role() == AxRole::Button
                && node.supports_action(Action::Focus)
                && matches!(node.label(), Some("Original row" | "Originalzeile"))
        })
        .expect("keyboard focusable Excel original")
        .0;
    let focused = frame(
        &mut app,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
            action: Action::Focus,
        })],
    );
    assert_eq!(focused.platform_output.accesskit_update.unwrap().focus, id);
    frame(
        &mut app,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );

    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        ctx.run_ui(Default::default(), |ui| app.poll_lead_origin(ui.ctx()))
            .textures_delta
            .clear();
        let lead = &app.multi_search.lead;
        assert!(lead.origin_error.is_none(), "{:?}", lead.origin_error);
        if let Some(record) = lead
            .xlsx_origin
            .as_ref()
            .and_then(|view| view.record.as_ref())
        {
            assert_eq!(
                record.table.get(0, record.column).unwrap().to_string(),
                "Frida Services"
            );
            assert_eq!(record.table.get(0, 0).unwrap().to_string(), "77");
            assert_eq!(record.table.get(0, 3).unwrap().to_string(), "Zürich");
            break;
        }
        assert!(Instant::now() < deadline, "Excel original did not open");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(app.tabs.len(), 1);
    assert_eq!(app.tabs[app.active_tab].sheet_name.as_deref(), Some("Nord"));
    assert_eq!(std::fs::read(&path).unwrap(), before);

    let tabs = std::mem::take(&mut app.tabs);
    app.poll_lead_origin(&ctx);
    assert!(app.multi_search.lead.xlsx_origin.is_none());
    assert!(app.multi_search.lead.origin_error.is_some());
    app.tabs = tabs;

    app.begin_lead_origin(hit.clone());
    assert!(app.multi_search.lead.xlsx_origin.is_some());
    app.tabs[app.active_tab]
        .table
        .set(0, 0, dbmaster::data::CellValue::String("local change".into()));
    app.poll_lead_origin(&ctx);
    assert!(app.multi_search.lead.xlsx_origin.is_none());
    assert!(app.multi_search.lead.origin_error.is_some());

    let replacement = path.with_extension("replacement");
    std::fs::write(&replacement, &before).unwrap();
    std::fs::rename(replacement, &path).unwrap();
    assert!(
        bookmark
            .read_checked(&Control::default(), &hit.table, &hit.column)
            .is_err()
    );
}

#[test]
#[cfg(unix)]
fn xlsx_contact_accepts_only_verified_literals_and_never_opens_cached_formula() {
    use egui::accesskit::Role as AxRole;
    use dbmaster::i18n::t;
    use rust_xlsxwriter::{Formula, Workbook};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prospects.xlsm");
    let mut book = Workbook::new();
    let sheet = book.add_worksheet();
    sheet.set_name("Leads").unwrap();
    sheet.write_string(0, 0, "email").unwrap();
    sheet.write_string(4, 0, "first@example.org").unwrap();
    sheet
        .write_string(99, 0, "  literal@example.org  ")
        .unwrap();
    sheet
        .write_formula(
            100,
            0,
            Formula::new("=\"not-calculated\"").set_result("cached@example.org"),
        )
        .unwrap();
    book.save(&path).unwrap();
    let path = path.canonicalize().unwrap();
    let before = std::fs::read(&path).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_table(path.clone(), "Leads".into(), Some("Excel"));
    app.tabs[app.active_tab].table.rows.truncate(1);
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    start_native_xlsx_batch(
        &mut app,
        &ctx,
        &path,
        "literal@example.org\ncached@example.org",
        batch::Mode::Exact,
        FieldScope::default(),
    );
    wait_lead(&mut app, &ctx);
    let selected = BTreeSet::from([SourceKey::Native(path.clone())]);
    let lead = &mut app.multi_search.lead;
    let result = lead.batch.result.as_ref().unwrap();
    assert_eq!(result.summary(0).status, batch::Status::Found);
    assert_eq!(result.summary(1).status, batch::Status::Found);
    let cached = result.summary(1).hits[0];
    let Some(origin::Anchor::Xlsx(bookmark)) = &cached.origin else {
        panic!("cached match has no verified preview");
    };
    assert!(!bookmark.literal());
    assert!(contact::Offer::batch(result, 1).is_none());
    let contact = contact::Offer::batch(result, 0).expect("one exact Excel literal address");
    assert!(lead.contact_scope_current(&selected, &app.tabs));
    lead.begin_contact(contact.clone(), &selected, &app.tabs);

    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let mut out = ctx.run_ui(Default::default(), |ui| {
            assert!(
                lead.poll_contact(ui.ctx(), Some(&contact), &selected, &app.tabs)
                    .is_none()
            );
        });
        out.textures_delta.clear();
        let tree = out.platform_output.accesskit_update.unwrap();
        if tree.nodes.iter().any(|(_, node)| {
            node.role() == AxRole::Button
                && node.label() == Some(t("lead_contact.open").as_str())
                && !node.is_disabled()
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Excel literal recipient was not verified"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(lead.contact_dispatched.is_empty());
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[test]
#[cfg(unix)]
fn xlsx_array_cache_children_are_not_literal_recipients() {
    use rust_xlsxwriter::{Formula, Workbook};
    use std::io::Read;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("spill.xlsx");
    let mut book = Workbook::new();
    let sheet = book.add_worksheet();
    sheet.set_name("First").unwrap();
    sheet.write_string(0, 0, "lead_id").unwrap();
    sheet.write_string(0, 1, "email").unwrap();
    sheet
        .write_array_formula(
            1,
            1,
            2,
            1,
            Formula::new("=IF(TRUE,\"anchor@example.org\",\"\")").set_result("anchor@example.org"),
        )
        .unwrap();
    // A cached result in a member cell carries no formula element of its
    // own. The anchor at B2 declares the rectangle B2:B3.
    sheet.write_string(2, 1, "member@example.org").unwrap();
    sheet.write_string(3, 1, "literal@example.org").unwrap();

    let other = book.add_worksheet();
    other.set_name("Second").unwrap();
    other.write_string(0, 1, "email").unwrap();
    other.write_string(2, 1, "other@example.org").unwrap();
    book.save(&path).unwrap();
    let path = path.canonicalize().unwrap();
    {
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let mut xml = String::new();
        zip.by_name("xl/worksheets/sheet1.xml")
            .unwrap()
            .read_to_string(&mut xml)
            .unwrap();
        assert!(xml.contains(r#"<f t="array" ref="B2:B3">"#));
        let member = xml
            .split(r#"<c r="B3""#)
            .nth(1)
            .unwrap()
            .split("</c>")
            .next()
            .unwrap();
        assert!(!member.contains("<f"));
    }

    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let ctx = egui::Context::default();
    start_native_xlsx_batch(
        &mut app,
        &ctx,
        &path,
        "member@example.org\nliteral@example.org\nother@example.org",
        batch::Mode::Exact,
        FieldScope::default(),
    );
    wait_lead(&mut app, &ctx);
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    for slot in 0..3 {
        let summary = result.summary(slot);
        assert_eq!(summary.status, batch::Status::Found);
        let hit = summary.hits[0];
        let Some(origin::Anchor::Xlsx(bookmark)) = &hit.origin else {
            panic!("missing workbook witness");
        };
        let row = bookmark
            .read_checked(&Control::default(), &hit.table, &hit.column)
            .unwrap();
        assert_eq!(row.cached_formula, slot == 0);
        assert_eq!(row.table.get(0, row.column).unwrap().to_string(), hit.value);
        assert_eq!(bookmark.literal(), slot != 0);
        assert_eq!(contact::Offer::batch(result, slot).is_some(), slot != 0);
    }
    assert!(app.multi_search.lead.contact_dispatched.is_empty());
}

#[test]
fn lead_previews_rerank_as_native_files_finish() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("a.duckdb");
    let last = dir.path().join("z.duckdb");
    for (path, company) in [(&first, "Marhta"), (&last, "Martha")] {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch("CREATE TABLE prospects (company_name VARCHAR)")
            .unwrap();
        conn.execute("INSERT INTO prospects VALUES (?)", [company])
            .unwrap();
    }

    let mut checkpoints = Vec::new();
    let result = run_search(
        vec![last.clone(), first.clone()],
        "Martha",
        &Control::default(),
        |snapshot| {
            assert!(!snapshot.finished);
            checkpoints.push(
                snapshot
                    .hits
                    .iter()
                    .map(|hit| (hit.path.clone(), hit.distance))
                    .collect::<Vec<_>>(),
            );
        },
    )
    .unwrap();
    let fuzzy = (first.canonicalize().unwrap(), 1);
    let exact = (last.canonicalize().unwrap(), 0);
    assert_eq!(
        checkpoints,
        [
            vec![],
            vec![fuzzy.clone()],
            vec![exact.clone(), fuzzy.clone()]
        ]
    );
    assert!(result.finished && result.errors.is_empty());
    assert_eq!(
        result
            .hits
            .into_iter()
            .map(|hit| (hit.path, hit.distance))
            .collect::<Vec<_>>(),
        [exact, fuzzy]
    );
}

#[test]
#[cfg(unix)]
fn lead_preview_disables_original_row_until_current_result_is_ready() {
    use egui::accesskit::{Action, Role as AxRole};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prospects.csv");
    std::fs::write(&path, "id,company_name\n00077,Martha\n").unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    park_delimited_fixture(&mut app, &path, 1);
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.multi_search.query = "Martha".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let complete = app.multi_search.lead.snapshot.clone();
    assert!(complete.finished && complete.hits[0].origin.is_some());

    let frame = |app: &mut OctaApp, messages: &[&str], original_enabled| {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 980.0),
                )),
                ..Default::default()
            },
            |ui| app.render_lead_lookup(ui),
        );
        out.textures_delta.clear();
        if !messages.is_empty() {
            assert!(
                out.shapes.iter().any(|shape| matches!(
                    &shape.shape, egui::Shape::Text(text)
                        if messages.iter().any(|message| text.galley.text().contains(message))
                )),
                "expected one of {messages:?}"
            );
        }
        let tree = out.platform_output.accesskit_update.unwrap();
        let original = tree
            .nodes
            .iter()
            .map(|(_, node)| node)
            .find(|node| {
                node.role() == AxRole::Button
                    && matches!(node.label(), Some("Original row" | "Originalzeile"))
            })
            .expect("original row in accessibility tree");
        assert_eq!(!original.is_disabled(), original_enabled);
        if original_enabled {
            assert!(original.supports_action(Action::Focus));
        }
    };
    frame(&mut app, &[], true);

    let (tx, rx) = mpsc::channel();
    app.multi_search.lead.rx = Some(rx);
    let mut partial = complete.clone();
    partial.finished = false;
    tx.send(Event::Results(Ok(partial))).unwrap();
    frame(
        &mut app,
        &["Preliminary results", "Vorläufige Treffer"],
        false,
    );
    app.multi_search.lead.cancel_search();
    frame(
        &mut app,
        &["Search did not finish", "Suche nicht abgeschlossen"],
        false,
    );

    let (tx, rx) = mpsc::channel();
    app.multi_search.lead.rx = Some(rx);
    tx.send(Event::Results(Err(anyhow::anyhow!("Synthetic failure"))))
        .unwrap();
    drop(tx);
    frame(&mut app, &["Search failed", "Suche fehlgeschlagen"], false);

    app.multi_search.lead.failure = None;
    app.multi_search.lead.snapshot = complete;
    app.multi_search.query = "Another search".into();
    frame(&mut app, &["previous search", "vorherigen Suche"], false);
    app.multi_search.query = "Martha".into();
    frame(&mut app, &[], true);
}

fn table_preview_trace(path: &Path, control: &Control) -> (Snapshot, Vec<Vec<(Role, u32)>>) {
    let mut checkpoints = Vec::new();
    let result = run_search(vec![path.to_owned()], "Martha", control, |snapshot| {
        assert!(!snapshot.finished);
        checkpoints.push(snapshot.hits.iter().map(|h| (h.role, h.distance)).collect());
    })
    .unwrap();
    (result, checkpoints)
}

const PREVIEW_TABLES: &str = "
    CREATE TABLE a_first (company_name VARCHAR);
    INSERT INTO a_first VALUES ('Marhta');
    CREATE TABLE z_last (id VARCHAR, company_name VARCHAR);
    INSERT INTO z_last VALUES ('Martha', 'Martha');";

#[test]
fn lead_previews_rerank_between_tables_of_one_duckdb_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prospects.duckdb");
    let writer = Connection::open(&path).unwrap();
    writer.execute_batch(PREVIEW_TABLES).unwrap();
    drop(writer);
    let source = origin::SourceVersion::read(&path).unwrap();
    // The UI's usual candidate cache is enabled, initially empty.
    let control = Control::reusing(Default::default());
    let (result, progress) = table_preview_trace(&path, &control);
    let final_order = [(Role::Id, 0), (Role::Company, 0), (Role::Company, 1)];
    assert_eq!(
        progress,
        [
            vec![(Role::Id, 0)],
            vec![(Role::Id, 0), (Role::Company, 1)],
            final_order.to_vec(),
        ]
    );
    assert!(result.finished && result.errors.is_empty());
    assert_eq!(
        result
            .hits
            .iter()
            .map(|h| (h.role, h.distance))
            .collect::<Vec<_>>(),
        final_order
    );
    assert!(source.check(&path).is_ok());

    #[cfg(unix)]
    {
        control.publish_native(&result);
        let (warm, progress) = table_preview_trace(&path, &control);
        assert!(warm.finished && warm.repeated_native_scans > 0);
        // Warm candidates must not appear in an in-file checkpoint before
        // validation of the whole physical read.
        assert_eq!(progress, [vec![(Role::Id, 0)], final_order.to_vec()]);
    }
}

#[test]
fn lead_previews_rerank_between_tables_of_one_sqlite_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prospects.sqlite");
    let writer = rusqlite::Connection::open(&path).unwrap();
    writer.execute_batch(PREVIEW_TABLES).unwrap();
    drop(writer);
    let source = std::fs::read(&path).unwrap();
    let (result, progress) = table_preview_trace(&path, &Control::default());
    assert_eq!(
        progress,
        [
            vec![(Role::Id, 0)],
            vec![(Role::Id, 0), (Role::Company, 1)],
            vec![(Role::Id, 0), (Role::Company, 0), (Role::Company, 1)],
        ]
    );
    assert!(result.finished && result.errors.is_empty());
    assert_eq!(result.hits[1].value, "Martha");
    assert_eq!(std::fs::read(&path).unwrap(), source);
}

#[test]
#[ignore = "opt-in real single-file checkpoint benchmark: counts and timings only"]
fn benchmark_real_intrafile_lead_preview() {
    let path = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap());
    let conn = open(&path).unwrap();
    let pattern: String = conn.query_row(
        "SELECT company_name FROM leads WHERE regexp_full_match(company_name, '[A-Za-z]{6,12}') LIMIT 1",
        [], |r| r.get(0),
    ).unwrap();
    let mut letters: Vec<_> = pattern.chars().collect();
    let index = (0..letters.len() - 1)
        .find(|&i| letters[i] != letters[i + 1])
        .unwrap();
    letters.swap(index, index + 1);
    drop(conn);
    let start = Instant::now();
    let mut first = None;
    let mut callbacks = 0;
    let control = Control::reusing(Default::default());
    let result = run_search(
        vec![path],
        &letters.into_iter().collect::<String>(),
        &control,
        |state| {
            callbacks += 1;
            if state
                .hits
                .iter()
                .any(|hit| hit.role == Role::Company && hit.distance == 1)
            {
                first.get_or_insert_with(|| start.elapsed().as_millis());
            }
        },
    )
    .unwrap();
    assert!(result.finished && result.errors.is_empty() && result.tables.len() >= 2);
    println!(
        "single_file_preview first_company_ms={} total_ms={} callbacks={} tables={} hits={}",
        first.expect("the first company hit must be published"),
        start.elapsed().as_millis(),
        callbacks,
        result.tables.len(),
        result.hits.len()
    );
}

#[test]
#[cfg(unix)]
fn csv_tsv_decisions_keep_parser_positions_reopen_and_block_edited_or_live_tabs() {
    let dir = tempfile::tempdir().unwrap();
    let csv = dir.path().join("private.csv");
    let tsv = dir.path().join("private.tsv");
    let csv_data = r#"email,notes
same@example.org,"line 1
line 2"
same@example.org,"line 1
line 2"
"#;
    let tsv_data = "email	notes
same@example.org	another
";
    std::fs::write(&csv, csv_data).unwrap();
    std::fs::write(&tsv, tsv_data).unwrap();
    let run = || {
        let mut app = OctaApp::new(
            vec![],
            Default::default(),
            dbmaster::ui::settings::IconVariant::Rose,
        );
        park_delimited_fixture(&mut app, &csv, 2);
        park_delimited_fixture(&mut app, &tsv, 1);
        let ctx = egui::Context::default();
        app.multi_search.query = "same@example.org".into();
        submit_from_panel(&mut app, &ctx);
        wait_lead(&mut app, &ctx);
        (app, ctx)
    };
    let prove = |snapshot: &Snapshot, reverse: bool| {
        assert!(snapshot.finished && snapshot.errors.is_empty());
        let scope = snapshot
            .decision_context
            .as_ref()
            .expect("all file projections complete");
        let csv_hits: Vec<_> = snapshot
            .hits
            .iter()
            .filter(|h| h.path.extension().unwrap() == "csv")
            .collect();
        let other = snapshot
            .hits
            .iter()
            .find(|h| h.path.extension().unwrap() == "tsv")
            .unwrap();
        assert_eq!(csv_hits.len(), 2);
        assert!(decisions::Pair::prove(&[csv_hits[0]], &[csv_hits[1]], scope).is_some());
        assert!(decisions::Pair::prove(&[csv_hits[0]], &[csv_hits[0]], scope).is_none());
        let first = *csv_hits.iter().min_by_key(|h| h.scan_row).unwrap();
        if reverse {
            decisions::Pair::prove(&[other], &[first], scope).unwrap()
        } else {
            decisions::Pair::prove(&[first], &[other], scope).unwrap()
        }
    };
    let (app, _) = run();
    let pair = prove(&app.multi_search.lead.snapshot, false);
    let previous_id = app.tabs[0].id.0;
    let profile = tempfile::tempdir().unwrap();
    let mut store = decisions::Store::at(Some(profile.path().into()));
    assert!(store.save(&pair, decisions::Verdict::Neither));
    let journal = std::fs::read_to_string(profile.path().join("lead-decisions.json")).unwrap();
    for secret in ["same@example.org", "line 2", "private.csv", "private.tsv"] {
        assert!(!journal.contains(secret));
    }
    drop(app);
    let (mut reopened, ctx) = run();
    assert_ne!(reopened.tabs[0].id.0, previous_id);
    let flipped = prove(&reopened.multi_search.lead.snapshot, true);
    assert_eq!(pair.id, flipped.id);
    assert_ne!(pair.reversed, flipped.reversed);
    assert_eq!(store.get(&flipped.id), Some(decisions::Verdict::Neither));
    assert!(store.remove(&flipped.id));

    // An unsaved value does not change file timestamps but must invalidate
    // the durable context before a choice can be saved from the open panel.
    reopened.tabs[0].table.set(
        0,
        0,
        dbmaster::data::CellValue::String("local@example.org".into()),
    );
    reopened.multi_search.lead.compare.open = true;
    ctx.run_ui(Default::default(), |ui| reopened.render_lead_lookup(ui))
        .textures_delta
        .clear();
    assert!(
        reopened
            .multi_search
            .lead
            .snapshot
            .decision_context
            .is_none()
    );
    submit_from_panel(&mut reopened, &ctx);
    wait_lead(&mut reopened, &ctx);
    assert!(
        reopened
            .multi_search
            .lead
            .snapshot
            .decision_context
            .is_none()
    );
    assert_eq!(std::fs::read_to_string(&csv).unwrap(), csv_data);
    assert_eq!(std::fs::read_to_string(&tsv).unwrap(), tsv_data);
}

#[test]
#[cfg(unix)]
fn ragged_csv_disables_durable_comparison_for_the_whole_search() {
    let dir = tempfile::tempdir().unwrap();
    let good = dir.path().join("good.csv");
    let bad = dir.path().join("bad.csv");
    std::fs::write(
        &good,
        "id,email
1,same@example.org
2,same@example.org
",
    )
    .unwrap();
    std::fs::write(
        &bad,
        "id,email
1,same@example.org
ragged
",
    )
    .unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    park_delimited_fixture(&mut app, &good, 2);
    park_delimited_fixture(&mut app, &bad, 2);
    let ctx = egui::Context::default();
    app.multi_search.query = "same@example.org".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let snapshot = &app.multi_search.lead.snapshot;
    assert!(snapshot.finished && !snapshot.errors.is_empty());
    assert_eq!(snapshot.hits.len(), 2);
    assert!(snapshot.decision_context.is_none());
}

#[test]
#[ignore = "opt-in read-only DuckDB holdout; aggregate metrics only"]
fn benchmark_real_lead_holdout() {
    let path = PathBuf::from(
        std::env::var_os("DBMASTER_BENCH_DUCKDB").expect("benchmark source not configured"),
    )
    .canonicalize()
    .unwrap_or_else(|_| panic!("holdout source unavailable"));
    let conn =
        open(&path).unwrap_or_else(|_| panic!("holdout source could not be opened read-only"));
    let (_, last): (i64, i64) = conn
        .query_row("SELECT min(rowid), max(rowid) FROM main.leads", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap_or_else(|_| panic!("holdout catalogue or sampling query failed"));
    assert!(last >= 1_000_000, "not the large lead database");
    let ready = Instant::now();
    let mut cases = Vec::new();
    let mut chosen = BTreeSet::new();
    let leads = r#""main"."leads""#;
    let categories = r#""main"."lead_kategorien""#;
    for region in 0..4 {
        let start = region * (last + 1) / 4;
        for (kind, wanted_distance, condition) in [
            (
                "swap",
                1,
                "regexp_full_match(company_name, '[A-Za-z]{6,14}')",
            ),
            (
                "delete",
                1,
                "regexp_full_match(company_name, '[A-Za-z]{4,16} [A-Za-z]{4,16}')",
            ),
            (
                "insert",
                1,
                "regexp_full_match(company_name, '[A-Za-z]{7,16}')",
            ),
            (
                "accent",
                0,
                "lower(company_name) <> lower(strip_accents(company_name)) AND length(company_name) BETWEEN 6 AND 36",
            ),
        ] {
            let sql = format!(
                "SELECT rowid, company_name, strip_accents(company_name)
                 FROM main.leads WHERE rowid >= ? AND rowid < ? AND {condition}
                 ORDER BY rowid LIMIT 48"
            );
            let mut stmt = conn
                .prepare(&sql)
                .unwrap_or_else(|_| panic!("holdout catalogue or sampling query failed"));
            let candidates = stmt
                .query_map([start, start + 50_000], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .unwrap_or_else(|_| panic!("holdout catalogue or sampling query failed"));
            let (locator, raw, query) = candidates
                .map(|row| row.unwrap_or_else(|_| panic!("could not read benchmark candidate")))
                .find_map(|(locator, raw, accent_free)| {
                    if chosen.contains(&raw.to_lowercase()) {
                        return None;
                    }
                    let mut chars: Vec<_> = raw.chars().collect();
                    let query = match kind {
                        "swap" => {
                            let at = chars
                                .windows(2)
                                .position(|pair| !pair[0].eq_ignore_ascii_case(&pair[1]))?;
                            chars.swap(at, at + 1);
                            chars.into_iter().collect()
                        }
                        "delete" => {
                            chars.remove(2);
                            chars.into_iter().collect()
                        }
                        "insert" => {
                            chars.insert(2, 'z');
                            chars.into_iter().collect()
                        }
                        _ => accent_free,
                    };
                    chosen.insert(raw.to_lowercase());
                    Some((locator, raw, query))
                })
                .expect("no eligible sample in the fixed region");
            cases.push((region, kind, wanted_distance, locator, raw, query));
        }
    }

    let mut emails = Vec::new();
    for region in 0..3 {
        let start = region * (last + 1) / 3;
        let email: String = conn
            .query_row(
                "SELECT trim(email) FROM main.leads
                 WHERE rowid >= ? AND rowid < ?
                   AND regexp_full_match(trim(email), '[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+[.][A-Za-z]{2,}')
                   AND lower(trim(email)) <> upper(trim(email))
                 ORDER BY rowid LIMIT 1",
                [start, start + 50_000],
                |r| r.get(0),
            )
            .unwrap_or_else(|_| panic!("could not select an exact e-mail sample"));
        emails.push(email.to_ascii_uppercase());
    }
    let ids = conn
        .prepare(
            "SELECT DISTINCT k.id FROM
               (SELECT id FROM main.lead_kategorien WHERE id IS NOT NULL ORDER BY rowid LIMIT 64) k
               SEMI JOIN main.leads l USING (id)
             WHERE length(k.id) BETWEEN 2 AND 80 ORDER BY k.id LIMIT 2",
        )
        .unwrap_or_else(|_| panic!("holdout catalogue or sampling query failed"))
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap_or_else(|_| panic!("holdout catalogue or sampling query failed"))
        .collect::<duckdb::Result<Vec<_>>>()
        .unwrap_or_else(|_| panic!("holdout catalogue or sampling query failed"));
    assert_eq!(ids.len(), 2);

    let negative_email = "dbmaster-holdout-negative-20261202@example.invalid";
    let negative_id = "DBMASTER-HOLDOUT-NEGATIVE-20261202";
    let matches: i64 = conn
        .query_row(
            "SELECT
               (SELECT count(*) FROM main.leads WHERE lower(trim(email)) = lower(?))
               + (SELECT count(*) FROM main.leads WHERE id = ?)
               + (SELECT count(*) FROM main.lead_kategorien WHERE id = ?)",
            [negative_email, negative_id, negative_id],
            |r| r.get(0),
        )
        .unwrap_or_else(|_| panic!("holdout catalogue or sampling query failed"));
    assert_eq!(matches, 0, "negative input is not absent");
    drop(conn);
    println!("holdout_setup_ms={}", ready.elapsed().as_millis());

    let search = |query: &str| {
        let start = Instant::now();
        let snapshot = run_search(vec![path.clone()], query, &Control::default(), |_| {})
            .unwrap_or_else(|_| panic!("holdout search failed"));
        assert!(
            snapshot.finished && snapshot.errors.is_empty(),
            "holdout did not finish covering all eligible sources"
        );
        assert!(
            snapshot
                .hits
                .windows(2)
                .all(|pair| pair[0].rank_band() <= pair[1].rank_band()),
            "exact evidence or a stronger rank band followed a weak hit"
        );
        (snapshot, start.elapsed().as_millis())
    };
    let reopen = |hit: &Hit| {
        assert!(hit.path == path, "unexpected origin file");
        let Some(origin::Anchor::Native {
            rowid,
            digest,
            version,
        }) = hit.origin.clone()
        else {
            panic!("ranked match has no native origin");
        };
        let (_handle, page, row, column) = origin::open_native(
            hit.path.clone(),
            hit.table.clone(),
            hit.column.clone(),
            rowid,
            digest,
            version,
        )
        .unwrap_or_else(|_| panic!("native source evidence did not reopen"));
        assert!(page.get(row, column).is_some(), "original cell unavailable");
    };
    for (region, kind, wanted_distance, locator, raw, query) in cases {
        let (snapshot, ms) = search(&query);
        let same_spelling = |hit: &Hit| {
            hit.role == Role::Company
                && hit.table == leads
                && hit.column == "company_name"
                && hit.value == raw
                && hit.distance == wanted_distance
        };
        let found = snapshot
            .hits
            .iter()
            .enumerate()
            .find(|(_, hit)| same_spelling(hit));
        let exact_row = snapshot
            .hits
            .iter()
            .filter(|hit| same_spelling(hit))
            .find(|hit| {
                matches!(hit.origin, Some(origin::Anchor::Native { rowid, .. }) if rowid == locator)
            });
        if let Some(hit) = exact_row.or_else(|| found.map(|(_, hit)| hit)) {
            reopen(hit);
        }
        let rank = found.map_or(0, |(i, _)| i + 1);
        let view = groups::View::from_hits(&snapshot.hits);
        let visible = view.ordered(&snapshot.hits, ResultFilter::All, None, presets::Order::Rank);
        let spellings = groups::spelling_buckets(
            visible
                .iter()
                .take(MAX_HITS)
                .enumerate()
                .filter_map(|(index, (_, proofs))| proofs.first().map(|hit| (index, *hit))),
            true,
        );
        let visible_rank = spellings
            .iter()
            .position(|bucket| {
                bucket.iter().any(|&i| visible[i].1.iter().any(|hit| same_spelling(hit)))
            })
            .map_or(0, |i| i + 1);
        if region == 3 && kind == "swap" {
            assert_eq!(rank, 32, "known duplicate case changed; inspect the source or baseline");
            assert_eq!(visible_rank, 2, "repeat spellings still crowd out the alternative");
            assert_eq!(spellings[0].len(), 31, "preceding rows are no longer all accessible");
        }
        println!("holdout_spelling region={region} kind={kind} visible_rank={visible_rank}");
        // Keep a miss in the report. Name recall is measured, not inferred
        // from the engine's success status or asserted on hand-picked hits.
        println!(
            "holdout=company region={region} kind={kind} ms={ms} rank={rank} sampled_row={} hits={}",
            u8::from(exact_row.is_some()),
            snapshot.hits.len()
        );
    }
    for (index, query) in emails.iter().enumerate() {
        let (snapshot, ms) = search(query);
        let hit = snapshot
            .hits
            .first()
            .filter(|h| {
                h.role == Role::Email
                    && h.table == leads
                    && h.column == "email"
                    && h.distance == 0
                    && h.value.eq_ignore_ascii_case(query)
            })
            .expect("exact e-mail did not come first");
        reopen(hit);
        println!("holdout=email index={index} ms={ms} source=1");
    }
    for (index, query) in ids.iter().enumerate() {
        let (snapshot, ms) = search(query);
        assert!(
            snapshot.hits.first().is_some_and(|h| h.rank_band() == 0),
            "exact ID lost precedence"
        );
        for table in [leads, categories] {
            let hit = snapshot
                .hits
                .iter()
                .find(|h| {
                    h.role == Role::Id
                        && h.table == table
                        && h.column == "id"
                        && h.value == *query
                        && h.distance == 0
                })
                .expect("joined exact ID missing from one source table");
            reopen(hit);
        }
        println!("holdout=id index={index} ms={ms} sources=2");
    }
    for (role, query) in [(Role::Email, negative_email), (Role::Id, negative_id)] {
        let (snapshot, ms) = search(query);
        assert!(
            snapshot.hits.iter().all(|hit| hit.role != role),
            "false exact match for a verified absent value"
        );
        println!(
            "holdout=negative kind={role:?} ms={ms} hits={}",
            snapshot.hits.len()
        );
    }
}

fn spelling_test_hit(role: Role, value: &str, distance: u32) -> Hit {
    Hit {
        path: PathBuf::from("fixture.duckdb"),
        table: "test".into(),
        column: "test".into(),
        value: value.into(),
        role,
        distance,
        quality: 9000,
        alias_match: false,
        tab: None,
        scan_row: None,
        origin: None,
        context: RowContext::default(),
        namespace: None,
        rule_mask: 0,
    }
}

#[test]
fn spelling_buckets_preserve_exact_keys_raw_spellings_and_all_rows() {
    let repeated = "a".repeat(256);
    let mut hits = vec![
        spelling_test_hit(Role::Email, "x@example.org", 0),
        spelling_test_hit(Role::Id, "007", 0),
        spelling_test_hit(Role::Id, "007", 0),
        spelling_test_hit(Role::Company, "Martha", 0),
        spelling_test_hit(Role::Company, "Martha", 1),
        spelling_test_hit(Role::Person, "Martha", 1),
        spelling_test_hit(Role::Company, "Mártha", 1),
        spelling_test_hit(Role::Company, "Martha", 1),
        spelling_test_hit(Role::Company, &repeated, 2),
        spelling_test_hit(Role::Company, &repeated, 2),
    ];
    hits[7].path = PathBuf::from("second.duckdb");
    let groups = groups::spelling_buckets(hits.iter().enumerate(), true);
    assert_eq!(
        groups,
        [
            vec![0],
            vec![1],
            vec![2],
            vec![3],
            vec![4, 7],
            vec![5],
            vec![6],
            vec![8],
            vec![9]
        ]
    );
    let flat = groups::spelling_buckets(hits.iter().enumerate(), false);
    assert_eq!(flat, (0..hits.len()).map(|i| vec![i]).collect::<Vec<_>>());
}

#[test]
fn spelling_rows_expand_and_collapse_with_keyboard_without_losing_focus() {
    let ctx = egui::Context::default();
    let hit = spelling_test_hit(Role::Company, "Martha", 1);
    ctx.all_styles_mut(|style| style.animation_time = 0.0);
    let frame = |events: Vec<egui::Event>| {
        let mut group = None;
        let mut rows = vec![];
        let mut out = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                group = Some(show_spelling_group(ui, "Marhta", &hit, 2, false, |ui| {
                    for source in ["first.duckdb", "second.duckdb"] {
                        ui.label(source);
                        rows.push(source);
                    }
                }));
            },
        );
        out.textures_delta.clear();
        (group.unwrap(), rows)
    };
    let (header, rows) = frame(vec![]);
    assert!(rows.is_empty());
    header.request_focus();
    let enter = |pressed| egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    frame(vec![enter(true), enter(false)]);
    let (focused, rows) = frame(vec![]);
    assert!(focused.has_focus());
    assert_eq!(rows, ["first.duckdb", "second.duckdb"]);
    frame(vec![enter(true), enter(false)]);
    for _ in 0..15 {
        let (focused, rows) = frame(vec![]);
        assert!(focused.has_focus());
        if rows.is_empty() {
            return;
        }
    }
    panic!("group did not collapse");
}

#[test]
fn saturated_duckdb_typo_search_reserves_alternatives_and_keeps_source_proofs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("duplicate_spellings.duckdb");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE lead AS SELECT i, 'Martha' AS company_name FROM range(89) r(i);
         INSERT INTO lead VALUES (90, 'Martta'), (91, 'Martta');
         CREATE TABLE related AS SELECT 'Marhta' AS contact_id, 'Martha' AS full_name;
         INSERT INTO related VALUES ('other', 'Martha');",
    )
    .unwrap();
    for scan in [
        Scan::Lookup,
        Scan::LookupSpellings,
        Scan::LookupDiverseDictionary,
    ] {
        let sql = column_sql_with_origin(
            "lead",
            "company_name",
            Role::Company,
            Phase::Similar,
            Some("rowid"),
            true,
            scan,
        );
        let rows = conn
            .prepare(&sql)
            .unwrap()
            .query_map(["Marhta"], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .unwrap()
            .collect::<duckdb::Result<Vec<_>>>()
            .unwrap();
        if scan == Scan::Lookup {
            assert_eq!(rows.len(), MAX_HITS);
            assert!(rows.iter().all(|(value, _, _)| value == "Martha"));
        } else {
            let expected = if scan == Scan::LookupSpellings {
                2
            } else {
                MAX_HITS
            };
            assert_eq!(rows.len(), expected);
            let digest: String = conn
                .query_row("SELECT sha256('Martta')", [], |r| r.get(0))
                .unwrap();
            assert!(rows.contains(&("Martta".into(), 89, digest)));
        }
    }
    drop(conn);
    let bytes = std::fs::read(&path).unwrap();
    let shared = Arc::new(Mutex::new(cache::Cache::default()));
    let first = repeat_lookup(vec![path.clone()], "Marhta", &shared);
    assert!(first.finished && first.errors.is_empty());
    assert_eq!(first.hits.first().unwrap().role, Role::Id);
    assert_eq!(
        first.hits.iter().filter(|h| h.distance > 0).count(),
        MAX_HITS
    );
    assert!(
        first
            .hits
            .iter()
            .any(|h| h.role == Role::Person && h.value == "Martha")
    );
    let hit = first
        .hits
        .iter()
        .find(|h| h.role == Role::Company && h.value == "Martta")
        .unwrap();
    let Some(origin::Anchor::Native {
        rowid,
        digest,
        version,
    }) = hit.origin.clone()
    else {
        panic!("rescued spelling missing its original row");
    };
    assert_eq!(rowid, 89);
    let (_, page, row, col) = origin::open_native(
        hit.path.clone(),
        hit.table.clone(),
        hit.column.clone(),
        rowid,
        digest,
        version,
    )
    .unwrap();
    assert!(page.get(row, col).is_some());
    let warm = repeat_lookup(vec![path.clone()], "Marhta", &shared);
    assert!(warm.finished && warm.errors.is_empty() && warm.repeated_native_scans > 0);
    assert!(same_native_hits(&first, &warm, false));
    assert_eq!(bytes, std::fs::read(path).unwrap());
}

#[test]
fn spelling_reserve_cannot_be_filled_by_truncated_witnesses() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("long_spellings.duckdb");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE lead AS SELECT repeat(' ', 255 + i) || 'Martha' AS company_name
         FROM range(80) r(i);
         INSERT INTO lead VALUES ('Martta');",
    )
    .unwrap();
    let sql = column_sql_with_origin(
        "lead",
        "company_name",
        Role::Company,
        Phase::Similar,
        Some("rowid"),
        true,
        Scan::LookupDiverseDictionary,
    );
    let values = conn
        .prepare(&sql)
        .unwrap()
        .query_map(["Marhta"], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<duckdb::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(values.len(), MAX_HITS);
    assert!(values.iter().any(|value| value == "Martta"));
    drop(conn);
    let out = run_search(vec![path], "Marhta", &Control::default(), |_| {}).unwrap();
    assert!(out.finished && out.errors.is_empty());
    assert_eq!(out.hits.len(), MAX_HITS);
    assert!(out.hits.iter().any(|hit| {
        hit.value == "Martta"
            && matches!(hit.origin, Some(origin::Anchor::Native { rowid: 80, .. }))
    }));
}

#[test]
#[cfg(unix)]
fn tab_alias_searches_unopened_and_paged_data_with_the_same_original_row() {
    use std::fmt::Write as _;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("leads.TAB");
    assert!(DIRECT_SOURCE_EXTENSIONS.contains(&"tab"));
    let mut bytes = String::from("id\temail\tcompany_name\n");
    for i in 0..8_300 {
        writeln!(bytes, "{i}\t\tUnrelated, GmbH").unwrap();
    }
    writeln!(bytes, "000991\tproof@example.invalid\tAcme, GmbH").unwrap();
    std::fs::write(&path, &bytes).unwrap();

    let mut app = OctaApp::new(vec![], Default::default(), dbmaster::ui::settings::IconVariant::Rose);
    app.multi_search.lead.add_direct_files(vec![path.clone()]);
    assert!(app.tabs.iter().all(|tab| tab.table.col_count() == 0));
    let (sources, _, native_aliases) = lead_sources(&app);
    assert!(sources.contains_key(&SourceKey::Native(path.clone())));
    let input = NativeInputs { paths: vec![path.clone()], native_aliases };
    let direct = run_scoped(input, "PROOF@example.invalid", &Control::default(), &FieldScope::default(),
        &mapping::Mappings::default(), None, |_| {}).unwrap();

    let large = dbmaster::formats::large::open(&path).unwrap();
    assert_eq!(large.row_count(), 8_301);
    app.multi_search.lead.direct_files.clear();
    let mut tab = TabState::new(Default::default());
    tab.table = large.page(0, 1, Some((0, true)), None).unwrap();
    assert_eq!(tab.table.rows.len(), 1);
    assert_eq!(tab.table.get(0, 0).unwrap().to_string(), "0");
    assert_ne!(tab.table.get(0, 1).unwrap().to_string(), "proof@example.invalid");
    // The paged view can lack a format name. Use the actual path and pinned
    // file identity rather than treating the one visible row as the source.
    tab.table.source_path = Some(path.to_string_lossy().into());
    tab.table.format_name = None;
    tab.file_stamp = crate::app::file_io::file_stamp(&path);
    tab.lead_file_binding = crate::app::file_io::lead_file_binding(&path);
    tab.large = Some(large);
    let tab_id = tab.id.0;
    app.tabs[app.active_tab] = tab;
    let ctx = egui::Context::default();
    app.multi_search.query = "PROOF@example.invalid".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    let coverage = &app.multi_search.lead.snapshot.loaded[&tab_id];
    assert_eq!(coverage.rows, 8_301);
    assert!(!coverage.partial);

    for snapshot in [&direct, &app.multi_search.lead.snapshot] {
        assert!(snapshot.finished && snapshot.errors.is_empty());
        assert_eq!(snapshot.hits.len(), 1);
        let hit = &snapshot.hits[0];
        assert!(hit.role == Role::Email && hit.distance == 0 && hit.path == path);
        assert!(evidence_label(hit, false).starts_with("Exact email"));
        let Some(origin::Anchor::Delimited(bookmark)) = &hit.origin else {
            panic!("TAB source did not retain the bounded original record");
        };
        let row = bookmark.read_checked(&Control::default(), &hit.column).unwrap();
        assert_eq!(row.table.get(0, 0).unwrap().to_string(), "000991");
        assert_eq!(row.table.get(0, row.column).unwrap().to_string(), "proof@example.invalid");
        assert_eq!(row.table.get(0, 2).unwrap().to_string(), "Acme, GmbH");
    }
    assert_eq!(std::fs::read(path).unwrap(), bytes.as_bytes());
}

#[test]
#[cfg(unix)]
fn projected_delimited_typo_reserve_keeps_originals_beyond_preview() {
    use std::fmt::Write as _;
    let dir = tempfile::tempdir().unwrap();
    for (ext, sep) in [("csv", ','), ("tsv", '\t')] {
        let path = dir.path().join(format!("crowded.{ext}"));
        let mut bytes = format!("lead_id{sep}company_name\n");
        for row in 0..8_300 {
            match row {
                0 => writeln!(bytes, "Marhta{sep}Martha"),
                100 => writeln!(bytes, "00077{sep}Martta"),
                _ => writeln!(bytes, "unused{sep}Martha"),
            }
            .unwrap();
        }
        std::fs::write(&path, &bytes).unwrap();
        let mut app = OctaApp::new(
            vec![],
            Default::default(),
            dbmaster::ui::settings::IconVariant::Rose,
        );
        let id = park_delimited_fixture(&mut app, &path, 8_300);
        let ctx = egui::Context::default();
        app.multi_search.query = "Marhta".into();
        submit_from_panel(&mut app, &ctx);
        wait_lead(&mut app, &ctx);
        let snapshot = &app.multi_search.lead.snapshot;
        assert!(snapshot.finished && snapshot.errors.is_empty());
        assert_eq!(snapshot.hits.first().unwrap().role, Role::Id);
        assert_eq!(snapshot.loaded[&id].rows, 8_300);
        assert!(!snapshot.loaded[&id].partial);
        let hit = snapshot
            .hits
            .iter()
            .find(|hit| hit.role == Role::Company && hit.value == "Martta")
            .expect("an alternative in the crowded first block must not disappear");
        assert_eq!(hit.scan_row, Some(100));
        let Some(origin::Anchor::Delimited(bookmark)) = &hit.origin else {
            panic!("alternative missing the file record proof");
        };
        let row = bookmark
            .read_checked(&Control::default(), &hit.column)
            .unwrap();
        assert_eq!(row.table.get(0, 0).unwrap().to_string(), "00077");
        assert_eq!(row.table.get(0, row.column).unwrap().to_string(), "Martta");
        assert_eq!(std::fs::read(path).unwrap(), bytes.as_bytes());
    }
}

#[test]
#[cfg(unix)]
fn projected_file_typo_reserve_keeps_distinct_excel_parquet_and_sqlite_spellings() {
    let dir = tempfile::tempdir().unwrap();
    let excel = dir.path().join("crowded.xlsx");
    let parquet = dir.path().join("crowded.parquet");
    let sqlite = dir.path().join("crowded.sqlite");
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    ws.write_string(0, 0, "company_name").unwrap();
    for row in 1..=89 {
        ws.write_string(row, 0, "Martha").unwrap();
    }
    ws.write_string(90, 0, "Maryta").unwrap();
    wb.save(&excel).unwrap();
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(&format!(
        "COPY (SELECT 'Martha' AS company_name FROM range(89)
               UNION ALL SELECT 'Marzta') TO '{}' (FORMAT PARQUET)",
        parquet.to_string_lossy().replace('\'', "''"),
    ))
    .unwrap();
    {
        let conn = rusqlite::Connection::open(&sqlite).unwrap();
        conn.execute_batch(
            "CREATE TABLE lead (company_name TEXT);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<89)
               INSERT INTO lead SELECT 'Martha' FROM n;
             INSERT INTO lead VALUES ('Marvta');",
        )
        .unwrap();
    }

    let paths = [excel, parquet, sqlite].map(|path| path.canonicalize().unwrap());
    let input = paths.each_ref().map(|path| std::fs::read(path).unwrap());
    let control = Control::default();
    let out = run_search(paths.to_vec(), "Marhta", &control, |_| {}).unwrap();
    assert!(out.finished && out.errors.is_empty());
    assert_eq!(out.hits.len(), MAX_HITS);
    for ((path, bytes), spelling) in paths.iter().zip(input).zip(["Maryta", "Marzta", "Marvta"]) {
        let hit = out
            .hits
            .iter()
            .find(|h| {
                h.path == *path && h.value == spelling && h.role == Role::Company && h.distance == 1
            })
            .expect("alternate spelling lost at projection cap");
        let (table, column) = match (&hit.origin, spelling) {
            (Some(origin::Anchor::Xlsx(bookmark)), "Maryta") => {
                let row = bookmark
                    .read_checked(&control, &hit.table, &hit.column)
                    .unwrap();
                (row.table, row.column)
            }
            (Some(origin::Anchor::Parquet(bookmark)), "Marzta") => {
                let row = bookmark.read_checked(&control, &hit.column).unwrap();
                (row.table, row.column)
            }
            (Some(origin::Anchor::Sqlite(bookmark)), "Marvta") => {
                let row = bookmark.read_checked(&control, &hit.column).unwrap();
                (row.table, row.column)
            }
            _ => panic!("missing file-specific source proof"),
        };
        assert_eq!(table.get(0, column).unwrap().to_string(), spelling);
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }
}

#[test]
fn name_batch_followup_keeps_the_batch_and_opens_alternate_originals_with_keyboard() {
    use egui::accesskit::{Action, ActionRequest, NodeId, TreeId};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("batch_followup.duckdb");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE leads AS SELECT i, 'Martha' AS company_name, 'Marxta' AS full_name FROM range(89) r(i);
         INSERT INTO leads VALUES (90, 'Martta', 'Marxta');
         CREATE TABLE outside AS SELECT 'Marhta' AS company_name;",
    )
    .unwrap();
    drop(conn);
    let path = path.canonicalize().unwrap();
    let before = std::fs::read(&path).unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_table(path.clone(), "leads".into(), Some("DuckDB"));
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.open_lead_batch(&ctx);
    app.multi_search.query = "Previous single search".into();
    let lead = &mut app.multi_search.lead;
    lead.scope.table = "leads".into();
    let fields = lead.scope.clone();
    lead.filter = ResultFilter::Exact;
    lead.order = presets::Order::Source;
    let sources = BTreeSet::from([SourceKey::Native(path.clone())]);
    let draft = "No matching input\nMarhta";
    lead.batch.draft = draft.into();
    lead.batch.mode = batch::Mode::Company;
    lead.start_batch_request(
        vec![path.clone()],
        vec![],
        fields.clone(),
        sources.clone(),
        &app.tabs,
        ctx.clone(),
    )
    .unwrap();
    wait_lead(&mut app, &ctx);
    let current = &app.multi_search.lead.batch.result.as_ref().unwrap();
    let request = current.request.clone();
    assert_eq!(current.summary(1).status, batch::Status::Ambiguous);
    assert!(current.summary(1).hits.iter().all(|h| h.value == "Martha"));
    let reserve = current
        .summary(1)
        .alternative_spelling
        .expect("other spelling in batch itself");
    assert_eq!(reserve.raw, "Martta");
    assert!(reserve.hit.origin.is_some());

    let frame = |app: &mut OctaApp, events: Vec<egui::Event>| {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 980.0),
                )),
                events,
                ..Default::default()
            },
            |ui| app.render_lead_lookup(ui),
        );
        out.textures_delta.clear();
        out
    };
    let node = |out: &egui::FullOutput, text: &str| {
        out.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(id, item)| {
                (item.label().is_some_and(|label| label.starts_with(text))
                    && item.supports_action(Action::Focus))
                .then_some(*id)
            })
            .unwrap_or_else(|| panic!("missing focusable control: {text}"))
    };
    let action = |target_node: NodeId, action| {
        egui::Event::AccessKitActionRequest(ActionRequest {
            action,
            target_tree: TreeId::ROOT,
            target_node,
            data: None,
        })
    };
    let enter = |pressed| egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    frame(&mut app, vec![]);
    let form = frame(&mut app, vec![]);
    frame(
        &mut app,
        vec![action(node(&form, "2: Marhta"), Action::Click)],
    );
    let form = frame(&mut app, vec![]);
    assert!(
        form.platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, item)| {
                matches!(
                    item.label().or(item.value()),
                    Some("Other spelling" | "Andere Schreibweise")
                )
            })
    );
    let more = dbmaster::i18n::t("lead_batch.more_names");
    let followup = node(&form, &more);

    app.multi_search.lead.batch.draft.push_str("\nchanged");
    frame(&mut app, vec![action(followup, Action::Click)]);
    assert!(app.multi_search.lead.batch_mode);
    assert!(app.multi_search.lead.rx.is_none());
    app.multi_search.lead.batch.draft = draft.into();
    let frame_before = frame(&mut app, vec![action(followup, Action::Focus)]);
    assert_eq!(
        frame_before.platform_output.accesskit_update.unwrap().focus,
        followup
    );
    frame(&mut app, vec![enter(true), enter(false)]);
    assert!(!app.multi_search.lead.batch_mode);
    wait_lead(&mut app, &ctx);
    let lead = &app.multi_search.lead;
    assert_eq!(lead.submitted, "Marhta");
    assert_eq!(lead.submitted_sources, sources);
    assert_eq!(lead.scope.table, "leads");
    assert_eq!(lead.scope.target, Some(details::Facet::Company));
    assert_eq!(lead.filter, ResultFilter::All);
    assert_eq!(lead.order, presets::Order::Rank);
    let snapshot = &lead.snapshot;
    assert!(snapshot.finished && snapshot.errors.is_empty());
    assert!(
        snapshot
            .hits
            .iter()
            .all(|h| h.role == Role::Company && h.distance > 0)
    );
    let hit = snapshot.hits.iter().find(|h| h.value == "Martta").unwrap();
    let Some(origin::Anchor::Native {
        rowid,
        digest,
        version,
    }) = hit.origin.clone()
    else {
        panic!("follow-up alternative lost the source row");
    };
    let (_, page, row, col) = origin::open_native(
        hit.path.clone(),
        hit.table.clone(),
        hit.column.clone(),
        rowid,
        digest,
        version,
    )
    .unwrap();
    assert_eq!(page.get(row, col).unwrap().to_string(), "Martta");

    let single = frame(&mut app, vec![]);
    let batch = dbmaster::i18n::t("lead_batch.mode");
    frame(&mut app, vec![action(node(&single, &batch), Action::Click)]);
    let lead = &app.multi_search.lead;
    assert!(lead.batch_mode);
    assert_eq!(app.multi_search.query, "Previous single search");
    assert_eq!(lead.scope, fields);
    assert_eq!(lead.filter, ResultFilter::Exact);
    assert_eq!(lead.order, presets::Order::Source);
    assert_eq!(lead.batch.draft, draft);
    assert!(Arc::ptr_eq(
        &lead.batch.result.as_ref().unwrap().request,
        &request
    ));
    assert!(lead.coverage.is_some());
    let restored = frame(&mut app, vec![]);
    assert_eq!(node(&restored, &more), followup);
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn a_literal_dotted_column_does_not_select_a_struct_member() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("dotted.duckdb");
    Connection::open(&path).unwrap().execute_batch(r#"
        CREATE TABLE leads AS SELECT struct_pack(ceo_name := 'Martha Adler') AS raw_data,
                                     'Unrelated' AS "raw_data.ceo_name";
    "#).unwrap();
    let mut scope = FieldScope {
        target: Some(details::Facet::Person),
        column: "raw_data.ceo_name".into(),
        ..Default::default()
    };
    let search = |scope: &FieldScope| {
        run_scoped(vec![path.clone()], "Marhta Adler", &Control::default(), scope,
            &mapping::Mappings::default(), None, |_| {}).unwrap()
    };
    assert!(matches!(search(&scope).hits[0].origin.as_ref(), Some(origin::Anchor::NestedNative { .. })));
    scope.ranges = Some(vec![RangePick {
        source: SourceKey::Native(path.clone()), schema: "main".into(), table: "leads".into(),
        column: "raw_data.ceo_name".into(), binding: None,
    }]);
    assert!(search(&scope).hits.is_empty());
    scope.ranges.as_mut().unwrap()[0].column = "raw_data".into();
    assert!(matches!(search(&scope).hits[0].origin.as_ref(), Some(origin::Anchor::NestedNative { .. })));
}

#[test]
fn nested_person_search_is_typed_opt_in_and_reopens_the_matched_structure() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nested_people.duckdb");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE lead AS SELECT 'fixture' AS id,
           struct_pack(ceo_name := 'Martha Adler') AS raw_data,
           struct_pack(gf := 'Martha Baker') AS legal_info;
         CREATE TABLE wrong_type AS SELECT struct_pack(ceo_name := 123) AS raw_data;
         CREATE TABLE wrong_member AS SELECT struct_pack(name := 'Martha Adler') AS raw_data;
         CREATE TABLE shadowed AS SELECT 9 AS rowid, struct_pack(ceo_name := 'Martha Adler') AS raw_data;
         CREATE VIEW duplicate AS SELECT * FROM lead;",
    )
    .unwrap();
    drop(conn);
    let path = path.canonicalize().unwrap();
    let input = std::fs::read(&path).unwrap();
    let fields = FieldScope {
        target: Some(details::Facet::Person),
        ..Default::default()
    };
    let search = |query: &str, scope: &FieldScope| {
        run_scoped(
            vec![path.clone()],
            query,
            &Control::default(),
            scope,
            &mapping::Mappings::default(),
            None,
            |_| {},
        )
        .unwrap()
    };
    assert!(
        search("Marhta Adler", &FieldScope::default())
            .hits
            .is_empty()
    );
    assert!(search("123", &fields).hits.is_empty());
    for (term, wanted, label, root) in [
        (
            "Marhta Adler",
            "Martha Adler",
            "raw_data.ceo_name",
            "raw_data",
        ),
        (
            "Marhta Baker",
            "Martha Baker",
            "legal_info.gf",
            "legal_info",
        ),
    ] {
        let out = search(term, &fields);
        assert!(out.finished && out.errors.is_empty());
        assert_eq!(out.hits.len(), 1);
        let hit = &out.hits[0];
        assert_eq!(hit.role, Role::Person);
        assert_eq!(hit.distance, 1);
        assert_eq!(hit.column, label);
        assert_eq!(hit.value, wanted);
        assert_eq!(hit.table, r#""main"."lead""#);
        let Some(origin::Anchor::NestedNative {
            rowid,
            digest,
            version,
            field,
        }) = hit.origin.clone()
        else {
            panic!("nested hit is not bound to its source row");
        };
        let (_, page, row, col) = field
            .clone()
            .open(
                hit.path.clone(),
                hit.table.clone(),
                rowid,
                digest,
                version.clone(),
            )
            .unwrap();
        assert_eq!(page.columns[col].name, root);
        assert!(page.get(row, col).unwrap().to_string().contains(wanted));
        assert!(
            field
                .open(
                    hit.path.clone(),
                    hit.table.clone(),
                    rowid,
                    "wrong-digest".into(),
                    version
                )
                .is_err()
        );
    }
    let by_root = FieldScope {
        column: "legal_info".into(),
        ..fields.clone()
    };
    assert!(search("Marhta Adler", &by_root).hits.is_empty());
    assert_eq!(
        search("Marhta Baker", &by_root).hits[0].column,
        "legal_info.gf"
    );
    let mut editor = mapping::Editor::at(Some(dir.path().join("mappings.json")));
    editor
        .save_test_native(
            mapping::TableKey::native(&path, "main", "lead"),
            BTreeMap::from([("raw_data".into(), mapping::Rule::Ignore)]),
        )
        .unwrap();
    let ignored = run_scoped(
        vec![path.clone()],
        "Marhta Adler",
        &Control::default(),
        &fields,
        &editor.mappings,
        None,
        |_| {},
    )
    .unwrap();
    assert!(ignored.finished && ignored.errors.is_empty() && ignored.hits.is_empty());
    assert_eq!(std::fs::read(path).unwrap(), input);
}

#[test]
#[ignore = "opt-in read-only person search; aggregate metrics only"]
fn benchmark_real_nested_lead_people() {
    let path = PathBuf::from(
        std::env::var_os("DBMASTER_BENCH_DUCKDB").expect("benchmark source not configured"),
    )
    .canonicalize()
    .unwrap_or_else(|_| panic!("benchmark source unavailable"));
    let conn = open(&path).unwrap_or_else(|_| panic!("read-only benchmark source unavailable"));
    let mut stmt = conn.prepare(
        "SELECT min(rowid), raw_data.ceo_name FROM main.leads
         WHERE rowid < 100000 AND regexp_full_match(raw_data.ceo_name, '[A-Za-z]{4,16} [A-Za-z]{4,16}')
         GROUP BY raw_data.ceo_name ORDER BY min(rowid) LIMIT 3"
    ).unwrap_or_else(|_| panic!("benchmark schema changed"));
    let samples = stmt
        .query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap_or_else(|_| panic!("could not select benchmark examples"))
        .collect::<duckdb::Result<Vec<_>>>()
        .unwrap_or_else(|_| panic!("could not read benchmark examples"));
    drop(stmt);
    drop(conn);
    assert_eq!(samples.len(), 3);
    let scope = FieldScope {
        schema: "main".into(),
        table: "leads".into(),
        column: "raw_data.ceo_name".into(),
        target: Some(details::Facet::Person),
        ..Default::default()
    };
    for (index, (locator, name)) in samples.into_iter().enumerate() {
        let mut chars: Vec<_> = name.chars().collect();
        let at = chars
            .windows(2)
            .position(|pair| {
                pair[0].is_ascii_alphabetic()
                    && pair[1].is_ascii_alphabetic()
                    && !pair[0].eq_ignore_ascii_case(&pair[1])
            })
            .expect("benchmark name has no adjacent letters");
        chars.swap(at, at + 1);
        let typo: String = chars.into_iter().collect();
        let start = Instant::now();
        let snapshot = run_scoped(
            vec![path.clone()],
            &typo,
            &Control::default(),
            &scope,
            &mapping::Mappings::default(),
            None,
            |_| {},
        )
        .unwrap_or_else(|_| panic!("structured search could not run"));
        let ms = start.elapsed().as_millis();
        assert!(snapshot.finished && snapshot.errors.is_empty());
        let (position, hit) = snapshot.hits.iter().enumerate().find(|(_, hit)| {
            hit.value == name && hit.distance == 1 && hit.role == Role::Person
                && hit.column == "raw_data.ceo_name"
                && matches!(hit.origin, Some(origin::Anchor::NestedNative { rowid, .. }) if rowid == locator)
        }).expect("sampled person row not found with its own proof");
        let Some(origin::Anchor::NestedNative {
            rowid,
            digest,
            version,
            field,
        }) = hit.origin.clone()
        else {
            panic!("no structured evidence");
        };
        let opening = Instant::now();
        field
            .open(hit.path.clone(), hit.table.clone(), rowid, digest, version)
            .unwrap_or_else(|_| panic!("structured original row could not be verified"));
        println!(
            "nested_person index={index} rank={} ms={ms} reopen_ms={} hits={}",
            position + 1,
            opening.elapsed().as_millis(),
            snapshot.hits.len()
        );
    }
}

#[test]
fn nested_person_context_filters_same_row_before_cap_and_keeps_rule_witnesses() {
    use details::Facet::{City, Company, Person};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("context.duckdb");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE leads AS SELECT 'Other' AS company_name, 'Bern' AS city,
            struct_pack(ceo_name := 'Martha Adler') AS raw_data FROM range(100);
         INSERT INTO leads VALUES ('North', 'Bonn', struct_pack(ceo_name := 'Martta Adler')),
              ('North', 'Kiel', struct_pack(ceo_name := 'Martha Adler')),
              ('Other', 'Bonn', struct_pack(ceo_name := 'Martha Adler'));
         CREATE TABLE incomplete AS SELECT 'North' AS company_name,
              struct_pack(ceo_name := 'Martha Adler') AS raw_data;",
    )
    .unwrap();
    drop(conn);
    let path = path.canonicalize().unwrap();
    let before = std::fs::read(&path).unwrap();
    let search = |criteria: details::Criteria| {
        let scope = FieldScope {
            target: Some(Person),
            criteria,
            ..Default::default()
        };
        run_scoped(
            vec![path.clone()],
            "Marhta Adler",
            &Control::default(),
            &scope,
            &mapping::Mappings::default(),
            None,
            |_| {},
        )
        .unwrap()
    };
    let direct = search(details::Criteria {
        company: "North".into(),
        city: "Bonn".into(),
        ..Default::default()
    });
    let missing_key = (path.clone(), r#""main"."incomplete""#.into());
    assert_eq!(direct.missing_details.get(&missing_key), Some(&vec![City]));
    assert!(direct.finished && direct.errors.is_empty());
    assert_eq!(direct.hits.len(), 1);
    assert_eq!(direct.hits[0].value, "Martta Adler");
    assert_eq!(direct.hits[0].rule_mask, 0);
    let no_match = search(details::Criteria {
        company: "North".into(),
        city: "Bern".into(),
        ..Default::default()
    });
    assert!(no_match.finished && no_match.errors.is_empty() && no_match.hits.is_empty());

    let rules = search(details::Criteria {
        rule: Some(and_rule(vec![
            leaf(Company, "North"),
            or_rule(vec![leaf(City, "Bonn"), leaf(City, "Hamburg")]),
        ])),
        ..Default::default()
    });
    assert!(rules.finished && rules.errors.is_empty());
    assert_eq!(rules.hits.len(), 1);
    let hit = &rules.hits[0];
    assert_eq!(hit.value, "Martta Adler");
    assert_eq!(hit.rule_mask, 0b011);
    assert_eq!(hit.context.company.as_ref().unwrap().1, "North");
    assert_eq!(hit.context.city.as_ref().unwrap().1, "Bonn");
    let Some(origin::Anchor::NestedNative {
        rowid,
        digest,
        version,
        field,
    }) = hit.origin.clone()
    else {
        panic!("context-filtered result has no nested witness");
    };
    assert_eq!(rowid, 100);
    let (_, page, row, col) = field
        .open(path.clone(), hit.table.clone(), rowid, digest, version)
        .unwrap();
    assert!(
        page.get(row, col)
            .unwrap()
            .to_string()
            .contains("Martta Adler")
    );
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[test]
#[ignore = "opt-in read-only context benchmark; aggregate metrics only"]
fn benchmark_real_nested_lead_people_context() {
    let path = PathBuf::from(
        std::env::var_os("DBMASTER_BENCH_DUCKDB").expect("benchmark source not configured"),
    )
    .canonicalize()
    .unwrap_or_else(|_| panic!("benchmark source unavailable"));
    let conn = open(&path).unwrap_or_else(|_| panic!("read-only benchmark source unavailable"));
    let mut statement = conn.prepare(
        "SELECT min(rowid), legal_info.gf, trim(company_name), trim(city) FROM main.leads
         WHERE regexp_full_match(trim(legal_info.gf), '[A-Za-z]{3,24}( [A-Za-z]{3,24}){1,3}')
            AND length(trim(company_name)) BETWEEN 4 AND 30 AND length(trim(city)) BETWEEN 2 AND 80
         GROUP BY legal_info.gf, trim(company_name), trim(city) ORDER BY min(rowid) LIMIT 3"
    ).unwrap_or_else(|_| panic!("benchmark schema changed"));
    let samples = statement
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })
        .unwrap_or_else(|_| panic!("could not select benchmark examples"))
        .collect::<duckdb::Result<Vec<_>>>()
        .unwrap_or_else(|_| panic!("could not read benchmark examples"));
    drop(statement);
    drop(conn);
    assert_eq!(samples.len(), 3);
    for (index, (locator, name, company, city)) in samples.into_iter().enumerate() {
        let mut chars: Vec<_> = name.chars().collect();
        let at = chars
            .windows(2)
            .position(|pair| {
                pair[0].is_ascii_alphabetic()
                    && pair[1].is_ascii_alphabetic()
                    && !pair[0].eq_ignore_ascii_case(&pair[1])
            })
            .expect("benchmark name has no adjacent letters");
        chars.swap(at, at + 1);
        let typo: String = chars.into_iter().collect();
        let scope = FieldScope {
            schema: "main".into(),
            table: "leads".into(),
            column: "legal_info.gf".into(),
            target: Some(details::Facet::Person),
            ranges: None,
            email_domain: false,
            criteria: details::Criteria {
                company,
                city,
                ..Default::default()
            },
        };
        let start = Instant::now();
        let out = run_scoped(
            vec![path.clone()],
            &typo,
            &Control::default(),
            &scope,
            &mapping::Mappings::default(),
            None,
            |_| {},
        )
        .unwrap_or_else(|_| panic!("context search could not run"));
        let ms = start.elapsed().as_millis();
        assert!(out.finished && out.errors.is_empty());
        let (position, hit) = out.hits.iter().enumerate().find(|(_, hit)| {
            hit.value == name && hit.distance == 1 && hit.role == Role::Person
                && hit.column == "legal_info.gf"
                && matches!(hit.origin, Some(origin::Anchor::NestedNative { rowid, .. }) if rowid == locator)
        }).expect("sampled person row not found with its own context proof");
        let Some(origin::Anchor::NestedNative {
            rowid,
            digest,
            version,
            field,
        }) = hit.origin.clone()
        else {
            panic!("no structured evidence");
        };
        field
            .open(hit.path.clone(), hit.table.clone(), rowid, digest, version)
            .unwrap_or_else(|_| panic!("original context-filtered row could not be verified"));
        println!(
            "nested_context index={index} rank={} ms={ms} hits={}",
            position + 1,
            out.hits.len()
        );
    }
}

#[cfg(unix)]
#[test]
fn projected_name_batch_context_follows_the_original_record_across_formats() {
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let csv = dir.path().join("context.csv");
    let tsv = dir.path().join("context.tsv");
    fs::write(
        &csv,
        "person_name,company_name,city\nOther,Decoy,Paris\nMartha Adler,Alpha GmbH,Bonn\n",
    )
    .unwrap();
    fs::write(
        &tsv,
        "person_name\tcompany_name\tcity\nOther\tDecoy\tRome\nMartha Adler\tBeta GmbH\tBerlin\n",
    )
    .unwrap();
    let check = |hit: &Hit, company: &str, city: &str| {
        let c = batch::verified_name_context(hit).expect("Expected checked row context");
        assert_eq!(c.company, Some(("company_name".into(), company.into())));
        assert_eq!(c.city, Some(("city".into(), city.into())));
        assert!(c.emails.is_empty() && c.scoped_ids.is_empty());
    };
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let ctx = egui::Context::default();
    let csv_id = park_delimited_fixture(&mut app, &csv, 2);
    let tsv_id = park_delimited_fixture(&mut app, &tsv, 2);
    start_delimited_batch(&mut app, &ctx, "Marhta Adler", batch::Mode::Person);
    wait_lead(&mut app, &ctx);
    let result = app
        .multi_search
        .lead
        .batch
        .result
        .as_ref()
        .unwrap()
        .summary(0);
    assert_eq!(result.status, batch::Status::Ambiguous);
    for hit in &result.hits {
        let (company, city) = if hit.tab == Some(csv_id) {
            ("Alpha GmbH", "Bonn")
        } else {
            assert_eq!(hit.tab, Some(tsv_id));
            ("Beta GmbH", "Berlin")
        };
        assert_eq!(hit.scan_row, Some(1));
        check(hit, company, city);
    }
    let old = dir.path().join("original.csv");
    fs::rename(&csv, &old).unwrap();
    fs::write(&csv, "person_name,company_name,city\n").unwrap();
    let stale = result.hits.iter().find(|h| h.tab == Some(csv_id)).unwrap();
    assert!(batch::verified_name_context(stale).is_none());
    let other = result.hits.iter().find(|h| h.tab == Some(tsv_id)).unwrap();
    check(other, "Beta GmbH", "Berlin");

    let (_s, sqlite) = sqlite_lead_fixture();
    let (_x, xlsx) = xlsx_lead_fixture();
    let (_p, parquet) = parquet_lead_fixture();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    // NativeInputs dispatches to each projection reader; only the name
    // column is in scope. City must be projected separately for context.
    for (path, table, typo, company, city) in [
        (sqlite, "be ta", "Marhta Corp", "Martha Corp", "Zürich"),
        (
            xlsx,
            "süd team",
            "Frdia Services",
            "Frida Services",
            "Zürich",
        ),
        (parquet, "", "Frdia Services", "Frida Services", "Bonn"),
    ] {
        start_native_sqlite_batch(
            &mut app,
            &ctx,
            &path,
            typo,
            batch::Mode::Company,
            FieldScope {
                table: table.into(),
                column: "COMPANY_NAME".into(),
                ..Default::default()
            },
        );
        wait_lead(&mut app, &ctx);
        let result = app
            .multi_search
            .lead
            .batch
            .result
            .as_ref()
            .unwrap()
            .summary(0);
        assert_eq!(result.status, batch::Status::Found);
        assert_eq!(result.hits[0].distance, 1);
        check(result.hits[0], company, city);
    }
}

#[test]
fn single_exact_identity_cannot_inherit_source_or_session_collations() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("collated.duckdb");
    let writer = Connection::open(&path).unwrap();
    writer
        .execute_batch(
            "CREATE TABLE leads(id VARCHAR COLLATE NOCASE, email VARCHAR COLLATE NOACCENT);
         INSERT INTO leads VALUES ('ID-A', ' X@BÜRO.INVALID '), ('id-a', 'x@buro.invalid');
         CREATE TABLE secondary(id VARCHAR, email VARCHAR);
         INSERT INTO secondary VALUES ('ID-A', 'x@büro.invalid');",
        )
        .unwrap();
    let broad: (i64, i64) = writer
        .query_row(
            "SELECT count(*) FILTER (WHERE id='ID-A'),
                count(*) FILTER (WHERE lower(trim(email))='x@büro.invalid') FROM leads",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        broad,
        (2, 2),
        "Fixture must actually compare through source collations"
    );
    writer
        .execute_batch("SET default_collation='nocase'")
        .unwrap();
    assert_eq!(
        inspect_column(&writer, "leads", "id", Role::Id, "ID-A", Phase::Exact)
            .unwrap()
            .into_iter()
            .map(|(value, _, _)| value)
            .collect::<Vec<_>>(),
        ["ID-A"]
    );
    writer
        .execute_batch("SET default_collation='noaccent'")
        .unwrap();
    assert_eq!(
        inspect_column(
            &writer,
            "leads",
            "email",
            Role::Email,
            "x@büro.invalid",
            Phase::Exact
        )
        .unwrap()
        .into_iter()
        .map(|(value, _, _)| value)
        .collect::<Vec<_>>(),
        ["X@BÜRO.INVALID"]
    );
    drop(writer);
    let path = path.canonicalize().unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let run = |needle| run_search(vec![path.clone()], needle, &Control::default(), |_| {}).unwrap();
    for (needle, role) in [("ID-A", Role::Id), (" x@büro.invalid ", Role::Email)] {
        let single = run(needle);
        assert!(single.errors.is_empty());
        assert_eq!(single.hits.len(), 2);
        let mut single_rows = BTreeSet::new();
        for hit in &single.hits {
            assert_eq!(hit.role, role);
            let Some(origin::Anchor::Native { rowid, .. }) = &hit.origin else {
                panic!("Exact result lacks native original");
            };
            assert_eq!(*rowid, 0);
            single_rows.insert((hit.table.as_str(), *rowid));
        }
        let request =
            std::sync::Arc::new(batch::Request::in_mode(needle, batch::Mode::Exact).unwrap());
        let lanes = batch::native(
            vec![path.clone()],
            &request,
            &Control::default(),
            &FieldScope::default(),
            &mapping::Mappings::default(),
        );
        let out = batch::ResultSet { request, lanes };
        let witnesses = out.summary(0);
        assert!(!witnesses.partial);
        assert_eq!(witnesses.status, batch::Status::Ambiguous);
        let rows: BTreeSet<_> = witnesses
            .hits
            .iter()
            .map(|hit| {
                let Some(origin::Anchor::Native { rowid, .. }) = &hit.origin else {
                    panic!("Exact batch result lacks native original");
                };
                (hit.table.as_str(), *rowid)
            })
            .collect();
        assert_eq!(rows, single_rows);
    }
    let accent_free = run("x@buro.invalid");
    assert_eq!(accent_free.hits.len(), 1);
    assert_eq!(accent_free.hits[0].value, "x@buro.invalid");
    assert_eq!(std::fs::read(path).unwrap(), bytes);
}

#[test]
fn literal_lead_id_spaces_survive_single_search_and_file_projection() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("exact.duckdb");
    let writer = Connection::open(&db).unwrap();
    writer
        .execute_batch(
            "CREATE TABLE leads(id VARCHAR, email VARCHAR, company_name VARCHAR);
        INSERT INTO leads VALUES ('ABC', 'b@example.invalid', 'Martha Corp'),
          (' ABC ', 'a@example.invalid', 'None');",
        )
        .unwrap();
    drop(writer);
    let csv = dir.path().join("literal.csv");
    std::fs::write(&csv, "lead_id,email,company_name\nABC,b@example.invalid,Martha Corp\n\" ABC \",a@example.invalid,None\n").unwrap();
    let ctx = egui::Context::default();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let csv_id = park_delimited_fixture(&mut app, &csv, 2);
    for (needle, role, expected, ordinal) in [
        (" ABC ", Role::Id, " ABC ", 1),
        ("ABC", Role::Id, "ABC", 0),
        ("  A@EXAMPLE.INVALID  ", Role::Email, "a@example.invalid", 1),
        ("  Marhta Corp  ", Role::Company, "Martha Corp", 0),
    ] {
        let target =
            loaded::Target::from_tab(&app.tabs[app.active_tab], &mapping::Mappings::default());
        app.multi_search.query = needle.into();
        app.multi_search
            .lead
            .start_request(
                vec![db.clone()],
                vec![target],
                FieldScope::default(),
                needle.into(),
                ctx.clone(),
            )
            .unwrap();
        wait_lead(&mut app, &ctx);
        let result = &app.multi_search.lead.snapshot;
        assert!(
            result.finished && result.errors.is_empty(),
            "{:?}",
            result.errors
        );
        let hits: Vec<_> = result.hits.iter().filter(|hit| hit.role == role).collect();
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|hit| hit.value == expected));
        assert_eq!(
            hits.iter()
                .find(|h| h.tab == Some(csv_id))
                .unwrap()
                .scan_row,
            Some(ordinal)
        );
        assert!(hits.iter().any(|h| matches!(h.origin, Some(origin::Anchor::Native { rowid, .. }) if rowid == ordinal as i64)));
    }
}

#[test]
fn company_batch_aliases_rank_exact_then_saved_alias_and_bind_the_source() {
    use dbmaster::data::{CellValue, ColumnInfo};
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("companies.duckdb");
    let writer = Connection::open(&path).unwrap();
    writer.execute_batch(
        "CREATE TABLE names(company_name VARCHAR);
         INSERT INTO names VALUES ('Beacon Ventures'), ('Old Port'), ('Olp Port'), ('Shared Name');
         CREATE TABLE secondary(company_name VARCHAR);
         INSERT INTO secondary VALUES ('Harbour Holdings');",
    ).unwrap();
    drop(writer);
    let path = path.canonicalize().unwrap();
    let stamp = origin::SourceVersion::read(&path).unwrap();
    let mut app = OctaApp::new(vec![], Default::default(), dbmaster::ui::settings::IconVariant::Rose);
    let mut loaded = crate::app::state::TabState::new(Default::default());
    loaded.table.columns = ["company_name", "full_name"].map(|name| ColumnInfo {
        name: name.into(),
        data_type: "Utf8".into(),
    }).to_vec();
    let cell = |text: &str| CellValue::String(text.into());
    loaded.table.rows = vec![vec![cell("The Long Harbour Company"), cell("Beacon Ventures")]];
    let id = loaded.id.0;
    app.tabs.push(loaded);
    let ctx = egui::Context::default();
    let scope = BTreeSet::from([SourceKey::Native(path.clone()), SourceKey::Loaded(id)]);
    let fields = FieldScope::default();
    let book = aliases::Book::test_groups(&[
        ("Beacon Ventures", &["Old Port", "Shared Name", "The Long Harbour Company"]),
        ("Bay Group", &["Shared Name", "Harbour Holdings"]),
    ]);
    app.multi_search.lead.alias_editor.set_test_book(book);
    let run = |app: &mut OctaApp, mode, draft: &str| {
        let lead = &mut app.multi_search.lead;
        lead.batch.mode = mode;
        lead.batch.draft = draft.into();
        let target = loaded::Target::from_tab(app.tabs.last().unwrap(), &lead.field_editor.mappings);
        lead.start_batch_request(vec![path.clone()], vec![target], fields.clone(), scope.clone(), &app.tabs, ctx.clone()).unwrap();
        wait_lead(app, &ctx);
        assert!(app.multi_search.lead.failure.is_none());
    };
    run(&mut app, batch::Mode::Company, "Old Port\nShared Name\nBeacon Ventures\nBeacon Venturs");
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    let first = result.summary(0);
    assert_eq!(first.hits[0].value, "Old Port");
    assert!(!first.hits[0].alias_match);
    let alias = first.hits[1];
    assert!(alias.alias_match && alias.value != "Olp Port");
    assert!(matches!(alias.origin,
        Some(origin::Anchor::Native { .. } | origin::Anchor::Loaded(_))));
    assert_eq!(result.request.alias_conflicts, BTreeSet::from([1]));
    let shared = result.summary(1);
    assert_eq!(shared.hits.len(), 1);
    assert!(!shared.hits[0].alias_match);
    assert_eq!(shared.hits[0].value, "Shared Name");
    assert_eq!(result.summary(2).hits[0].value, "Beacon Ventures");
    assert!(result.lanes.iter().any(|lane| match lane.key {
        SourceKey::Loaded(_) => batch::preview(&result.request, &[], Some(lane))
            .iter().any(|row| row.value == "The Long Harbour Company"),
        _ => false,
    }));
    assert!(!result.summary(3).hits.iter().any(|hit| hit.alias_match));
    let lead = &mut app.multi_search.lead;
    assert!(!lead.batch.is_stale(&fields, &scope, &lead.field_editor.mappings, lead.alias_editor.book()));
    lead.alias_editor.set_test_book(aliases::Book::default());
    assert!(lead.batch.is_stale(&fields, &scope, &lead.field_editor.mappings, lead.alias_editor.book()));

    run(&mut app, batch::Mode::Person, "Old Port");
    assert!(app.multi_search.lead.batch.result.as_ref().unwrap().summary(0).hits.is_empty());
    assert_eq!(origin::SourceVersion::read(&path).unwrap(), stamp);
}

#[test]
fn mixed_lead_batch_ranks_exact_first_and_keeps_name_reasons_across_sources() {
    use dbmaster::data::{CellValue, ColumnInfo};
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("directory.duckdb");
    let writer = Connection::open(&path).unwrap();
    writer.execute_batch(
        "CREATE TABLE identifiers(id VARCHAR, email VARCHAR);
         INSERT INTO identifiers VALUES ('Martha', 'alias@example.invalid'), ('001', NULL);
         CREATE TABLE firms(company_name VARCHAR);
         INSERT INTO firms VALUES ('Martha'), ('Lumen Robotics'), ('alias@example.invalid');",
    ).unwrap();
    drop(writer);
    let path = path.canonicalize().unwrap();
    let stamp = origin::SourceVersion::read(&path).unwrap();
    let mut app = OctaApp::new(vec![], Default::default(), dbmaster::ui::settings::IconVariant::Rose);
    let mut tab = crate::app::state::TabState::new(Default::default());
    tab.table.columns = ["person_name", "company_name"].map(|name| ColumnInfo {
        name: name.into(),
        data_type: "Utf8".into(),
    }).to_vec();
    let cell = |text: &str| CellValue::String(text.into());
    tab.table.rows = vec![vec![cell("Marhta"), cell("An independent firm")],
                          vec![cell("Lumen Robotics"), CellValue::Null]];
    let id = tab.id.0;
    app.tabs.push(tab);
    let ctx = egui::Context::default();
    let selected = BTreeSet::from([SourceKey::Native(path.clone()), SourceKey::Loaded(id)]);
    let lead = &mut app.multi_search.lead;
    lead.alias_editor.set_test_book(aliases::Book::test_groups(&[("Lumen Robotics", &["Old Crane"])]));
    lead.batch.mode = batch::Mode::Mixed;
    lead.batch.draft = "Martha\nalias@example.invalid\n001\nOld Crane\nNobody comparable".into();
    let target = loaded::Target::from_tab(app.tabs.last().unwrap(), &lead.field_editor.mappings);
    lead.start_batch_request(vec![path.clone()], vec![target], FieldScope::default(),
        selected, &app.tabs, ctx.clone()).unwrap();
    wait_lead(&mut app, &ctx);
    assert!(app.multi_search.lead.failure.is_none(), "{:?}", app.multi_search.lead.failure);
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    let named_id = result.summary(0);
    assert_eq!(named_id.status, batch::Status::Found);
    assert_eq!(named_id.hits[0].role, Role::Id);
    assert_eq!(named_id.suggestions.iter().map(|hit| hit.role).collect::<Vec<_>>(),
        [Role::Company, Role::Person]);
    assert!(matches!(named_id.suggestions[0].origin, Some(origin::Anchor::Native { .. })));
    assert_eq!(named_id.suggestions[1].tab, Some(id));
    assert_eq!(named_id.suggestions[1].distance, 1);
    let mail = result.summary(1);
    assert_eq!(mail.hits[0].role, Role::Email);
    assert!(mail.suggestions.is_empty());
    assert!(contact::Offer::batch(result, 1).is_none());
    let id_only = result.summary(2);
    assert_eq!(id_only.hits[0].value, "001");
    assert!(id_only.suggestions.is_empty());
    let company = result.summary(3);
    assert_eq!(company.hits.len(), 1);
    assert!(company.hits[0].alias_match);
    assert_eq!(company.hits[0].role, Role::Company);
    assert_eq!(result.summary(4).status, batch::Status::Missing);
    let report = review::for_batch(result, review::Privacy::Redacted).unwrap();
    let reason = report.columns.iter().position(|c| c.name == "reason").unwrap();
    assert_eq!(report.rows[1][reason], cell("exact_id"));
    assert_eq!(report.rows[2][reason], cell("normalized_company"));
    assert_eq!(report.rows[3][reason], cell("fuzzy_person"));
    let kind = report.columns.iter().position(|c| c.name == "kind").unwrap();
    let rank = report.columns.iter().position(|c| c.name == "witness_rank").unwrap();
    assert_eq!(report.rows[1][kind], cell("witness"));
    assert_eq!(report.rows[2][kind], cell("suggestion"));
    assert_eq!(report.rows[3][kind], cell("suggestion"));
    assert_eq!(report.rows[1][rank], CellValue::Int(1));
    assert_eq!(report.rows[2][rank], CellValue::Int(1));
    assert_eq!(report.rows[3][rank], CellValue::Int(2));
    assert_eq!(origin::SourceVersion::read(&path).unwrap(), stamp);
}

#[test]
fn mixed_batch_applies_nested_rules_before_ranking_on_duckdb_sqlite_and_open_tab() {
    use details::Facet::{City, Company, Person};
    use dbmaster::data::{CellValue, ColumnInfo};
    use rules::{Logic, Rule};
    let temp = tempfile::tempdir().unwrap();
    let duck = temp.path().join("batch.duckdb");
    let writer = Connection::open(&duck).unwrap();
    writer.execute_batch(
        "CREATE TABLE leads(id VARCHAR, company_name VARCHAR, person_name VARCHAR, city VARCHAR,
                            raw_data STRUCT(ceo_name VARCHAR));
         INSERT INTO leads VALUES
         ('Q001', 'Unrelated Firm', 'Dana Beispiel', 'Berlin', struct_pack(ceo_name := 'Martha')),
         ('Q001', 'North Ridge Logistics', 'Wrong Person', 'Paris', struct_pack(ceo_name := 'Martha')),
         ('Q001', 'North Ridge Logisticx', 'Dana Beispiel', 'Berlin', struct_pack(ceo_name := 'Martha')),
         ('NORESULT', 'North Ridge Logistics', 'Dana Beispiel', 'Munich', NULL);
         CREATE TABLE metadata(version BIGINT); INSERT INTO metadata VALUES (1);",
    ).unwrap();
    drop(writer);
    let linked = temp.path().join("branch.sqlite");
    let writer = rusqlite::Connection::open(&linked).unwrap();
    writer.execute_batch(
        "CREATE TABLE directory(id TEXT, company_name TEXT, person_name TEXT, city TEXT);
         INSERT INTO directory VALUES
         ('Q001','North Ridge Logistics','Wrong Person','Paris'),
         ('Q001','North Ridge Logistics','Wrong Person','Paris');
         WITH RECURSIVE filler(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM filler WHERE i<8192)
         INSERT INTO directory SELECT 'ignore',NULL,NULL,NULL FROM filler;
         INSERT INTO directory VALUES ('Q001','North Ridge Logistics','Dana Beispiel','Paris');
         CREATE TABLE metadata(version INTEGER); INSERT INTO metadata VALUES (1);",
    ).unwrap();
    drop(writer);

    let duck = duck.canonicalize().unwrap();
    let linked = linked.canonicalize().unwrap();
    let duck_before = origin::SourceVersion::read(&duck).unwrap();
    let linked_before = std::fs::read(&linked).unwrap();
    let cell = |text: &str| CellValue::String(text.into());
    let mut tab = crate::app::state::TabState::new(Default::default());
    tab.table.columns = ["id", "company_name", "person_name", "city"].map(|name| ColumnInfo {
        name: name.into(),
        data_type: "Utf8".into(),
    }).to_vec();
    tab.table.rows = vec![
        vec![cell("Q002"),cell("North Ridge Logistics"),cell("Wrong Person"),cell("Paris")],
        vec![cell("Q002"),cell("Unrelated Firm"),cell("Dana Beispiel"),cell("Berlin")],
        vec![cell("Q002"),cell("North Ridge Logistics"),cell("Dana Beispiel"),cell("Paris")],
    ];
    let tab_id = tab.id.0;
    let mut app = OctaApp::new(vec![], Default::default(), dbmaster::ui::settings::IconVariant::Rose);
    app.tabs.push(tab);
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.open_lead_batch(&ctx);
    let condition = |facet, term: &str| Rule::Match { facet, term: term.into() };
    let scope = FieldScope {
        criteria: details::Criteria {
            company: "North Ridge Logistics".into(),
            rule: Some(Rule::Group { op: Logic::Any, rules: vec![
                condition(City, "Berlin"),
                Rule::Group { op: Logic::All, rules: vec![
                    condition(City, "Paris"), condition(Person, "Dana Beispiel"),
                    condition(Company, "North Ridge Logistics"),
                ] },
            ] }),
            ..Default::default()
        },
        ..Default::default()
    };
    let lead = &mut app.multi_search.lead;
    lead.batch.mode = batch::Mode::Mixed;
    lead.batch.draft = "Q001\nQ002\nMarhta\nNORESULT".into();
    lead.scope = scope.clone();
    let target = loaded::Target::from_tab(app.tabs.last().unwrap(), &lead.field_editor.mappings);
    lead.start_batch_request(
        vec![duck.clone(), linked.clone()], vec![target], scope,
        BTreeSet::from([SourceKey::Native(duck.clone()), SourceKey::Native(linked.clone()),
                        SourceKey::Loaded(tab_id)]),
        &app.tabs, ctx.clone(),
    ).unwrap();
    wait_lead(&mut app, &ctx);
    assert!(app.multi_search.lead.failure.is_none(), "{:?}", app.multi_search.lead.failure);
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    assert!(result.request.has_row_filters());
    let exact = result.summary(0);
    assert_eq!(exact.status, batch::Status::Ambiguous);
    assert!(!exact.partial);
    assert_eq!(exact.hits.len(), 2);
    assert!(exact.hits.iter().any(|hit| {
        hit.path == duck && hit.rule_mask == 1
            && matches!(hit.origin, Some(origin::Anchor::Native { rowid: 2, .. }))
    }));
    assert!(exact.hits.iter().any(|hit| {
        hit.path == linked && hit.scan_row == Some(8194) && hit.rule_mask == 14
            && matches!(hit.origin, Some(origin::Anchor::Sqlite(_)))
    }));
    let loaded = result.summary(1);
    assert_eq!(loaded.status, batch::Status::Found);
    assert_eq!(loaded.hits[0].scan_row, Some(2));
    assert_eq!(loaded.hits[0].tab, Some(tab_id));
    assert_eq!(loaded.hits[0].rule_mask, 14);
    let person = result.summary(2);
    assert_eq!(person.hits[0].role, Role::Person);
    assert_eq!(person.hits[0].distance, 1);
    assert!(matches!(person.hits[0].origin, Some(origin::Anchor::NestedNative { rowid: 2, .. })));
    assert_eq!(person.hits[0].rule_mask, 1);
    let full = review::for_batch(result, review::Privacy::Full).unwrap();
    let redacted = review::for_batch(result, review::Privacy::Redacted).unwrap();
    let col = |key| full.columns.iter().position(|c| c.name == key).unwrap();
    let reasons = |table: &dbmaster::data::DataTable| {
        table.rows.iter().filter_map(|row| match (&row[col("rule_mask")], &row[col("rule_reason")]) {
            (CellValue::Int(mask), CellValue::String(reason)) => Some((*mask, reason.clone())),
            _ => None,
        }).collect::<Vec<_>>()
    };
    let full_reasons = reasons(&full);
    assert!(full_reasons.iter().any(|(mask, reason)| *mask == 1 && reason.contains("Berlin") && !reason.contains("Paris")));
    assert!(full_reasons.iter().any(|(mask, reason)| *mask == 14 && reason.contains("Paris") && reason.contains("Dana Beispiel") && !reason.contains("Berlin")));
    let redacted_reasons = reasons(&redacted);
    assert_eq!(full_reasons.iter().map(|(mask, _)| mask).collect::<Vec<_>>(),
        redacted_reasons.iter().map(|(mask, _)| mask).collect::<Vec<_>>());
    assert!(redacted_reasons.iter().any(|(mask, reason)| *mask == 1 && reason.contains("condition_1") && !reason.contains("condition_2")));
    assert!(redacted_reasons.iter().any(|(mask, reason)| *mask == 14 && reason.contains("condition_2") && reason.contains("condition_4")));
    assert!(redacted.rows.iter().flatten().all(|cell| match cell {
        CellValue::String(value) => ["Berlin", "Paris", "Dana Beispiel", "North Ridge"].iter().all(|secret| !value.contains(secret)),
        _ => true,
    }));
    assert_eq!(result.summary(3).status, batch::Status::Missing);
    assert_eq!(origin::SourceVersion::read(&duck).unwrap(), duck_before);
    assert_eq!(std::fs::read(&linked).unwrap(), linked_before);

    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 900.0))),
            ..Default::default()
        },
        |ui| app.render_lead_lookup(ui),
    );
    out.textures_delta.clear();
    let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
    for labels in [["Detailed search (active)", "Detailsuche (aktiv)"],
                   ["Rule builder (active)", "Regelbaukasten (aktiv)"]] {
        assert!(nodes.iter().any(|(_, node)| {
            node.label().or(node.value()).is_some_and(|text| labels.contains(&text))
        }), "missing an accessible batch filter editor");
    }
}

#[cfg(unix)]
#[test]
fn email_lists_keep_exact_tokens_order_originals_and_batch_rules() {
    use dbmaster::data::CellValue;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let duck = root.join("leads.duckdb");
    let csv = root.join("import.csv");
    let sqlite = root.join("locations.sqlite");
    let conn = Connection::open(&duck).unwrap();
    conn.execute_batch(
        "CREATE TABLE crm(id VARCHAR, email VARCHAR, city VARCHAR);
         INSERT INTO crm VALUES
           ('1',repeat('first@sample.invalid; ', 15) || 'NEEDLE@sample.invalid, needle@sample.invalid','Berlin'),
           ('2','ignored; needle@sample.invalid','Berlin'),
           ('3','lead@sample.invalid, notneedle@sample.invalid','Berlin'),
           ('6','needle@sample.invalid; .@.','Berlin'),
           ('7','Name <other@sample.invalid>; needle@sample.invalid','Berlin');
         INSERT INTO crm VALUES
           ('8',repeat(' ', 2049 - length('whole@sample.invalid; aux@sample.invalid')) ||
                'whole@sample.invalid; aux@sample.invalid','Berlin');
         CREATE TABLE archived(id VARCHAR, email VARCHAR, city VARCHAR);
         INSERT INTO archived VALUES
           ('needle@sample.invalid','archive@sample.invalid','Paris'),
           ('5','other@sample.invalid; needle@sample.invalid','Paris');",
    ).unwrap();
    drop(conn);
    let csv_raw = format!("{}CSV@sample.invalid; csv@sample.invalid", "one@sample.invalid, ".repeat(20));
    std::fs::write(&csv, format!("id,email,city\n007,\"{csv_raw}\",Berlin\n")).unwrap();
    let email_list = "aux@sample.invalid; sqlite@sample.invalid";
    let at_cap = format!("{}{}", " ".repeat(loaded::MAX_CELL_BYTES - email_list.len()), email_list);
    let above_cap = format!(" {at_cap}");
    let conn = rusqlite::Connection::open(&sqlite).unwrap();
    conn.execute("CREATE TABLE directory(id TEXT PRIMARY KEY, email TEXT, city TEXT)", []).unwrap();
    conn.execute("INSERT INTO directory VALUES ('a', ?1, 'Berlin'), ('b', ?2, 'Berlin')",
        [&at_cap, &above_cap]).unwrap();
    drop(conn);
    let mut app = OctaApp::new(vec![], Default::default(), dbmaster::ui::settings::IconVariant::Rose);
    let ctx = egui::Context::default();
    let paths = vec![duck.clone(), csv.clone(), sqlite.clone()];
    app.multi_search.lead.add_direct_files(paths.clone());
    let (_, _, native_aliases) = lead_sources(&app);
    let inputs = NativeInputs { paths: paths.clone(), native_aliases };
    let control = Control::default();
    let search = |q| {
        let out = run_scoped(inputs.clone(), q, &control, &FieldScope::default(),
            &mapping::Mappings::default(), None, |_| {}).unwrap();
        assert!(out.finished && out.errors.is_empty() && out.native_failed.is_empty());
        out
    };
    let out = search("needle@sample.invalid");
    assert_eq!(out.hits.iter().map(|h| h.role).collect::<Vec<_>>(),
        [Role::Email, Role::Email, Role::Id]);
    let hit = out.hits.iter().find(|h| h.table == r#""main"."crm""#).unwrap();
    assert_eq!(
        evidence_label(hit, false),
        format!("Exact email in address list · {}", hit.value)
    );
    assert_eq!(hit.value, format!("{}NEEDLE@sample.invalid, needle@sample.invalid",
        "first@sample.invalid; ".repeat(15)));
    let Some(origin::Anchor::Native { rowid, digest, version }) = hit.origin.clone() else {
        panic!("missing database witness");
    };
    let (_, table, row, column) = origin::open_native(
        duck.clone(), hit.table.clone(), hit.column.clone(), rowid, digest, version,
    ).unwrap();
    assert_eq!(table.get(row, column).unwrap().to_string(), hit.value);

    let out = search("csv@sample.invalid");
    assert!(contact::Offer::single(&out, "csv@sample.invalid").is_none());
    assert_eq!(out.hits.len(), 1);
    let hit = &out.hits[0];
    assert_eq!(hit.path, csv);
    let Some(origin::Anchor::Delimited(bookmark)) = &hit.origin else {
        panic!("missing CSV witness");
    };
    let original = bookmark.read_checked(&control, &hit.column).unwrap();
    assert_eq!(original.table.get(0, original.column).unwrap().to_string(), csv_raw);

    assert!(search("whole@sample.invalid; aux@sample.invalid").hits.is_empty());
    let out = search("sqlite@sample.invalid");
    assert_eq!(out.hits.len(), 1);
    let hit = &out.hits[0];
    assert_eq!(hit.path, sqlite);
    let Some(origin::Anchor::Sqlite(bookmark)) = &hit.origin else {
        panic!("missing SQLite witness at the raw byte cap");
    };
    let original = bookmark.read_checked(&control, &hit.column).unwrap();
    assert_eq!(original.table.get(0, original.column).unwrap().to_string(), at_cap);

    app.open_lead_batch(&ctx);
    let mut tab = crate::app::state::TabState::new(Default::default());
    tab.table.columns = ["email", "city"].map(|name| dbmaster::data::ColumnInfo {
        name: name.into(), data_type: "Utf8".into(),
    }).to_vec();
    let loaded_raw = format!("{}loaded@sample.invalid", "one@sample.invalid; ".repeat(20));
    tab.table.rows = vec![vec![CellValue::String(loaded_raw.clone()), CellValue::String("Berlin".into())]];
    let loaded_id = tab.id.0;
    app.tabs.push(tab);
    let mut selected = paths.iter().cloned().map(SourceKey::Native).collect::<BTreeSet<_>>();
    selected.insert(SourceKey::Loaded(loaded_id));
    for city in ["", "Berlin"] {
        let scope = FieldScope {
            criteria: details::Criteria { city: city.into(), ..Default::default() },
            ..Default::default()
        };
        let lead = &mut app.multi_search.lead;
        lead.batch.mode = batch::Mode::Exact;
        lead.batch.draft = "needle@sample.invalid\ncsv@sample.invalid\nabsent@sample.invalid\nloaded@sample.invalid\nwhole@sample.invalid; aux@sample.invalid".into();
        let target = loaded::Target::from_tab(app.tabs.last().unwrap(), &lead.field_editor.mappings);
        lead.start_batch_request(inputs.clone(), vec![target], scope,
            selected.clone(), &app.tabs, ctx.clone()).unwrap();
        wait_lead_for(&mut app, &ctx, Duration::from_secs(8));
        let result = app.multi_search.lead.batch.result.as_ref().unwrap();
        let needle = result.summary(0);
        assert!(!needle.partial);
        if city.is_empty() {
            assert_eq!(needle.status, batch::Status::Ambiguous);
        } else {
            assert_eq!(needle.status, batch::Status::Found);
            assert_eq!(needle.hits.len(), 1);
            assert!(needle.hits[0].table == r#""main"."crm""#);
        }
        let csv_result = result.summary(1);
        assert_eq!(csv_result.status, batch::Status::Found);
        assert_eq!(csv_result.hits.len(), 1);
        assert_eq!(csv_result.hits[0].path, csv);
        assert!(contact::Offer::batch(result, 1).is_none());
        assert_eq!(result.summary(2).status, batch::Status::Missing);
        let loaded = result.summary(3);
        assert_eq!(loaded.status, batch::Status::Found);
        assert_eq!(loaded.hits[0].value, loaded_raw);
        let Some(origin::Anchor::Loaded(anchor)) = &loaded.hits[0].origin else {
            panic!("missing open-tab witness");
        };
        let table = &app.tabs.last().unwrap().table;
        assert!(anchor.matches(table, 0));
        assert!(origin::cell_matches(table, 0, 0, &loaded.hits[0].value, true));
        assert_eq!(result.summary(4).status, batch::Status::Missing);
    }
}

#[test]
#[ignore = "read-only benchmark requiring the largest local leads DuckDB"]
fn benchmark_real_email_list_leads() {
    let path = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").expect("benchmark fixture"));
    let path = path.canonicalize().expect("benchmark fixture must exist");
    let conn = open(&path).expect("benchmark source read-only");
    // Use a narrower ASCII fixture rule independent of the matcher.
    let (rowid, raw, needle): (i64, String, String) = conn.query_row(
        r"SELECT rowid, email, lower(trim(regexp_split_to_array(email, '[,;]')[2]))
          FROM main.leads
          WHERE rowid < 500000 AND length(email) <= 256
            AND regexp_full_match(email, '[ ]*[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+([ ]*[,;][ ]*[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+)+[ ]*')
            AND lower(trim(regexp_split_to_array(email, '[,;]')[1])) <>
                lower(trim(regexp_split_to_array(email, '[,;]')[2]))
          ORDER BY rowid LIMIT 1",
        [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).expect("read-only sample of a genuine multi-address cell");
    drop(conn);
    let fields = FieldScope {
        schema: "main".into(), table: "leads".into(), column: "email".into(),
        ..Default::default()
    };
    let start = Instant::now();
    let out = run_scoped(vec![path.clone()], &needle, &Control::default(), &fields,
        &mapping::Mappings::default(), None, |_| {}).expect("search in the complete lead table");
    let ms = start.elapsed().as_millis();
    assert!(out.finished && out.errors.is_empty() && out.native_failed.is_empty());
    let hit = out.hits.iter().find(|hit| {
        hit.role == Role::Email && hit.value == raw.trim()
            && matches!(hit.origin, Some(origin::Anchor::Native { rowid: physical, .. }) if physical == rowid)
    }).expect("independently sampled email list was found");
    let Some(origin::Anchor::Native { rowid, digest, version }) = hit.origin.clone() else {
        panic!("missing database witness");
    };
    let (_, page, row, column) = origin::open_native(
        path.clone(), hit.table.clone(), hit.column.clone(), rowid, digest, version,
    ).expect("read-only original email row");
    assert!(page.get(row, column).is_some_and(|cell| cell.to_string() == raw));
    let request = batch::Request::in_mode(&needle, batch::Mode::Exact).expect("exact batch");
    let start = Instant::now();
    let lanes = batch::native_planned(vec![path], &batch::ColumnSearch { request: &request, fuzzy: None },
        &Control::default(), &fields, &mapping::Mappings::default());
    let batch_ms = start.elapsed().as_millis();
    let result = batch::ResultSet { request: Arc::new(request), lanes };
    let summary = result.summary(0);
    assert!(!summary.partial);
    assert!(summary.hits.iter().any(|hit| {
        hit.role == Role::Email && hit.value == raw.trim()
            && matches!(hit.origin, Some(origin::Anchor::Native { rowid: physical, .. }) if physical == rowid)
    }), "exact batch did not retain the independently sampled email list");
    println!("real_email_list elapsed_ms={ms} sampled_row_equal=true original_reread=1 batch_ms={batch_ms}");
}
