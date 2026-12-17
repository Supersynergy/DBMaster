use std::{fs, time::Instant};

use super::*;

fn create(dir: &Path, file: &str, ddl: &str) -> PathBuf {
    let path = dir.join(file);
    Connection::open(&path).unwrap().execute_batch(ddl).unwrap();
    path.canonicalize().unwrap()
}

fn run(paths: Vec<PathBuf>, input: &str, fields: FieldScope, control: &Control) -> ResultSet {
    let request = Arc::new(Request::parse(input).unwrap());
    let lanes = native(paths, &request, control, &fields, &Mappings::default());
    ResultSet { request, lanes }
}

fn company_batch(path: PathBuf, input: &str) -> ResultSet {
    let request = Arc::new(Request::in_mode(input, Mode::Company).unwrap());
    let plan = fuzzy_batch::Plan::build(&request.entries).unwrap();
    let lanes = native_planned(
        vec![path],
        &ColumnSearch {
            request: &request,
            fuzzy: Some(&plan),
        },
        &Control::default(),
        &FieldScope::default(),
        &Mappings::default(),
    );
    ResultSet { request, lanes }
}

#[test]
fn sharp_s_batch_suggestion_preserves_rank_ids_and_redacts_the_export() {
    use dbmaster::data::CellValue;
    let dir = tempfile::tempdir().unwrap();
    let path = create(
        dir.path(),
        "names.duckdb",
        "CREATE TABLE leads(id VARCHAR, company_name VARCHAR, email VARCHAR);
         INSERT INTO leads VALUES ('Gross','Gross','same@sample.invalid'),
          ('old','Groos','other@sample.invalid'),('a','Groß','a@sample.invalid'),
          ('b','Groß GmbH','b@sample.invalid'), ('c','Fußweg','c@sample.invalid');",
    );
    let result = company_batch(path.clone(), "Gross\nGroß\nFussweg\nGross GmbH");
    let plain = result.summary(0);
    assert!(!plain.partial);
    assert_eq!(
        plain
            .hits
            .iter()
            .map(|h| h.value.as_str())
            .collect::<Vec<_>>(),
        ["Gross", "Groos"]
    );
    let extra = plain.orthographic_spelling.unwrap();
    assert_eq!(extra.raw, "Groß");
    assert_eq!(extra.hit.column, "company_name");
    let Some(Anchor::Native {
        rowid,
        digest,
        version,
    }) = &extra.hit.origin
    else {
        panic!("missing physical witness");
    };
    let (_, page, row, col) = super::super::origin::open_native(
        path.clone(),
        extra.hit.table.clone(),
        extra.hit.column.clone(),
        *rowid,
        digest.clone(),
        version.clone(),
    )
    .unwrap();
    assert_eq!(page.get(row, col), Some(&CellValue::String("Groß".into())));
    assert_eq!(
        result.summary(1).orthographic_spelling.unwrap().raw,
        "Gross"
    );
    let only = result.summary(2);
    assert_eq!(only.status, Status::Unresolved);
    assert!(only.hits.is_empty());
    assert_eq!(only.orthographic_spelling.unwrap().raw, "Fußweg");
    assert!(
        result.summary(3).orthographic_spelling.is_none(),
        "a spelling inside the main budget is not repeated in the extra lane"
    );

    let export =
        super::super::review::for_batch(&result, super::super::review::Privacy::Redacted).unwrap();
    let idx = |key| export.columns.iter().position(|c| c.name == key).unwrap();
    let rows = export
        .rows
        .iter()
        .filter(|row| row[idx("reason")] == CellValue::String("sharp_s_variant".into()));
    assert_eq!(rows.clone().count(), 3);
    for row in rows {
        for column in [
            "match_value",
            "source_path",
            "witness_rank",
            "distance",
            "score",
        ] {
            assert_eq!(row[idx(column)], CellValue::Null);
        }
        assert_ne!(row[idx("source")], CellValue::Null);
    }

    let exact = run(
        vec![path],
        "Gross\nsame@sample.invalid\nGroß",
        FieldScope::default(),
        &Control::default(),
    );
    assert_eq!(exact.summary(0).hits[0].role, Role::Id);
    assert_eq!(exact.summary(1).hits[0].role, Role::Email);
    assert_eq!(exact.summary(2).status, Status::Missing);
    assert!(exact.summary(0).orthographic_spelling.is_none());
}

#[test]
fn sharp_s_batch_retries_primary_if_the_variant_query_fails() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE leads(company_name VARCHAR); INSERT INTO leads VALUES ('Gross'), ('Groß');",
    )
    .unwrap();
    let request = Request::in_mode("Gross\nAlice", Mode::Company).unwrap();
    let plan = fuzzy_batch::Plan::build(&request.entries).unwrap();
    let search = ColumnSearch {
        request: &request,
        fuzzy: Some(&plan),
    };
    let args = search.params(Role::Company, None);
    let mut attempts = 0;
    let (observed, retried) = search
        .with_primary_retry(&Control::default(), Role::Company, |search| {
            attempts += 1;
            let sql = search.query("leads", "company_name", Role::Company, Some("rowid"), true);
            if attempts == 1 {
                assert!(sql.contains("sharp_hits"));
                bail!("injected supplementary query failure");
            }
            assert!(!sql.contains("sharp_hits") && !sql.contains("contains(folded, 'ß')"));
            let mut stmt = conn.prepare(&sql)?;
            let mut rows = stmt.query(params_from_iter(&args))?;
            let row = search.read_row(Role::Company, rows.next()?.expect("primary witness"))?;
            assert!(rows.next()?.is_none());
            Ok(row)
        })
        .unwrap();
    assert!(retried && attempts == 2);
    assert!(!observed.orthographic);
    assert_eq!(observed.value, "Gross");
    let mut lane = Lane::new(SourceKey::Loaded(5), "leads".into());
    lane.checked.insert(Role::Company);
    search.mark_spelling_unchecked(&mut lane, Role::Company);
    let result = ResultSet { request: Arc::new(request), lanes: vec![lane] };
    assert!(result.summary(0).partial);
    assert!(!result.summary(1).partial);
    assert_eq!(result.summary(1).status, Status::Missing);
}

#[test]
#[ignore = "opt-in read-only test on the largest lead source; only counts leave the worker"]
fn benchmark_real_sharp_s_company_short_suggestions() {
    use duckdb::{AccessMode, Config};
    let path =
        PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").expect("benchmark database"));
    let conn = Connection::open_with_flags(
        &path,
        Config::default().access_mode(AccessMode::ReadOnly).unwrap(),
    )
    .unwrap_or_else(|_| panic!("read-only benchmark connection"));
    conn.execute_batch("SET threads=2; SET memory_limit='512MB'; SET temp_directory=''; SET enable_external_access=false;")
        .unwrap_or_else(|_| panic!("read-only benchmark settings"));
    let cases: Vec<(String, String)> = conn.prepare(
        r"WITH ranked AS (
            SELECT DISTINCT company_name AS raw,
                   trim(regexp_replace(lower(strip_accents(company_name)), '[^\p{L}\p{N}]+', ' ', 'g')) AS n
            FROM main.leads WHERE contains(lower(company_name), 'ß') AND length(company_name)<=512
        )
        SELECT raw, replace(n, 'ß', 'ss')
        FROM ranked WHERE length(replace(n, 'ß', 'ss')) BETWEEN 4 AND 7
        ORDER BY sha256(raw) LIMIT 16",
    ).unwrap_or_else(|_| panic!("prepare bounded sample"))
     .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
     .unwrap_or_else(|_| panic!("read sample"))
     .collect::<duckdb::Result<_>>()
     .unwrap_or_else(|_| panic!("collect sample"));
    assert_eq!(cases.len(), 16);
    drop(conn);
    let query = cases
        .iter()
        .map(|(_, term)| term.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let start = Instant::now();
    let result = company_batch(path, &query);
    let elapsed_ms = start.elapsed().as_millis();
    for ((raw, _), &(_, slot)) in cases.iter().zip(&result.request.lines) {
        let summary = result.summary(slot);
        assert!(!summary.partial, "one or more sources were not checked");
        assert!(
            summary.hits.iter().all(|hit| hit.value != *raw),
            "expected spelling entered primary ranks"
        );
        let extra = summary
            .orthographic_spelling
            .expect("missing alternate spelling");
        assert!(extra.raw == raw, "different alternate spelling");
        assert!(
            matches!(extra.hit.origin, Some(Anchor::Native { .. })),
            "missing original identity"
        );
    }
    println!(
        "sharp_s_companies recovered=16 native_witnesses=16 primary_unchanged=true elapsed_ms={elapsed_ms}"
    );
}

#[test]
fn batch_parser_keeps_exact_values_and_physical_line_numbers() {
    let request = Request::parse("\n001\r\n  \n001\n1\n 001 \nA@x\na@x").unwrap();
    assert_eq!(request.entries, ["001", "1", " 001 ", "A@x", "a@x"]);
    assert_eq!(
        request.lines,
        [(2, 0), (4, 0), (5, 1), (6, 2), (7, 3), (8, 4)]
    );
    let projection = request.projection();
    assert!(projection.accepts(Phase::Exact, Role::Id));
    assert!(projection.accepts(Phase::Exact, Role::Email));
    assert!(!projection.accepts(Phase::Similar, Role::Person));
    assert!(
        !Request::parse("A")
            .unwrap()
            .projection()
            .accepts(Phase::Exact, Role::Email)
    );
    assert!(Request::parse(&"ü".repeat(256)).is_ok());
    assert!(Request::parse(&"ü".repeat(257)).is_err());
    assert!(Request::parse(&"same\n".repeat(500)).is_ok());
    assert!(Request::parse(&"same\n".repeat(501)).is_err());
    assert!(Request::parse(&"\n".repeat(MAX_DRAFT_CHARS + 1)).is_err());
    assert!(Request::parse(" \n\t").is_err());
}

#[test]
fn batch_sql_loaded_relation_binds_second_parameter() {
    let conn = Connection::open_in_memory().unwrap();
    let request = Request::parse("001\n1\na@x").unwrap();
    let values = Value::List(
        [" A@X ", "001", " A@X ", " A@X "]
            .into_iter()
            .map(|value| Value::Text(value.into()))
            .collect(),
    );
    let sql = exact_sql(
        "(SELECT unnest($2::VARCHAR[]) AS value,
                 generate_subscripts($2::VARCHAR[], 1)::BIGINT AS list_slot)",
        "value",
        Role::Email,
        Some("list_slot"),
        false,
    );
    let mut statement = conn.prepare(&sql).unwrap();
    let mut rows = statement.query([request.terms(), values]).unwrap();
    let mut locators = Vec::new();
    while let Some(row) = rows.next().unwrap() {
        assert_eq!(row.get::<_, i64>(0).unwrap(), 2);
        assert_eq!(row.get::<_, String>(1).unwrap(), "A@X");
        assert!(row.get::<_, Option<String>>(3).unwrap().is_none());
        locators.push(row.get::<_, i64>(2).unwrap());
    }
    locators.sort_unstable();
    assert_eq!(locators, [1, 3]);
}

#[test]
fn batch_native_exact_multiple_sources_and_field_scope() {
    let dir = tempfile::tempdir().unwrap();
    let a = create(
        dir.path(),
        "a.duckdb",
        "CREATE TABLE leads (id VARCHAR, lead_id VARCHAR, email VARCHAR, company_name VARCHAR);
         INSERT INTO leads VALUES ('001', '001', '  A@x  ', 'excluded'),
           ('1', 'other', 'who@x', NULL), ('Case', NULL, NULL, NULL), ('two', NULL, NULL, NULL),
           ('two', NULL, NULL, NULL), ('two', NULL, NULL, NULL), (' x ', NULL, NULL, NULL),
           ('q'' OR 1=1 --', NULL, NULL, NULL);",
    );
    let b = create(
        dir.path(),
        "b.duckdb",
        "CREATE TABLE leads (id VARCHAR);
         INSERT INTO leads VALUES ('Case'), ('001-other');",
    );
    let bytes = [fs::read(&a).unwrap(), fs::read(&b).unwrap()];
    let out = run(
        vec![a.clone(), b.clone()],
        "001\n001\n1\na@X\ncase\nCase\ntwo\n x \nx\nq' OR 1=1 --\nexcluded\nabsent",
        FieldScope::default(),
        &Control::default(),
    );
    assert_eq!(out.request.lines[0].1, out.request.lines[1].1);
    assert_eq!(out.lanes.len(), 2);
    assert_eq!(
        out.lanes[0].checked,
        BTreeSet::from([Role::Id, Role::Email])
    );
    assert_eq!(out.lanes[1].checked, BTreeSet::from([Role::Id]));
    for (slot, expected) in [
        Status::Found,
        Status::Found,
        Status::Found,
        Status::Missing,
        Status::Ambiguous,
        Status::Ambiguous,
        Status::Found,
        Status::Missing,
        Status::Found,
        Status::Missing,
        Status::Missing,
    ]
    .into_iter()
    .enumerate()
    {
        let summary = out.summary(slot);
        assert_eq!(summary.status, expected);
        assert!(!summary.partial);
        assert_eq!(
            summary.hits.len(),
            match expected {
                Status::Found => 1,
                Status::Ambiguous => 2,
                _ => 0,
            }
        );
    }
    let email = out.summary(2).hits[0];
    assert_eq!(email.value, "A@x");
    let Some(Anchor::Native { digest, .. }) = &email.origin else {
        panic!("Required native source anchor");
    };
    let expected_digest: String = open(&a)
        .unwrap()
        .query_row("SELECT sha256('  A@x  ')", [], |row| row.get(0))
        .unwrap();
    assert_eq!(digest, &expected_digest);

    let scoped = run(
        vec![a.clone(), b.clone()],
        "001\na@x",
        FieldScope {
            column: "email".into(),
            ..FieldScope::default()
        },
        &Control::default(),
    );
    assert_eq!(scoped.summary(0).status, Status::Unchecked);
    assert_eq!(scoped.summary(1).status, Status::Found);
    assert!(scoped.summary(1).partial);
    assert_eq!(fs::read(a).unwrap(), bytes[0]);
    assert_eq!(fs::read(b).unwrap(), bytes[1]);
}

#[test]
fn batch_native_does_not_merge_shadowed_rowids_without_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let db = create(
        dir.path(),
        "shadowed.duckdb",
        "CREATE TABLE leads (id VARCHAR, rowid BIGINT);
         INSERT INTO leads VALUES ('x', 4), ('x', 4);",
    );
    let out = run(vec![db], "x", FieldScope::default(), &Control::default());
    let summary = out.summary(0);
    assert_eq!(summary.status, Status::Ambiguous);
    assert_eq!(summary.hits.len(), 2);
    assert!(summary.hits.iter().all(|hit| hit.origin.is_none()));
}

#[test]
fn batch_native_rejects_replaced_sources_and_cancelled_coverage() {
    let dir = tempfile::tempdir().unwrap();
    let db = create(
        dir.path(),
        "a.duckdb",
        "CREATE TABLE leads AS SELECT 'x' AS id",
    );
    let replacement = create(
        dir.path(),
        "replacement.duckdb",
        "CREATE TABLE unrecognised AS SELECT 'x' AS unrelated",
    );
    let original = dir.path().join("original.duckdb");
    let control = Control::default();
    *control.after_native_scan.lock().unwrap() = Some(Box::new(move |path| {
        fs::rename(path, original).unwrap();
        fs::rename(replacement, path).unwrap();
    }));
    let replaced = run(vec![db.clone()], "x", FieldScope::default(), &control);
    assert_eq!(replaced.summary(0).status, Status::Unchecked);
    assert!(replaced.summary(0).hits.is_empty());
    assert!(
        replaced.lanes[0]
            .issues
            .iter()
            .any(|issue| issue.contains("changed"))
    );
    control.stop();
    let cancelled = run(vec![db], "x", FieldScope::default(), &control);
    assert_eq!(cancelled.summary(0).status, Status::Unchecked);
    assert!(
        cancelled.lanes[0]
            .issues
            .iter()
            .any(|issue| issue.contains("cancelled"))
    );
}

#[test]
#[ignore = "opt-in read-only benchmark; prints counts and timings only"]
fn benchmark_real_lead_batch() {
    let db = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap())
        .canonicalize()
        .unwrap();
    let conn = open(&db).unwrap();
    let sample = "SELECT CAST(id AS VARCHAR) FROM main.leads
                  WHERE id IS NOT NULL AND length(CAST(id AS VARCHAR)) BETWEEN 1 AND 256 LIMIT 32";
    let mut statement = conn.prepare(sample).unwrap();
    let mut rows = statement.query([]).unwrap();
    let mut inputs = BTreeSet::new();
    while let Some(row) = rows.next().unwrap() {
        let value: String = row.get(0).unwrap();
        if !value.trim().is_empty() && !value.contains(['\n', '\r']) {
            inputs.insert(value);
        }
    }
    assert!(inputs.len() >= 2, "Insufficient eligible real IDs");
    drop(rows);
    drop(statement);
    drop(conn);

    let request =
        Arc::new(Request::parse(&inputs.into_iter().collect::<Vec<_>>().join("\n")).unwrap());
    let fields = FieldScope {
        schema: "main".into(),
        table: "leads".into(),
        column: "id".into(),
        ..FieldScope::default()
    };
    let mappings = Mappings::default();
    let start = Instant::now();
    let mut preliminary = Vec::new();
    let mut first_preview_ms = None;
    let mut lanes = Vec::new();
    let search = ColumnSearch { request: &request, fuzzy: None };
    native_updates(vec![db.clone()], &search, &Control::default(), &fields, &mappings,
        |update| match update {
            NativeUpdate::Table(lane) => {
                preliminary = preview(&request, &[], Some(lane));
                first_preview_ms = Some(start.elapsed().as_millis());
            }
            NativeUpdate::Complete(lane) => lanes.push(lane),
        });
    let elapsed_batch = start.elapsed();
    let out = ResultSet { request, lanes };
    assert_eq!(preliminary.len(), out.request.entries.len().min(12));
    for row in &preliminary {
        let slot = out.request.lines[row.line - 1].1;
        assert_eq!(row.value, super::super::display_value(&out.summary(slot).hits[0].value));
    }
    println!("lead_id_preview rows={} first_preview_ms={}", preliminary.len(), first_preview_ms.unwrap());
    assert_eq!(out.lanes.len(), 1);
    assert!(!out.lanes[0].partial, "Batch coverage incomplete");
    assert_eq!(out.lanes[0].tables, 1);
    assert_eq!(out.lanes[0].checked, BTreeSet::from([Role::Id]));

    let start = Instant::now();
    let conn = open(&db).unwrap();
    let tables = inventory(
        &conn,
        &out.request.projection(),
        Phase::Exact,
        &fields,
        &db,
        &mappings,
    )
    .unwrap();
    assert_eq!(tables.len(), 1);
    let columns = &tables.values().next().unwrap().columns;
    assert_eq!(columns.as_slice(), [("id".into(), Role::Id)]);
    let mut single = conn
        .prepare(
            "SELECT left(CAST(id AS VARCHAR), 256), rowid, sha256(CAST(id AS VARCHAR))
         FROM main.leads WHERE encode(CAST(id AS VARCHAR)) = encode($1::VARCHAR) LIMIT 2",
        )
        .unwrap();
    let mut counts = Vec::new();
    for term in &out.request.entries {
        let mut rows = single.query([term]).unwrap();
        let mut count = 0;
        while let Some(row) = rows.next().unwrap() {
            let _: (String, i64, String) = (
                row.get(0).unwrap(),
                row.get(1).unwrap(),
                row.get(2).unwrap(),
            );
            count += 1;
        }
        counts.push(count);
    }
    let elapsed_single = start.elapsed();
    for (slot, count) in counts.into_iter().enumerate() {
        let summary = out.summary(slot);
        assert!(!summary.partial);
        assert_eq!(summary.hits.len(), count);
        assert_eq!(
            summary.status,
            match count {
                0 => Status::Missing,
                1 => Status::Found,
                _ => Status::Ambiguous,
            }
        );
    }
    println!(
        "entries={} sources=1 columns=1 batch_ms={} single_ms={}",
        out.request.entries.len(),
        elapsed_batch.as_millis(),
        elapsed_single.as_millis(),
    );
}

#[test]
fn batch_native_does_not_infer_multiple_rows_from_unlocated_fields() {
    let dir = tempfile::tempdir().unwrap();
    let db = create(
        dir.path(),
        "shadowed_fields.duckdb",
        "CREATE TABLE leads(rowid BIGINT, id VARCHAR, lead_id VARCHAR, record_id VARCHAR);
         INSERT INTO leads VALUES (1, 'same', 'same', 'same'), (2, NULL, NULL, 'same');",
    );
    let with_scope = |column| FieldScope {
        column,
        ..Default::default()
    };
    let both = run(
        vec![db.clone()],
        "same",
        FieldScope::default(),
        &Control::default(),
    );
    let found = both.summary(0);
    assert_eq!(
        found.status,
        Status::Ambiguous,
        "two different rows occur in the late record_id field"
    );
    assert!(
        found
            .hits
            .iter()
            .all(|h| h.column == "record_id" && h.origin.is_none())
    );

    let separate = create(
        dir.path(),
        "same_row.duckdb",
        "CREATE TABLE leads(rowid BIGINT, id VARCHAR, lead_id VARCHAR);
         INSERT INTO leads VALUES (1, 'same', 'same');",
    );
    let check = run(
        vec![separate.clone()],
        "same",
        FieldScope::default(),
        &Control::default(),
    );
    let found = check.summary(0);
    assert_eq!(found.status, Status::Unresolved);
    assert_eq!(found.hits.len(), 2);
    let single_field = run(
        vec![separate],
        "same",
        with_scope("lead_id".into()),
        &Control::default(),
    );
    assert_eq!(single_field.summary(0).status, Status::Found);
}

#[test]
fn comma_person_names_keep_batch_witnesses_across_native_tables() {
    let dir = tempfile::tempdir().unwrap();
    let db = create(dir.path(), "names.duckdb", "
        CREATE TABLE contacts(id VARCHAR, person_name VARCHAR);
        INSERT INTO contacts VALUES ('Schmidt, Anna', 'Anna Schmidt');
        CREATE TABLE imports(person_name VARCHAR);
        INSERT INTO imports VALUES ('Schmidt, Anna');");
    for mode in [Mode::Mixed, Mode::Person] {
        let request = Arc::new(Request::in_mode("Schmidt, Anna\nAnna Schmidt\nSchmdt, Anna", mode).unwrap());
        let plan = request.build_fuzzy(None).unwrap();
        let lanes = native_planned(
            vec![db.clone()],
            &ColumnSearch { request: &request, fuzzy: plan.as_ref() },
            &Control::default(), &FieldScope::default(), &Mappings::default(),
        );
        let out = ResultSet { request, lanes };
        for (slot, distance) in [(0, 0), (1, 0), (2, 1)] {
            let summary = out.summary(slot);
            assert!(!summary.partial);
            let names = if mode == Mode::Mixed && slot == 0 {
                assert_eq!(summary.hits[0].role, Role::Id);
                &summary.suggestions
            } else {
                &summary.hits
            };
            for (table, raw) in [("contacts", "Anna Schmidt"), ("imports", "Schmidt, Anna")] {
                let item = names.iter().find(|h| h.role == Role::Person && h.value == raw).unwrap();
                assert_eq!(item.table, format!(r#""main"."{table}""#));
                assert_eq!(item.distance, distance);
                let Some(Anchor::Native { digest, .. }) = &item.origin else { panic!("Missing native record") };
                let expected: String = open(&db).unwrap().query_row("SELECT sha256(?)", [raw], |r| r.get(0)).unwrap();
                assert_eq!(digest, &expected);
            }
        }
    }
}

#[test]
fn nested_people_batch_checks_typed_fields_and_counts_physical_records() {
    let dir = tempfile::tempdir().unwrap();
    let db = create(
        dir.path(),
        "structured_people.duckdb",
        "CREATE TABLE leads(person_name VARCHAR, raw_data STRUCT(ceo_name VARCHAR),
                            legal_info STRUCT(gf VARCHAR), company_name VARCHAR, city VARCHAR,
                            email VARCHAR, lead_id VARCHAR);
         INSERT INTO leads VALUES
           ('Martha Adler', {'ceo_name': 'Martha Adler'}, {'gf': 'Martha Adler'},
            'Adler GmbH', 'Bonn', 'unused@example.invalid', 'x1'),
           (NULL, {'ceo_name': 'Sebastian Werner'}, NULL, 'West GmbH', 'Essen', NULL, NULL),
           (NULL, NULL, {'gf': 'Sebastian Werner'}, 'Ost GmbH', 'Berlin', NULL, NULL),
           (NULL, NULL, {'gf': 'Cornelia Bauer'}, 'Bauer GmbH', NULL, NULL, NULL);
         CREATE TABLE wrong_type(raw_data STRUCT(ceo_name INTEGER));
         INSERT INTO wrong_type VALUES ({'ceo_name': 12345});
         CREATE TABLE shadowed(rowid BIGINT, legal_info STRUCT(gf VARCHAR));
         INSERT INTO shadowed VALUES (42, {'gf': 'Cornelia Bauer'});
         CREATE VIEW duplicate AS SELECT * FROM leads;",
    );
    let run_person = |scope: FieldScope, mappings: &Mappings| {
        let request = Arc::new(
            Request::in_mode(
                "Marhta Adler\nSebatsian Werner\nCronelia Bauer",
                Mode::Person,
            )
            .unwrap(),
        );
        let plan = fuzzy_batch::Plan::build(&request.entries).unwrap();
        let lanes = native_planned(
            vec![db.clone()],
            &ColumnSearch {
                request: &request,
                fuzzy: Some(&plan),
            },
            &Control::default(),
            &scope,
            mappings,
        );
        ResultSet { request, lanes }
    };
    let default = Mappings::default();
    let out = run_person(FieldScope::default(), &default);
    assert_eq!(out.lanes[0].tables, 1);
    assert!(!out.lanes[0].partial);
    assert_eq!(out.summary(0).status, Status::Found);
    assert_eq!(out.summary(1).status, Status::Ambiguous);
    assert_eq!(
        out.summary(1)
            .hits
            .iter()
            .filter_map(|hit| native_row(hit))
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([1, 2])
    );
    let matches = out.summary(1);
    for hit in matches.hits {
        let (company, city) = match native_row(hit) {
            Some(1) => ("West GmbH", "Essen"),
            Some(2) => ("Ost GmbH", "Berlin"),
            _ => panic!("Unexpected context source row"),
        };
        assert_eq!(
            hit.context.company,
            Some(("company_name".into(), company.into()))
        );
        assert_eq!(hit.context.city, Some(("city".into(), city.into())));
        assert!(hit.context.emails.is_empty() && hit.context.scoped_ids.is_empty());
    }
    let clear = out.summary(0);
    assert_eq!(
        clear.hits[0]
            .context
            .city
            .as_ref()
            .map(|(_, city)| city.as_str()),
        Some("Bonn")
    );
    assert!(clear.hits[0].context.emails.is_empty());
    let single = out.summary(2);
    assert_eq!(single.status, Status::Found);
    assert_eq!(single.hits[0].column, "legal_info.gf");
    assert_eq!(single.hits[0].distance, 1);
    assert!(single.hits[0].context.city.is_none());
    assert_eq!(
        single.hits[0].context.company,
        Some(("company_name".into(), "Bauer GmbH".into()))
    );
    let Some(Anchor::NestedNative {
        field,
        rowid,
        digest,
        version,
    }) = single.hits[0].origin.clone()
    else {
        panic!("Expected nested field evidence");
    };
    assert_eq!(rowid, 3);
    field
        .clone()
        .open(
            db.clone(),
            single.hits[0].table.clone(),
            rowid,
            digest,
            version.clone(),
        )
        .unwrap();
    assert!(
        field
            .open(
                db.clone(),
                single.hits[0].table.clone(),
                rowid,
                "wrong".into(),
                version
            )
            .is_err()
    );
    let by_leaf = FieldScope {
        column: "raw_data.ceo_name".into(),
        ..FieldScope::default()
    };
    let narrowed = run_person(by_leaf.clone(), &default);
    assert_eq!(narrowed.summary(0).hits[0].column, "raw_data.ceo_name");
    assert_eq!(narrowed.summary(1).status, Status::Found);
    assert_eq!(narrowed.summary(2).status, Status::Missing);
    let mut editor = mapping::Editor::at(Some(dir.path().join("mappings.json")));
    editor
        .save_test_native(
            mapping::TableKey::native(&db, "main", "leads"),
            BTreeMap::from([("raw_data".into(), mapping::Rule::Ignore)]),
        )
        .unwrap();
    assert_eq!(
        run_person(by_leaf, &editor.mappings).summary(0).status,
        Status::Unchecked
    );
    for mode in [Mode::Company, Mode::Exact] {
        let request = Arc::new(Request::in_mode("Cornelia Bauer", mode).unwrap());
        let plan =
            (mode == Mode::Company).then(|| fuzzy_batch::Plan::build(&request.entries).unwrap());
        let lanes = native_planned(
            vec![db.clone()],
            &ColumnSearch {
                request: &request,
                fuzzy: plan.as_ref(),
            },
            &Control::default(),
            &FieldScope::default(),
            &default,
        );
        let non_person = ResultSet { request, lanes };
        assert!(non_person.summary(0).hits.is_empty());
    }
    // A replacement after search completion must not pass the display gate.
    assert!(verified_name_context(single.hits[0]).is_some());
    let saved = dir.path().join("previous.duckdb");
    fs::rename(&db, &saved).unwrap();
    create(
        dir.path(),
        "structured_people.duckdb",
        "CREATE TABLE replacement(i INTEGER)",
    );
    assert!(verified_name_context(single.hits[0]).is_none());
}

#[test]
#[ignore = "opt-in read-only benchmark; prints aggregate timings and ranks only"]
fn benchmark_real_nested_lead_people_batch() {
    let path = PathBuf::from(
        std::env::var_os("DBMASTER_BENCH_DUCKDB").expect("benchmark source not configured"),
    );
    let conn = open(&path).unwrap_or_else(|_| panic!("read-only benchmark connection"));
    // Every eligible spelling repeats in this source. For each spelling,
    // the smallest physical rowid independently identifies its first witness.
    let mut statement = conn
        .prepare(
            "SELECT min(rowid), raw_data.ceo_name FROM main.leads
         WHERE regexp_full_match(raw_data.ceo_name, '[A-Za-z]{4,16} [A-Za-z]{4,16}')
         GROUP BY raw_data.ceo_name ORDER BY min(rowid) LIMIT 24",
        )
        .unwrap_or_else(|_| panic!("benchmark schema"));
    let seeds = statement
        .query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap_or_else(|_| panic!("benchmark sampling"))
        .collect::<duckdb::Result<Vec<_>>>()
        .unwrap_or_else(|_| panic!("benchmark sample rows"));
    assert_eq!(seeds.len(), 24);
    drop(statement);
    drop(conn);
    let mut names = Vec::new();
    for (_, name) in &seeds {
        let mut chars: Vec<_> = name.chars().collect();
        let at = chars
            .windows(2)
            .position(|pair| {
                pair[0].is_ascii_alphabetic()
                    && pair[1].is_ascii_alphabetic()
                    && !pair[0].eq_ignore_ascii_case(&pair[1])
            })
            .expect("benchmark name without adjacent letters");
        chars.swap(at, at + 1);
        names.push(chars.into_iter().collect::<String>());
    }
    let request = Arc::new(
        Request::in_mode(&names.join("\n"), Mode::Person)
            .unwrap_or_else(|_| panic!("benchmark request could not be built")),
    );
    assert_eq!(request.entries.len(), seeds.len());
    let fields = FieldScope {
        schema: "main".into(),
        table: "leads".into(),
        column: "raw_data.ceo_name".into(),
        ..Default::default()
    };
    let start = Instant::now();
    let plan = fuzzy_batch::Plan::build(&request.entries)
        .unwrap_or_else(|_| panic!("benchmark plan could not be built"));
    let lanes = native_planned(
        vec![path],
        &ColumnSearch {
            request: &request,
            fuzzy: Some(&plan),
        },
        &Control::default(),
        &fields,
        &Mappings::default(),
    );
    let elapsed = start.elapsed().as_millis();
    let out = ResultSet { request, lanes };
    assert_eq!(out.lanes[0].tables, 1);
    let mut counts = [0; 3];
    for (slot, (rowid, _)) in seeds.iter().enumerate() {
        let summary = out.summary(slot);
        assert!(!summary.partial);
        let rank = summary.hits.iter().position(|hit| {
            matches!(hit.origin, Some(Anchor::NestedNative { rowid: locator, .. }) if locator == *rowid)
        });
        counts[rank.unwrap_or(2).min(2)] += 1;
    }
    println!(
        "nested_batch n=24 rank1={} rank2={} outside={} batch_ms={elapsed}",
        counts[0], counts[1], counts[2]
    );
    assert!(
        counts[0] + counts[1] >= 22,
        "Expected at least 22 observed original rows"
    );
}

#[test]
#[ignore = "opt-in read-only international name benchmark; aggregate output only"]
fn benchmark_real_international_name_rank_oracle() {
    let path = PathBuf::from(
        std::env::var_os("DBMASTER_BENCH_DUCKDB").expect("benchmark source not configured"),
    );
    // Set the no-spill directory before locking external access. The
    // normal search opener locks it immediately, which forbids this SET.
    let config = duckdb::Config::default()
        .access_mode(duckdb::AccessMode::ReadOnly)
        .unwrap_or_else(|_| panic!("read-only benchmark configuration"));
    let conn = Connection::open_with_flags(&path, config)
        .unwrap_or_else(|_| panic!("read-only benchmark connection"));
    let setup = Instant::now();
    conn.execute_batch(
        r"SET threads=2; SET memory_limit='192MB'; SET temp_directory='';
           SET enable_external_access=false;
           CREATE TEMP TABLE bench_names AS
           SELECT raw, trim(regexp_replace(lower(strip_accents(raw)), '[^\p{L}\p{N}]+', ' ', 'g')) AS norm,
                  min(rowid,2) AS locs, count(*) AS observations
           FROM (SELECT raw_data.ceo_name AS raw, rowid FROM main.leads)
           WHERE raw IS NOT NULL AND length(raw) <= 512 GROUP BY raw",
    )
    .unwrap_or_else(|_| panic!("could not prepare exhaustive benchmark dictionary"));
    let (observations, spellings): (i64, i64) = conn
        .query_row(
            "SELECT sum(observations)::BIGINT, count(*) FROM bench_names",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap_or_else(|_| panic!("could not count eligible benchmark names"));
    println!(
        "oracle_setup_ms={} eligible_rows={observations} spellings={spellings}",
        setup.elapsed().as_millis()
    );
    let mut oracle = conn
        .prepare(
            r"WITH input AS (
                SELECT generate_subscripts($1::VARCHAR[],1)::BIGINT AS slot,
                       unnest($1::VARCHAR[]) AS needle
              ), terms AS (
                SELECT *, CASE WHEN length(needle)<4 THEN 0 WHEN length(needle)<8 THEN 1
                               WHEN length(needle)<15 THEN 2 ELSE 3 END AS k FROM input
              ), distances AS (
                SELECT slot, k, raw, locs, damerau_levenshtein(needle,norm) AS dist
                FROM terms CROSS JOIN bench_names
              ), expanded AS (
                SELECT slot, raw, dist, unnest(locs) AS phys FROM distances WHERE dist <= k
              )
              , ranked AS (
                SELECT *, row_number() OVER (PARTITION BY slot ORDER BY dist,raw,phys) AS physical_rank,
                       dense_rank() OVER (PARTITION BY slot ORDER BY dist,raw) AS spelling_rank,
                       row_number() OVER (PARTITION BY slot,raw ORDER BY dist,phys) AS within_spelling
                FROM expanded
              )
              SELECT slot, phys, dist::UINTEGER, physical_rank > 2
              FROM ranked WHERE physical_rank <= 2 OR (spelling_rank=2 AND within_spelling=1)
              ORDER BY slot,physical_rank",
        )
        .unwrap_or_else(|_| panic!("could not prepare complete SQL rank oracle"));
    let fields = FieldScope {
        schema: "main".into(),
        table: "leads".into(),
        column: "raw_data.ceo_name".into(),
        ..Default::default()
    };
    for (cohort, predicate) in [
        ("accent", "lower(raw) <> lower(strip_accents(raw))"),
        ("punctuation", "regexp_matches(raw, '[-''’]')"),
    ] {
        let sql = format!(
            "SELECT locs[1], norm FROM bench_names WHERE length(norm) BETWEEN 8 AND 64
             AND {predicate} ORDER BY locs[1]"
        );
        let candidates = conn
            .prepare(&sql)
            .and_then(|mut s| {
                s.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
                    .collect::<duckdb::Result<Vec<_>>>()
            })
            .unwrap_or_else(|_| panic!("could not sample international names"));
        let selected = candidates
            .iter()
            .filter_map(|(id, norm)| {
                let mut letters: Vec<_> = norm.chars().collect();
                let at = letters.windows(2).position(|pair| {
                    pair[0] != pair[1] && pair.iter().all(|c| c.is_alphabetic())
                })?;
                letters.swap(at, at + 1);
                Some((*id, norm.as_str(), letters.into_iter().collect::<String>()))
            })
            .collect::<Vec<_>>();
        assert!(selected.len() >= 32, "insufficient benchmark coverage");
        for (variant, swap) in [("normalized", false), ("swap", true)] {
            let mut ranks = [0; 3];
            let mut app_us = 0;
            let mut sql_us = 0;
            let mut differences = 0;
            let mut reserve_differences = 0;
            let mut recovered = 0;
            for batch in selected.chunks(fuzzy_batch::MAX_TERMS) {
                let queries = batch
                    .iter()
                    .map(|(_, norm, typo)| if swap { typo.as_str() } else { *norm })
                    .collect::<Vec<_>>();
                let request = Arc::new(
                    Request::in_mode(&queries.join("\n"), Mode::Person)
                        .unwrap_or_else(|_| panic!("could not build international name batch")),
                );
                assert_eq!(request.lines.len(), batch.len());
                let start = Instant::now();
                let plan = fuzzy_batch::Plan::build(&request.entries)
                    .unwrap_or_else(|_| panic!("could not plan international name batch"));
                let lanes = native_planned(
                    vec![path.clone()],
                    &ColumnSearch {
                        request: &request,
                        fuzzy: Some(&plan),
                    },
                    &Control::default(),
                    &fields,
                    &Mappings::default(),
                );
                app_us += start.elapsed().as_micros();
                assert_eq!(lanes.len(), 1);
                assert_eq!(lanes[0].tables, 1);
                let out = ResultSet { request, lanes };

                let terms = Value::List(
                    out.request
                        .entries
                        .iter()
                        .cloned()
                        .map(Value::Text)
                        .collect(),
                );
                let start = Instant::now();
                let rows = oracle
                    .query_map([terms], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, u32>(2)?,
                            r.get::<_, bool>(3)?,
                        ))
                    })
                    .unwrap_or_else(|_| panic!("complete SQL rank query failed"));
                let mut expected = BTreeMap::<usize, Vec<(i64, u32)>>::new();
                let mut reserves = BTreeMap::new();
                for row in rows {
                    let (slot, id, dist, reserve) =
                        row.unwrap_or_else(|_| panic!("complete SQL rank result failed"));
                    let slot = (slot - 1) as usize;
                    if reserve {
                        assert!(reserves.insert(slot, (id, dist)).is_none());
                    } else {
                        expected.entry(slot).or_default().push((id, dist));
                    }
                }
                sql_us += start.elapsed().as_micros();
                for ((id, _, _), &(_, slot)) in batch.iter().zip(&out.request.lines) {
                    let summary = out.summary(slot);
                    assert!(!summary.partial);
                    let actual = summary
                        .hits
                        .iter()
                        .map(|hit| {
                            let Some(Anchor::NestedNative { rowid, .. }) = &hit.origin else {
                                panic!("benchmark hit lacks its verified physical witness");
                            };
                            (*rowid, hit.distance)
                        })
                        .collect::<Vec<_>>();
                    let reference = expected.get(&slot).map_or(&[][..], Vec::as_slice);
                    differences += usize::from(actual != reference);
                    let rank = actual.iter().position(|(row, _)| row == id);
                    ranks[rank.unwrap_or(2).min(2)] += 1;
                    let alternate = summary.alternative_spelling.map(|alt| {
                        let hit = alt.hit;
                        let Some(Anchor::NestedNative { rowid, .. }) = &hit.origin else {
                            panic!("benchmark alternative lacks its physical witness");
                        };
                        (*rowid, hit.distance)
                    });
                    reserve_differences += usize::from(alternate.as_ref() != reserves.get(&slot));
                    recovered +=
                        usize::from(rank.is_none() && alternate.is_some_and(|(row, _)| row == *id));
                }
            }
            println!(
                "international cohort={cohort} variant={variant} cases={} rank1={} rank2={} outside={} rank_differences={differences} reserve_differences={reserve_differences} recovered={recovered} app_us={app_us} sql_query_us={sql_us}",
                selected.len(),
                ranks[0],
                ranks[1],
                ranks[2],
            );
            assert_eq!(differences, 0, "optimized ranks differ from exhaustive SQL");
            assert_eq!(
                reserve_differences, 0,
                "alternative differs from exhaustive SQL"
            );
            if cohort == "punctuation" {
                assert!(
                    recovered >= 1,
                    "the known punctuation collision is still hidden"
                );
            }
        }
    }
}

#[test]
fn batch_preview_reranks_at_duckdb_table_boundaries_without_final_actions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("two sources.duckdb");
    let writer = Connection::open(&path).unwrap();
    writer.execute_batch(
        "CREATE TABLE a_people(person_name VARCHAR, email VARCHAR);
         INSERT INTO a_people VALUES ('Maria Schmid', 'person@example.invalid');
         CREATE TABLE z_people(person_name VARCHAR, email VARCHAR);
         INSERT INTO z_people VALUES ('Maria Schmidt', 'person@example.invalid');",
    ).unwrap();
    drop(writer);

    for (mode, draft, first, final_value) in [
        (Mode::Person, "Maria Schmidt\nnot found\nMaria Schmidt", "Maria Schmid", "Maria Schmidt"),
        (Mode::Exact, "person@example.invalid\nmissing@example.invalid", "person@example.invalid", "person@example.invalid"),
    ] {
        let request = Arc::new(Request::in_mode(draft, mode).unwrap());
        let plan = mode.role().map(|_| fuzzy_batch::Plan::build(&request.entries).unwrap());
        let search = ColumnSearch { request: &request, fuzzy: plan.as_ref() };
        let mut displayed = Vec::new();
        let mut final_lanes = Vec::new();
        native_updates(vec![path.clone()], &search, &Control::default(), &FieldScope::default(),
            &Mappings::default(), |event| match event {
                NativeUpdate::Table(lane) => displayed.push(preview(&request, &[], Some(lane))),
                NativeUpdate::Complete(lane) => final_lanes.push(lane),
            });
        assert_eq!(displayed.len(), 2);
        for rows in &displayed {
            assert_eq!(rows.len(), 1, "no missing or duplicate input entries in the preview");
            assert_eq!(rows[0].line, 1);
            assert_eq!(rows[0].source, "two sources.duckdb");
        }
        assert!(displayed[0][0].table.contains("a_people"));
        assert_eq!(displayed[0][0].value, first);
        assert_eq!(displayed[1][0].value, final_value);
        if mode == Mode::Person {
            assert!(displayed[1][0].table.contains("z_people"));
        }
        let final_result = ResultSet { request, lanes: final_lanes };
        assert_eq!(final_result.summary(0).hits[0].value, final_value);
        assert_eq!(final_result.summary(0).status, Status::Ambiguous);
        assert_eq!(final_result.summary(1).status, Status::Missing);
    }
}

#[test]
fn company_batch_does_not_share_alias_expansion_with_rejected_url_input() {
    let dir = tempfile::tempdir().unwrap();
    let path = create(dir.path(), "normalisation.duckdb",
        "CREATE TABLE companies(company_name VARCHAR);
         INSERT INTO companies VALUES ('Pharos Industrial Group'), ('http zed'), ('http zet');");
    let request = Arc::new(Request::in_mode("http zed\nhttp://zed", Mode::Company).unwrap());
    // These inputs have the same DuckDB needle, but the Book refuses URLs.
    let book = super::super::aliases::Book::test_groups(&[("Pharos Industrial Group", &["http zed"])]);
    let plan = fuzzy_batch::Plan::with_company_aliases(&request.entries, Some(&book)).unwrap();
    let result = ResultSet {
        lanes: native_planned(
            vec![path], &ColumnSearch { request: &request, fuzzy: Some(&plan) }, &Control::default(),
            &FieldScope::default(), &Mappings::default(),
        ),
        request,
    };
    let allowed = result.summary(0);
    assert_eq!(allowed.hits[0].value, "http zed");
    assert!(allowed.hits[1].alias_match && allowed.hits[1].value == "Pharos Industrial Group");
    let refused = result.summary(1);
    assert_eq!(refused.hits[0].value, "http zed");
    assert!(refused.hits.iter().all(|hit| !hit.alias_match));
}

#[test]
#[ignore = "read-only real-data benchmark with in-memory synthetic alias mappings"]
fn benchmark_real_company_batch_explicit_aliases() {
    let path = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap());
    let conn = open(&path).unwrap();
    let mut stmt = conn.prepare(
        "SELECT DISTINCT trim(company_name) AS name FROM main.leads
         WHERE company_name IS NOT NULL AND length(trim(company_name)) BETWEEN 14 AND 55
           AND regexp_full_match(trim(company_name), '[A-Za-z0-9 ]+')
         ORDER BY name LIMIT 32"
    ).unwrap();
    let names = stmt.query_map([], |r| r.get::<_, String>(0)).unwrap()
        .collect::<duckdb::Result<Vec<_>>>().unwrap();
    let mut keys = BTreeSet::new();
    let names: Vec<_> = names.into_iter()
        .filter(|name| keys.insert(name.split_whitespace().map(str::to_ascii_lowercase).collect::<Vec<_>>().join(" ")))
        .take(8).collect();
    drop(stmt);
    drop(conn);
    assert_eq!(names.len(), 8);
    let terms: Vec<_> = (0..8).map(|i| format!("Qzx dbmaster alias holdout {i}")).collect();
    let pairs: Vec<_> = terms.iter().map(|term| [term.as_str()]).collect();
    let groups: Vec<_> = names.iter().zip(&pairs).map(|(name, pair)| (name.as_str(), pair.as_slice())).collect();
    let book = super::super::aliases::Book::test_groups(&groups);
    let request = Arc::new(Request::in_mode(&terms.join("\n"), Mode::Company).unwrap());
    let plan = fuzzy_batch::Plan::with_company_aliases(&request.entries, Some(&book)).unwrap();
    let fields = FieldScope { schema: "main".into(), table: "leads".into(), column: "company_name".into(), ..FieldScope::default() };
    let start = Instant::now();
    let result = ResultSet {
        lanes: native_planned(vec![path],
            &ColumnSearch { request: &request, fuzzy: Some(&plan) }, &Control::default(),
            &fields, &Mappings::default()),
        request,
    };
    for (slot, expected) in names.iter().enumerate() {
        let summary = result.summary(slot);
        assert!(!summary.partial);
        let hit = summary.hits.first().expect("expected an alias witness");
        assert!(hit.alias_match && hit.value.trim().eq_ignore_ascii_case(expected));
        assert!(matches!(hit.origin, Some(Anchor::Native { .. })));
    }
    println!("explicit_company_aliases inputs=8 verified_origins=8 elapsed_ms={}", start.elapsed().as_millis());
}

#[test]
fn exact_batch_keeps_email_first_after_id_lanes_saturate_and_preserves_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let early = create(dir.path(), "a-import.duckdb",
        "CREATE TABLE history(id VARCHAR);
         INSERT INTO history VALUES ('overlap@example.org'), ('plain-123'), ('overlap@example.org');
         CREATE TABLE shadowed(id VARCHAR, email VARCHAR, rowid BIGINT);
         INSERT INTO shadowed VALUES ('shadow@example.org', NULL, 0), ('shadow@example.org', NULL, 0),
                                     (NULL, 'shadow@example.org', 0);");
    let later = create(dir.path(), "z-directory.duckdb",
        "CREATE TABLE contacts(contact_id VARCHAR, email VARCHAR);
         INSERT INTO contacts VALUES ('overlap@example.org', 'OVERLAP@example.org'),
                                     ('solo@example.org', 'solo@EXAMPLE.ORG'),
                                     ('case@example.org', 'CASE@example.org');");
    for paths in [vec![early.clone(), later.clone()], vec![later.clone(), early.clone()]] {
        let out = run(paths, "overlap@example.org\nsolo@example.org\nshadow@example.org\nplain-123\ncase@example.org",
            FieldScope::default(), &Control::default());
        let overlap = out.summary(0);
        assert!(!overlap.partial);
        assert_eq!(overlap.status, Status::Ambiguous);
        assert_eq!(overlap.hits.len(), 2);
        assert_eq!(overlap.hits[0].role, Role::Email);
        assert_eq!(overlap.hits[0].path, later);
        assert_eq!(overlap.hits[1].role, Role::Id);
        assert_eq!(overlap.hits[1].path, early);
        assert!(super::super::contact::Offer::batch(&out, 0).is_none());
        let solo = out.summary(1);
        assert_eq!(solo.status, Status::Found);
        assert_eq!(solo.hits.len(), 1);
        assert_eq!(solo.hits[0].role, Role::Email);
        assert!(super::super::contact::Offer::batch(&out, 1).is_some());
        let shadow = out.summary(2);
        assert_eq!(shadow.status, Status::Ambiguous);
        assert_eq!(shadow.hits.len(), 3);
        assert_eq!(shadow.hits[0].role, Role::Email);
        assert!(shadow.hits.iter().all(|hit| hit.origin.is_none()));
        assert!(distinct_records(shadow.hits[1], shadow.hits[2]));
        assert!(super::super::contact::Offer::batch(&out, 2).is_none());
        assert_eq!(out.summary(3).hits[0].role, Role::Id);
        assert_eq!(out.summary(4).hits[0].role, Role::Email);
        // Lookup ignores case, but contacting it still requires the exact local part.
        assert!(super::super::contact::Offer::batch(&out, 4).is_none());
        let sample = preview(&out.request, &out.lanes, None);
        assert_eq!(sample[0].value, "OVERLAP@example.org");
        assert!(sample[0].reason_en.contains("Exact email"));
        let report = super::super::review::for_batch(&out, super::super::review::Privacy::Redacted).unwrap();
        let col = report.columns.iter().position(|c| c.name == "reason").unwrap();
        assert_eq!(report.rows[1][col], dbmaster::data::CellValue::String("exact_email".into()));
        assert_eq!(report.rows[2][col], dbmaster::data::CellValue::String("exact_id".into()));
    }
}

#[test]
fn exact_batch_replaces_an_earlier_id_witness_for_the_same_open_row() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source.csv");
    fs::write(&path, "id,email\nknown@example.org,KNOWN@example.org\n").unwrap();
    let request = Arc::new(Request::parse("known@example.org").unwrap());
    let mut lane = Lane::new(SourceKey::Loaded(9), "Open leads".into());
    lane.checked.extend([Role::Id, Role::Email]);
    lane.tables = 1;
    let hit = |role, col: &str, value: &str| Hit {
        path: path.clone(), table: "Open leads".into(), column: col.into(),
        value: value.into(), role, distance: 0, quality: 10_000, alias_match: false,
        tab: Some(9), scan_row: Some(0), origin: None, context: RowContext::default(),
        namespace: None, rule_mask: 0,
    };
    lane.add(0, hit(Role::Id, "id", "known@example.org"));
    lane.add(0, hit(Role::Email, "email", "KNOWN@example.org"));
    let out = ResultSet { request, lanes: vec![lane] };
    let summary = out.summary(0);
    assert_eq!(summary.status, Status::Found);
    assert_eq!(summary.hits.len(), 1);
    assert_eq!(summary.hits[0].role, Role::Email);
    assert_eq!(summary.hits[0].column, "email");
}

#[test]
#[ignore = "read-only real-data benchmark with a temporary duplicate-ID comparison source"]
fn benchmark_real_exact_email_before_another_sources_id() {
    let path = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap()).canonicalize().unwrap();
    let conn = open(&path).unwrap();
    let emails: Vec<String> = conn.prepare(
        "SELECT DISTINCT lower(trim(email)) AS address FROM main.leads
         WHERE rowid BETWEEN 0 AND 8191
           AND email IS NOT NULL AND length(trim(email)) BETWEEN 8 AND 180
           AND regexp_full_match(trim(email), '[^@[:space:]]+@[^@[:space:]]+')
         ORDER BY sha256(address), encode(address) LIMIT 16"
    ).unwrap().query_map([], |r| r.get(0)).unwrap()
        .collect::<duckdb::Result<_>>().unwrap();
    let ids: Vec<String> = conn.prepare(
        "SELECT DISTINCT CAST(id AS VARCHAR) AS identifier FROM main.leads
         WHERE rowid BETWEEN 0 AND 8191
           AND id IS NOT NULL AND length(CAST(id AS VARCHAR)) BETWEEN 1 AND 120
           AND length(trim(CAST(id AS VARCHAR))) > 0
           AND NOT contains(CAST(id AS VARCHAR), '@')
           AND NOT regexp_matches(CAST(id AS VARCHAR), '[[:cntrl:]]')
         ORDER BY sha256(identifier), encode(identifier) LIMIT 16"
    ).unwrap().query_map([], |r| r.get(0)).unwrap()
        .collect::<duckdb::Result<_>>().unwrap();
    drop(conn);
    assert_eq!((emails.len(), ids.len()), (16, 16));
    let temp = tempfile::tempdir().unwrap();
    let peer = create(temp.path(), "a-oracle.duckdb", "CREATE TABLE leads(id VARCHAR)");
    let writer = Connection::open(&peer).unwrap();
    for term in &emails {
        writer.execute("INSERT INTO leads VALUES (?), (?)", [term, term]).unwrap();
    }
    drop(writer);
    let list = emails.iter().chain(&ids).cloned().collect::<Vec<_>>().join("\n");
    let start = Instant::now();
    let scope = FieldScope { schema: "main".into(), table: "leads".into(), ..FieldScope::default() };
    let out = run(vec![peer, path.clone()], &list, scope, &Control::default());
    let elapsed = start.elapsed().as_millis();
    for slot in 0..emails.len() {
        let summary = out.summary(slot);
        assert!(!summary.partial);
        assert_eq!(summary.status, Status::Ambiguous);
        assert_eq!(summary.hits[0].path, path);
        assert_eq!(summary.hits[0].role, Role::Email);
        assert!(matches!(summary.hits[0].origin, Some(Anchor::Native { .. })));
        assert!(super::super::contact::Offer::batch(&out, slot).is_none());
    }
    for slot in emails.len()..out.request.entries.len() {
        let summary = out.summary(slot);
        assert!(!summary.partial);
        assert_eq!(summary.hits[0].path, path);
        assert_eq!(summary.hits[0].role, Role::Id);
        assert!(matches!(summary.hits[0].origin, Some(Anchor::Native { .. })));
    }
    println!("exact_email_priority emails=16 ids=16 sources=2 preserved_ambiguities=16 elapsed_ms={elapsed}");
}

#[test]
#[ignore = "read-only mixed-list benchmark against the real DuckDB lead source"]
fn benchmark_real_mixed_email_id_company_and_person() {
    benchmark_mixed_duckdb(false, false, false);
}

#[test]
#[ignore = "opt-in read-only benchmark; prints counts and timings only"]
fn benchmark_real_direct_duckdb_leads() {
    benchmark_mixed_duckdb(true, false, false);
}

#[test]
#[ignore = "opt-in read-only benchmark; prints counts and timings only"]
fn benchmark_real_duckdb_range_list() {
    benchmark_mixed_duckdb(true, true, false);
}

#[test]
#[ignore = "read-only holdout across both real tables; counts, evidence and timings only"]
fn benchmark_real_duckdb_mixed_across_leads_and_categories() {
    benchmark_mixed_duckdb(true, true, true);
}

fn benchmark_mixed_duckdb(direct: bool, range_list: bool, cross_table: bool) {
    use std::time::Duration;
    let path = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap()).canonicalize().unwrap();
    let conn = open(&path).unwrap();
    let one = |sql: &str| conn.query_row(sql, [], |row| row.get::<_, String>(0)).unwrap();
    let email = one(
        "SELECT lower(trim(email)) AS v FROM main.leads WHERE rowid BETWEEN 0 AND 8191
         AND regexp_full_match(trim(email), '[^@[:space:]]+@[^@[:space:]]+')
         AND length(trim(email)) BETWEEN 8 AND 180 ORDER BY sha256(v), encode(v) LIMIT 1",
    );
    let id = if cross_table {
        one("WITH seed AS (
               SELECT id FROM main.leads WHERE rowid BETWEEN 0 AND 8191
                 AND regexp_full_match(id, '[A-Za-z0-9:_-]+')
             )
             SELECT k.id FROM main.lead_kategorien k JOIN seed s ON k.id=s.id
             GROUP BY k.id HAVING count(*)=1 ORDER BY sha256(k.id), encode(k.id) LIMIT 1")
    } else {
        one("SELECT id AS v FROM main.leads WHERE rowid BETWEEN 0 AND 8191
             AND regexp_full_match(id, '[A-Za-z0-9:_-]+') AND NOT contains(id, '@')
             ORDER BY sha256(v), encode(v) LIMIT 1")
    };
    let exact_oracle = if cross_table {
        let mut stmt = conn.prepare(
            "SELECT 'leads', rowid FROM main.leads WHERE encode(id)=encode(?)
             UNION ALL
             SELECT 'lead_kategorien', rowid FROM main.lead_kategorien WHERE encode(id)=encode(?)",
        ).expect("prepare independent cross-table exact oracle");
        let all: Vec<(String, i64)> = stmt.query_map([&id, &id], |r| Ok((r.get(0)?, r.get(1)?)))
            .expect("query independent cross-table exact oracle")
            .collect::<duckdb::Result<_>>().expect("read cross-table row identifiers");
        assert_eq!(all.len(), 2, "benchmark requires exactly one witness per table");
        Some(all.into_iter().map(|(table, row)| (format!(r#""main"."{table}""#), row)).collect::<BTreeSet<_>>())
    } else {
        None
    };
    let company = one(
        "SELECT trim(company_name) AS v FROM main.leads WHERE rowid BETWEEN 0 AND 8191
         AND regexp_full_match(trim(company_name), '[A-Za-z]+( [A-Za-z]+){2,4}')
         AND length(trim(company_name)) BETWEEN 15 AND 45
         ORDER BY sha256(v), encode(v) LIMIT 1",
    );
    let person = one(
        "SELECT trim(raw_data.ceo_name) AS v FROM main.leads WHERE rowid BETWEEN 0 AND 65535
         AND regexp_full_match(trim(raw_data.ceo_name), '[A-Za-z]+( [A-Za-z]+){2,4}')
         AND length(trim(raw_data.ceo_name)) BETWEEN 15 AND 45
         ORDER BY sha256(v), encode(v) LIMIT 1",
    );
    drop(conn);

    let person_query = if cross_table {
        let (given, family) = person.rsplit_once(' ').expect("benchmark needs a multi-word name");
        format!("{family}q, {given}")
    } else {
        format!("{person}q")
    };
    let draft = format!("{email}\n{id}\n{company}q\n{person_query}");
    let request = Arc::new(Request::in_mode(&draft, Mode::Mixed).unwrap());
    let control = Control::default();
    let mut scope = FieldScope {
        schema: "main".into(),
        table: if cross_table { String::new() } else { "leads".into() },
        ..FieldScope::default()
    };
    let plan = request.build_fuzzy(None).unwrap();
    let start = Instant::now();
    let out = if direct {
        use super::super::{NativeInputs, RangePick, lead_sources};
        let ctx = egui::Context::default();
        let mut app = crate::app::state::OctaApp::new(
            vec![], Default::default(), dbmaster::ui::settings::IconVariant::Rose,
        );
        app.open_lead_batch(&ctx);
        app.multi_search.lead.add_direct_files(vec![path.clone()]);
        let (sources, _, native_aliases) = lead_sources(&app);
        assert!(sources.contains_key(&SourceKey::Native(path.clone())));
        let input = NativeInputs { paths: vec![path.clone()], native_aliases };
        if range_list {
            let mut split = input.clone().split();
            let binding = Arc::new(split.pinned_duckdb.remove(&path).unwrap());
            let mut columns = vec![("leads", "id"), ("leads", "email"), ("leads", "company_name"), ("leads", "raw_data")];
            if cross_table {
                columns.push(("lead_kategorien", "id"));
            }
            scope.ranges = Some(columns.into_iter().map(|(table, column)|
                RangePick { source: SourceKey::Native(path.clone()), schema: "main".into(), table: table.into(),
                    column: column.into(), binding: Some(binding.clone()) }
            ).collect());
        }
        let lead = &mut app.multi_search.lead;
        lead.batch.draft = draft;
        lead.batch.mode = Mode::Mixed;
        lead.start_batch_request(input, vec![], scope, sources.into_keys().collect(),
            &app.tabs, ctx.clone()).unwrap();
        loop {
            lead.poll();
            if let Some(result) = lead.batch.result.take() { break result; }
            assert!(start.elapsed() < Duration::from_secs(120));
            std::thread::sleep(Duration::from_millis(2));
        }
    } else {
        ResultSet {
            lanes: native_planned(
                vec![path.clone()], &ColumnSearch { request: &request, fuzzy: plan.as_ref() },
                &control, &scope, &Mappings::default(),
            ),
            request,
        }
    };
    let elapsed = start.elapsed().as_millis();
    let mut verified = 0;
    for (slot, (role, expected)) in [
        (Role::Email, email), (Role::Id, id), (Role::Company, company), (Role::Person, person),
    ].into_iter().enumerate() {
        let summary = out.summary(slot);
        assert!(!summary.partial, "mixed real-source check incomplete for {role:?}");
        let hit = summary.hits.iter().chain(&summary.suggestions).find(|hit| {
            hit.role == role && hit.path == path && hit.origin.is_some()
                && (!cross_table || role == Role::Id || hit.table == r#""main"."leads""#)
                && hit.value.trim().eq_ignore_ascii_case(&expected)
                && hit.distance == u32::from(!role.exact())
        }).unwrap_or_else(|| panic!("missing mixed benchmark witness for {role:?}"));
        assert!(super::super::evidence_label(hit, false).starts_with(match role {
            Role::Email => "Exact email",
            Role::Id => "Exact ID",
            Role::Company => "Similar company name",
            Role::Person => "Similar person name",
            _ => unreachable!(),
        }));
        if role == Role::Id && let Some(expected_rows) = &exact_oracle {
            assert_eq!(summary.status, Status::Ambiguous);
            assert!(summary.suggestions.iter().all(|hit| !hit.role.exact()));
            let mut actual_rows = BTreeSet::new();
            for exact in &summary.hits {
                assert!(exact.role == Role::Id && exact.distance == 0 && exact.column == "id");
                assert!(exact.path == path && exact.value == expected);
                let Some(Anchor::Native { rowid, digest, version }) = exact.origin.clone() else {
                    panic!("cross-table ID must carry a native witness");
                };
                assert!(actual_rows.insert((exact.table.clone(), rowid)));
                let (_, page, row, column) = super::super::origin::open_native(
                    path.clone(), exact.table.clone(), exact.column.clone(), rowid, digest, version,
                ).expect("reopen the specific ID witness");
                assert!(page.get(row, column).is_some_and(|cell| cell.to_string() == expected));
                verified += 1;
            }
            assert!(actual_rows == *expected_rows, "ranked rows disagree with exact SQL");
            continue;
        }
        if direct {
            let opened = match hit.origin.clone().unwrap() {
                Anchor::Native { rowid, digest, version } => {
                    let opened = super::super::origin::open_native(
                        path.clone(), hit.table.clone(), hit.column.clone(), rowid, digest, version,
                    ).unwrap();
                    assert!(opened.1.get(opened.2, opened.3).unwrap().to_string()
                        .trim().eq_ignore_ascii_case(&expected));
                    opened
                }
                Anchor::NestedNative { rowid, digest, version, field } =>
                    field.open(path.clone(), hit.table.clone(), rowid, digest, version).unwrap(),
                _ => panic!("expected direct DuckDB proof"),
            };
            assert!(opened.1.get(opened.2, opened.3).is_some());
            verified += 1;
        }
    }
    if cross_table {
        assert_eq!(verified, 5);
        println!("mixed_real_two_tables batches=1 files=1 lead_tables=2 emails=1 ids=2 company_typos=1 person_typos=1 original_witnesses=5 elapsed_ms={elapsed} sql_rowids_equal=true originals_reread={verified}");
        return;
    }
    let mode = if range_list { "range_real_duckdb" } else if direct { "direct_real_duckdb" } else { "mixed_real_batch" };
    println!("{mode} emails=1 ids=1 company_typos=1 person_typos=1 sources=1 original_witnesses=4 elapsed_ms={elapsed} originals_reread={verified}");
}

#[test]
fn mixed_batch_with_only_exact_inputs_never_projects_nested_names() {
    let dir = tempfile::tempdir().unwrap();
    let path = create(dir.path(), "exact-only.duckdb",
        "CREATE TABLE leads(id VARCHAR, raw_data STRUCT(ceo_name VARCHAR));
         INSERT INTO leads VALUES ('actual-22', struct_pack(ceo_name := 'not-an-email@example.invalid')),
                                  ('33', struct_pack(ceo_name := '00022'));");
    let request = Arc::new(Request::in_mode("00022\nnot-an-email@example.invalid\n33", Mode::Mixed).unwrap());
    assert_eq!(request.phase(), Phase::Exact);
    let plan = request.build_fuzzy(None).unwrap();
    assert!(plan.is_none());
    let lanes = native_planned(
        vec![path], &ColumnSearch { request: &request, fuzzy: plan.as_ref() },
        &Control::default(), &FieldScope::default(), &Mappings::default(),
    );
    let result = ResultSet { request, lanes };
    assert_eq!(result.lanes[0].checked, BTreeSet::from([Role::Id]));
    assert_eq!(result.summary(0).status, Status::Missing);
    assert_eq!(result.summary(1).status, Status::Missing);
    assert_eq!(result.summary(2).hits[0].role, Role::Id);
}

#[test]
fn filtered_batch_reports_missing_fields_and_never_enables_contact() {
    let dir = tempfile::tempdir().unwrap();
    let path = create(dir.path(), "contacts.duckdb",
        "CREATE TABLE eligible(email VARCHAR, city VARCHAR);
         INSERT INTO eligible VALUES ('safe@sample.invalid','Berlin');
         CREATE TABLE insufficient(email VARCHAR);
         INSERT INTO insufficient VALUES ('unsafe@sample.invalid');");
    let request = Arc::new(Request::parse("safe@sample.invalid\nunsafe@sample.invalid").unwrap()
        .with_criteria(details::Criteria { city: "Berlin".into(), ..Default::default() }).unwrap());
    let eligible = FieldScope { table: "eligible".into(), ..Default::default() };
    let selected = ResultSet {
        lanes: native(vec![path.clone()], &request, &Control::default(), &eligible, &Mappings::default()),
        request: request.clone(),
    };
    assert_eq!(selected.summary(0).status, Status::Found);
    assert!(!selected.summary(0).partial);
    assert!(super::super::contact::Offer::batch(&selected, 0).is_none());
    let whole = ResultSet {
        lanes: native(vec![path], &request, &Control::default(), &FieldScope::default(), &Mappings::default()),
        request,
    };
    assert_eq!(whole.summary(1).status, Status::Unchecked);
    assert!(whole.summary(1).hits.is_empty());
    assert!(whole.summary(0).partial);
    assert!(whole.lanes[0].issues.iter().any(|issue| issue.contains("City") || issue.contains("Ort")));
}

#[test]
fn invalid_rule_is_rejected_before_it_can_become_a_batch_projection() {
    let criteria = details::Criteria {
        rule: Some(super::super::rules::Rule::Group { op: super::super::rules::Logic::All, rules: vec![] }),
        ..Default::default()
    };
    assert!(Request::parse("001").unwrap().with_criteria(criteria).is_err());
}

#[test]
#[ignore = "read-only real-data nested company/city filter benchmark"]
fn benchmark_real_batch_row_filters() {
    use details::Facet::{City, Company};
    use super::super::rules::{Logic, Rule};
    let path = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap()).canonicalize().unwrap();
    let conn = open(&path).unwrap();
    let (keep, city, company): (String, String, String) = conn.query_row(
        "SELECT id, trim(city), trim(company_name) FROM main.leads
         WHERE rowid BETWEEN 0 AND 8191 AND id IS NOT NULL AND NOT contains(id, '@')
           AND regexp_full_match(trim(city), '[A-Za-z ]+')
           AND length(trim(city)) BETWEEN 4 AND 30
           AND regexp_full_match(trim(company_name), '[A-Za-z0-9 ]+')
           AND length(trim(company_name)) BETWEEN 14 AND 55
         ORDER BY sha256(id), encode(id) LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).unwrap();
    let excluded: String = conn.query_row(
        "SELECT id FROM main.leads WHERE rowid BETWEEN 0 AND 8191 AND id IS NOT NULL
           AND NOT contains(id, '@') AND lower(trim(city)) <> lower($1)
         ORDER BY sha256(id), encode(id) LIMIT 1", [&city], |r| r.get(0),
    ).unwrap();
    drop(conn);
    assert_ne!(keep, excluded);
    let request = Arc::new(Request::in_mode(&format!("{keep}\n{excluded}"), Mode::Mixed).unwrap()
        .with_criteria(details::Criteria { rule: Some(Rule::Group {
            op: Logic::All,
            rules: vec![
                Rule::Match { facet: City, term: city },
                Rule::Group { op: Logic::Any, rules: vec![
                    Rule::Match { facet: Company, term: company },
                    Rule::Match { facet: Company, term: "zz synthetic no company match zz".into() },
                ] },
            ],
        }), ..Default::default() }).unwrap());
    let control = Control::default();
    let scope = FieldScope { schema: "main".into(), table: "leads".into(), column: "id".into(), ..FieldScope::default() };
    let plan = request.build_fuzzy(None).unwrap();
    let start = Instant::now();
    let out = ResultSet {
        lanes: native_planned(
            vec![path.clone()], &ColumnSearch { request: &request, fuzzy: plan.as_ref() },
            &control, &scope, &Mappings::default(),
        ),
        request,
    };
    let passed = out.summary(0);
    assert!(!passed.partial);
    assert_eq!(passed.hits[0].path, path);
    assert_eq!(passed.hits[0].role, Role::Id);
    assert!(passed.hits[0].value == keep && matches!(passed.hits[0].origin, Some(Anchor::Native { .. })));
    assert_eq!(out.summary(1).status, Status::Missing);
    assert_eq!(passed.hits[0].rule_mask, 3);
    println!("real_batch_row_filters inputs=2 present=1 excluded=1 nested=true elapsed_ms={}", start.elapsed().as_millis());
}
