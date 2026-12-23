use std::{path::PathBuf, time::Instant};

use duckdb::params_from_iter;

use super::super::{Phase, Role, Scan, column_sql_with_origin, open};
use super::*;

const LOADED: &str = "(SELECT unnest($2::VARCHAR[]) AS value,
                             generate_subscripts($2::VARCHAR[], 1) AS slot)";

#[derive(Debug, PartialEq, Eq)]
struct Evidence {
    shown: String,
    locator: Option<i64>,
    digest: Option<String>,
    distance: u32,
    quality: u32,
}

fn entries(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn run_batch(
    conn: &Connection,
    plan: &Plan,
    source: &str,
    column: &str,
    locator: Option<&str>,
    loaded: Option<Vec<Value>>,
) -> Vec<(usize, Evidence)> {
    let sql = if loaded.is_some() {
        plan.query(source, column, locator, false)
    } else {
        plan.native_query(conn, source, column, locator, DictionaryKeys::Bytes)
            .unwrap()
    };
    execute(conn, plan, &sql, loaded)
}

fn execute(
    conn: &Connection,
    plan: &Plan,
    sql: &str,
    loaded: Option<Vec<Value>>,
) -> Vec<(usize, Evidence)> {
    execute_all(conn, plan, sql, loaded)
        .into_iter()
        .filter_map(|(group, evidence, alternate, _)| (!alternate).then_some((group, evidence)))
        .collect()
}

fn execute_all(
    conn: &Connection,
    plan: &Plan,
    sql: &str,
    loaded: Option<Vec<Value>>,
) -> Vec<(usize, Evidence, bool, String)> {
    let mut stmt = conn.prepare(sql).unwrap();
    stmt.query_map(params_from_iter(plan.params(loaded)), |row| {
        Ok((
            row.get(0)?,
            Evidence {
                shown: row.get(1)?,
                locator: row.get(2)?,
                digest: row.get(3)?,
                distance: row.get(4)?,
                quality: row.get(5)?,
            },
            row.get(6)?,
            row.get(7)?,
        ))
    })
    .unwrap()
    .collect::<duckdb::Result<_>>()
    .unwrap()
}

fn exhaustive(conn: &Connection, values: &[Value], queries: &[String]) -> Vec<(usize, Evidence)> {
    // Reference path deliberately computes the distance for every eligible
    // cell, with neither an edit-length band nor any fragment/text prefilter.
    // Keep only the shared definition of normalisation and distance.
    let sql = format!(
        "WITH q AS (SELECT {} AS needle),
         cells AS (SELECT value, slot, {} AS norm FROM {LOADED} WHERE length(value) <= 512),
         d AS (SELECT value, slot, length(needle) AS n,
                      damerau_levenshtein(norm, needle) AS distance,
                      regexp_full_match(needle, '[a-z]{{3}}') AND regexp_full_match(norm, '[a-z]{{3}}')
                        AND list_sort(string_split(norm, '')) = list_sort(string_split(needle, '')) AS same_letters
               FROM cells, q)
         SELECT left(value, 256), slot, distance::UINTEGER,
                round(10000.0 * (n - distance) / n)::UINTEGER AS quality
         FROM d
         WHERE distance <= CASE WHEN n <= 3 THEN 0 WHEN n <= 7 THEN 1
                                WHEN n <= 14 THEN 2 ELSE 3 END
            OR (distance = 1 AND same_letters)
         ORDER BY quality DESC, distance, value, slot LIMIT 2",
        normalized("$1::VARCHAR"),
        normalized("value"),
    );
    let mut stmt = conn.prepare(&sql).unwrap();
    let mut expected = Vec::new();
    for (group, query) in queries.iter().enumerate() {
        expected.extend(
            stmt.query_map(
                [Value::Text(query.clone()), Value::List(values.to_vec())],
                |row| {
                    Ok((
                        group,
                        Evidence {
                            shown: row.get(0)?,
                            locator: row.get(1)?,
                            digest: None,
                            distance: row.get(2)?,
                            quality: row.get(3)?,
                        },
                    ))
                },
            )
            .unwrap()
            .collect::<duckdb::Result<Vec<_>>>()
            .unwrap(),
        );
    }
    expected
}

#[test]
fn sparse_fuzzy_matches_independent_full_distance_oracle() {
    let conn = Connection::open_in_memory().unwrap();
    for (queries, samples) in [
        (
            &["a", "Ωβ", "三二一", "b café", "éö-x-y", "a bc", "a b c d", "ska", "asa", "a3b"][..],
            &[
                "a",
                "A",
                " b",
                "ωβ",
                "βω",
                "三二一",
                "三一二",
                "b cfaé",
                "B-CAFÉ",
                "be cafe",
                "ëö...y x",
                "éö / x y",
                "a::bc",
                "a-bc",
                "a.b.cc",
                "a-cb",
                "a b c d",
                "a bcd",
                "a b c e",
                "a b e d",
                "a b e f",
                "ask", "ksa", "sak", "sky", "skaq", "sk", "säa", "aas", "a3b", "ab3",
            ][..],
        ),
        (
            &[
                "aaaaaaa",
                "bananana",
                "ultraviolectric",
                "анапереработка",
                "namé1—écho 6日本",
                "abcdefghijklmnopq",
            ][..],
            &[
                "aaaaaaaa",
                "aaaabaa",
                "aaaaba",
                "AAAAAAA",
                "banaanana",
                "bananaan",
                "bnanana",
                "bananana",
                "Bananaña",
                "ultravioletcir",
                "ultravioeclti rc",
                "ultraviolxctr",
                "анапрееработка",
                "анапереработк",
                "nAme1 ! écho 6日本",
                "nAme1 ! écho 6本日",
                "Nmae1 ‒ 6cho 6本日",
                "abcdefghijklmnopq",
                "bacdfeghijklmonpq",
                "bacdfeghijlkmonpq",
            ][..],
        ),
    ] {
        let queries = entries(queries);
        let mut values = samples
            .iter()
            .map(|s| Value::Text((*s).to_owned()))
            .collect::<Vec<_>>();
        values.push(Value::Null);
        let plan = Plan::build(&queries).unwrap();
        assert_eq!(
            run_batch(
                &conn,
                &plan,
                LOADED,
                "value",
                Some("slot"),
                Some(values.clone())
            ),
            exhaustive(&conn, &values, &queries),
        );
    }
}

#[test]
fn loaded_parameter_two_nulls_raw_bounds_and_normalised_aliases() {
    let conn = Connection::open_in_memory().unwrap();
    let plan = Plan::build(&entries(&[
        "!!",
        "CAFÉ Corp",
        "cafe / corp",
        "...",
        "α",
        "Α",
    ]))
    .unwrap();
    assert_eq!(plan.invalid(), &[0, 3]);
    assert_eq!(plan.aliases(0), &[1, 2]);
    assert_eq!(plan.aliases(1), &[4, 5]);
    assert_eq!(plan.aliases.len(), 2);

    let values = vec![
        Value::Text(format!("{}Cafe Corp", "-".repeat(504))),
        Value::Null,
        Value::Text(format!("{}Cafe Corp", "-".repeat(503))),
        Value::Text("cafe copr".to_owned()),
        Value::Text("α".to_owned()),
    ];
    let hits = run_batch(&conn, &plan, LOADED, "value", Some("slot"), Some(values));
    assert_eq!(
        hits.iter()
            .map(|(group, hit)| (*group, hit.locator, hit.distance, hit.digest.is_none()))
            .collect::<Vec<_>>(),
        vec![
            (0, Some(3), 0, true),
            (0, Some(4), 1, true),
            (1, Some(5), 0, true)
        ]
    );

    let empty = Plan::build(&entries(&["???"])).unwrap();
    assert!(
        run_batch(
            &conn,
            &empty,
            LOADED,
            "value",
            Some("slot"),
            Some(vec![Value::Text("certainly not empty".into())])
        )
        .is_empty()
    );
}

#[test]
fn native_batch_pairs_deterministic_rowids_with_raw_digests() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE names (name VARCHAR);
         INSERT INTO names VALUES ('Écho'), ('Echo'), ('Echo'), ('ECHO!');",
    )
    .unwrap();
    let plan = Plan::build(&entries(&["echo"])).unwrap();
    let hits = run_batch(&conn, &plan, "names", "name", Some("rowid"), None);
    assert_eq!(hits.len(), 2);
    for ((grp, hit), (raw, locator)) in hits.iter().zip([("ECHO!", 3), ("Echo", 1)]) {
        let digest: String = conn
            .query_row("SELECT sha256($1)", [raw], |r| r.get(0))
            .unwrap();
        assert_eq!(
            (*grp, hit.shown.as_str(), hit.locator, hit.digest.as_ref()),
            (0, raw, Some(locator), Some(&digest))
        );
    }
}

#[test]
#[ignore = "opt-in read-only benchmark; prints counts and timings only"]
fn benchmark_real_lead_fuzzy_batch() {
    let db = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap());
    let conn = open(&db).unwrap();
    let selecting = Instant::now();
    // Select sufficiently long alphabetical names (already in a single
    // normalised word) to limit accidental collisions from unrelated names.
    let samples = conn
        .prepare(
            "SELECT company_name
             FROM (SELECT company_name, rowid FROM main.leads
                   WHERE regexp_full_match(company_name, '[A-Za-z]{15,32}')
                     AND lower(substr(company_name, 1, 1)) <> lower(substr(company_name, 2, 1))
                   LIMIT 1000)
             GROUP BY company_name ORDER BY length(company_name) DESC, min(rowid)
             LIMIT 5",
        )
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<duckdb::Result<Vec<_>>>()
        .unwrap();
    assert!(
        (4..=6).contains(&samples.len()),
        "not enough benchmark samples"
    );

    let queries = samples
        .iter()
        .map(|name| {
            let mut letters: Vec<_> = name.chars().collect();
            letters.swap(0, 1);
            letters.into_iter().collect::<String>()
        })
        .collect::<Vec<_>>();
    println!(
        "stage=sample count={} elapsed_ms={}",
        queries.len(),
        selecting.elapsed().as_millis()
    );
    let started = Instant::now();
    let plan = Plan::build(&queries).unwrap();
    assert!(plan.invalid().is_empty() && plan.aliases.len() == samples.len());
    let sql = plan
        .native_query(
            &conn,
            "main.leads",
            "company_name",
            Some("rowid"),
            DictionaryKeys::Bytes,
        )
        .unwrap();
    let dictionary = sql.contains("GROUP BY raw_key");
    let actual = execute(&conn, &plan, &sql, None);
    let batch_ms = started.elapsed().as_millis();
    println!(
        "stage=batch dictionary={dictionary} count={} elapsed_ms={batch_ms}",
        actual.len()
    );

    let started = Instant::now();
    let sql = column_sql_with_origin(
        "main.leads",
        "company_name",
        Role::Company,
        Phase::Similar,
        Some("rowid"),
        true,
        Scan::Lookup,
    );
    let mut stmt = conn.prepare(&format!("{sql} LIMIT 2")).unwrap();
    let mut expected = Vec::new();
    for (group, query) in queries.iter().enumerate() {
        let single = Instant::now();
        expected.extend(
            stmt.query_map([query], |r| {
                Ok((
                    group,
                    Evidence {
                        shown: r.get(0)?,
                        distance: r.get(1)?,
                        quality: r.get(2)?,
                        locator: r.get(3)?,
                        digest: r.get(4)?,
                    },
                ))
            })
            .unwrap()
            .collect::<duckdb::Result<Vec<_>>>()
            .unwrap(),
        );
        println!(
            "stage=single index={group} elapsed_ms={}",
            single.elapsed().as_millis()
        );
    }
    let singles_ms = started.elapsed().as_millis();

    // Do not leak customer names, even on assertion failure.
    assert!(actual == expected, "batch and single evidence differ");
    for (group, name) in samples.iter().enumerate() {
        assert!(
            actual
                .iter()
                .any(|(g, hit)| *g == group && hit.distance == 1 && hit.shown == *name),
            "known transposition missing for sample {group}"
        );
    }
    println!(
        "queries={} results={} batch_ms={batch_ms} singles_ms={singles_ms}",
        queries.len(),
        actual.len(),
    );
}

#[test]
fn dictionary_compaction_preserves_tied_distinct_and_shadowed_witnesses() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE names AS
            SELECT CASE WHEN i % 4 = 0 THEN 'Écho!' WHEN i % 4 = 1 THEN 'Echo'
                        WHEN i % 4 = 2 THEN 'Eco' ELSE 'Íris' END AS name
            FROM range(1024) r(i);
         CREATE TABLE shadowed AS SELECT i AS rowid, 'Echo'::VARCHAR AS name FROM range(4) r(i);",
    )
    .unwrap();
    let plan = Plan::build(&entries(&["Echo", "Iris"])).unwrap();
    assert!(
        plan.prefers_dictionary(&conn, "names", "name", DictionaryKeys::Bytes)
            .unwrap()
    );
    for (source, locator) in [("names", Some("rowid")), ("shadowed", None)] {
        let compact = plan.query_shape(source, "name", locator, true, Some(DictionaryKeys::Bytes));
        let streaming = plan.query_shape(source, "name", locator, true, None);
        assert_eq!(
            execute(&conn, &plan, &compact, None),
            execute(&conn, &plan, &streaming, None)
        );
    }
    conn.execute_batch(
        "CREATE TABLE unique_names AS SELECT 'Name' || i AS name FROM range(1000) r(i);",
    )
    .unwrap();
    assert!(
        !plan
            .prefers_dictionary(&conn, "unique_names", "name", DictionaryKeys::Bytes)
            .unwrap()
    );
}

#[test]
fn dictionary_estimator_does_not_hide_rare_wide_keys_behind_short_repeats() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE short_keys AS
            SELECT 'x' || (i % 70) AS name FROM range(6000) r(i);
         CREATE TABLE skewed AS
            SELECT 'x' AS name FROM range(6000)
            UNION ALL
            SELECT repeat('界', 502) || i AS name FROM range(70) r(i);",
    )
    .unwrap();
    let plan = Plan::build(&entries(&["Echo"])).unwrap();
    let budget = 80.0 * 1024.0;
    assert!(
        plan.prefers_dictionary_under(&conn, "short_keys", "name", budget, DictionaryKeys::Bytes)
            .unwrap()
    );
    assert!(
        !plan
            .prefers_dictionary_under(&conn, "skewed", "name", budget, DictionaryKeys::Bytes)
            .unwrap()
    );
}

#[test]
fn binary_batch_dictionary_keeps_raw_spellings_and_original_rowids() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE names AS
            SELECT CASE WHEN i % 16 < 12 THEN 'Echo'
                        WHEN i % 16 < 14 THEN 'Echó'
                        WHEN i % 16 = 14 THEN 'ECHo' ELSE 'Íris' END AS name
            FROM range(4096) r(i)",
    )
    .unwrap();
    let plan = Plan::build(&entries(&["Echo", "Iris"])).unwrap();
    let run = |keys| {
        let sql = plan
            .native_query(&conn, "names", "name", Some("rowid"), keys)
            .unwrap();
        assert!(sql.contains(match keys {
            DictionaryKeys::Bytes => "GROUP BY raw_key",
            DictionaryKeys::VerifiedBinaryText => "min(source_locator, 2)",
        }));
        assert_eq!(sql.matches("CASE WHEN len(locators) > 0").count(), 2);
        execute_all(&conn, &plan, &sql, None)
    };
    let actual = run(DictionaryKeys::VerifiedBinaryText);
    assert_eq!(actual, run(DictionaryKeys::Bytes));
    assert_eq!(
        actual,
        execute_all(
            &conn,
            &plan,
            &plan.query_shape("names", "name", Some("rowid"), true, None),
            None
        )
    );
    assert!(
        actual
            .iter()
            .any(|(_, _, alternate, raw)| *alternate && raw == "Echo")
    );
    let fallback = plan
        .native_query(
            &conn,
            "names",
            "name",
            None,
            DictionaryKeys::VerifiedBinaryText,
        )
        .unwrap();
    assert!(fallback.contains("GROUP BY raw_key"));
}

#[test]
#[ignore = "opt-in A/B on read-only company names; timings and counts only"]
fn benchmark_real_binary_batch_dictionary() {
    let db = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap());
    let conn = open(&db).unwrap();
    let schema = "main";
    let table = "leads";
    let database: String = conn
        .query_row("SELECT current_database()", [], |r| r.get(0))
        .unwrap();
    assert!(super::super::dictionary_has_binary_order(
        &conn, &database, schema, table
    ));
    let names = conn
        .prepare(
            "SELECT company_name
         FROM (SELECT company_name, rowid FROM main.leads
               WHERE regexp_full_match(company_name, '[A-Za-z]{15,32}')
                 AND lower(substr(company_name, 1, 1)) <> lower(substr(company_name, 2, 1))
               LIMIT 1000)
         GROUP BY company_name ORDER BY length(company_name) DESC, min(rowid)
         LIMIT 5",
        )
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<duckdb::Result<Vec<_>>>()
        .unwrap_or_else(|_| panic!("could not select company sample"));
    assert_eq!(names.len(), 5);
    let queries = names
        .iter()
        .map(|name| {
            let mut letters: Vec<_> = name.chars().collect();
            letters.swap(0, 1);
            letters.into_iter().collect::<String>()
        })
        .collect::<Vec<_>>();
    let plan = Plan::build(&queries).unwrap();
    for reverse in [false, true, false, true] {
        let run = |keys| {
            let start = Instant::now();
            let sql = plan
                .native_query(&conn, "main.leads", "company_name", Some("rowid"), keys)
                .unwrap();
            assert!(sql.contains(match keys {
                DictionaryKeys::Bytes => "GROUP BY raw_key",
                DictionaryKeys::VerifiedBinaryText => "min(source_locator, 2)",
            }));
            let rows = execute_all(&conn, &plan, &sql, None);
            (rows, start.elapsed().as_micros())
        };
        let (bytes, binary) = if reverse {
            let binary = run(DictionaryKeys::VerifiedBinaryText);
            (run(DictionaryKeys::Bytes), binary)
        } else {
            let bytes = run(DictionaryKeys::Bytes);
            (bytes, run(DictionaryKeys::VerifiedBinaryText))
        };
        assert!(!binary.0.is_empty());
        assert!(
            binary.0 == bytes.0,
            "batch rankings, locators, digests or spellings differ"
        );
        let primary = binary
            .0
            .iter()
            .filter(|(_, _, alternate, _)| !alternate)
            .count();
        let alternate = binary.0.len() - primary;
        println!(
            "binary_batch reverse={reverse} primary={primary} alternate={alternate} bytes_us={} binary_us={}",
            bytes.1, binary.1
        );
    }
}

fn legacy_byte_text_filter(sql: &str) -> String {
    // Reconstruct the prior native byte query for A/B tests only. All other
    // stages, including ranking and the alternate witness, stay identical.
    let norm = normalized_folded("folded");
    let guarded_norm = format!("CASE WHEN len(locators) > 0 THEN {norm} END AS norm");
    let guarded_regex = "CASE WHEN len(locators) > 0 THEN regexp_matches(folded, list_extract($1::VARCHAR[], 1)) ELSE FALSE END";
    assert!(sql.contains("GROUP BY raw_key"));
    assert_eq!(sql.matches(&guarded_norm).count(), 1);
    assert_eq!(sql.matches(guarded_regex).count(), 1);
    sql.replace(&guarded_norm, &format!("{norm} AS norm"))
        .replace(
            guarded_regex,
            "regexp_matches(folded, list_extract($1::VARCHAR[], 1))",
        )
}

#[test]
fn guarded_byte_dictionary_preserves_collated_spellings_and_null_locators() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE names (name VARCHAR COLLATE NOCASE);
         INSERT INTO names SELECT CASE WHEN i % 8 < 6 THEN 'Echo'
              WHEN i % 8 = 6 THEN 'echo' ELSE 'Écho' END FROM range(1024) r(i);",
    )
    .unwrap();
    let plan = Plan::build(&entries(&["Echo"])).unwrap();
    for locator in [Some("rowid"), None] {
        let sql = plan
            .native_query(&conn, "names", "name", locator, DictionaryKeys::Bytes)
            .unwrap();
        let actual = execute_all(&conn, &plan, &sql, None);
        assert_eq!(
            actual,
            execute_all(&conn, &plan, &legacy_byte_text_filter(&sql), None)
        );
        assert_eq!(actual.len(), 3);
        assert!(
            actual
                .iter()
                .any(|(_, _, alternate, raw)| *alternate && raw == "echo")
        );
        assert_eq!(
            actual.iter().all(|(_, hit, _, _)| hit.locator.is_some()),
            locator.is_some()
        );
    }
}

#[test]
#[ignore = "opt-in A/B on nested names in the read-only lead database"]
fn benchmark_real_nested_byte_grouping_ab() {
    let db = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap());
    let conn = open(&db).unwrap();
    let source = "(SELECT raw_data.ceo_name AS lead_value, rowid FROM main.leads)";
    let names = conn
        .prepare(
            "SELECT raw_data.ceo_name FROM main.leads
         WHERE regexp_full_match(raw_data.ceo_name, '[A-Za-z]{4,16} [A-Za-z]{4,16}')
         GROUP BY raw_data.ceo_name ORDER BY min(rowid) LIMIT 24",
        )
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<duckdb::Result<Vec<_>>>()
        .unwrap_or_else(|_| panic!("could not select nested name sample"));
    assert_eq!(names.len(), 24);
    let inputs = names
        .iter()
        .map(|name| {
            let mut letters: Vec<_> = name.chars().collect();
            let index = letters
                .windows(2)
                .position(|pair| {
                    pair.iter().all(char::is_ascii_alphabetic)
                        && !pair[0].eq_ignore_ascii_case(&pair[1])
                })
                .expect("need adjacent letters");
            letters.swap(index, index + 1);
            letters.into_iter().collect::<String>()
        })
        .collect::<Vec<_>>();
    let plan = Plan::build(&inputs).unwrap();
    for reverse in [false, true, false, true] {
        let run = |guarded| {
            let start = Instant::now();
            let sql = plan
                .native_query(
                    &conn,
                    source,
                    "lead_value",
                    Some("rowid"),
                    DictionaryKeys::Bytes,
                )
                .unwrap();
            assert!(sql.contains("GROUP BY raw_key"));
            let sql = if guarded {
                sql
            } else {
                legacy_byte_text_filter(&sql)
            };
            let rows = execute_all(&conn, &plan, &sql, None);
            (rows, start.elapsed().as_micros())
        };
        let (prior, after) = if reverse {
            let after = run(true);
            (run(false), after)
        } else {
            let prior = run(false);
            (prior, run(true))
        };
        assert!(
            after.0 == prior.0,
            "nested names differ in rank or evidence"
        );
        assert!(
            after
                .0
                .iter()
                .all(|(_, found, _, _)| found.locator.is_some())
        );
        let primary = after
            .0
            .iter()
            .filter(|(_, _, alternate, _)| !alternate)
            .count();
        let alternate = after.0.len() - primary;
        assert!(primary >= 24);
        println!(
            "nested_byte reverse={reverse} primary={primary} alternate={alternate} prior_us={} after_us={}",
            prior.1, after.1
        );
    }
}

#[test]
fn filtered_fuzzy_dictionary_keeps_masks_on_their_own_ranked_and_alternate_rows() {
    let conn = Connection::open_in_memory().unwrap();
    let plan = Plan::build(&entries(&["Acme Transport", "Gross"])).unwrap();
    let sql = plan.query_with_rule_mask(
        "(SELECT * FROM (VALUES
            ('Acme Transport', 1, 1::UBIGINT),
            ('Acme Transport', 2, 2::UBIGINT),
            ('Acme Tranpsort', 3, 2::UBIGINT),
            ('Groß', 4, 1::UBIGINT)
        ) AS source(value, slot, lead_mask))",
        "value",
        Some("slot"),
        false,
    );
    let mut statement = conn.prepare(&sql).unwrap();
    let rows = statement.query_map(params_from_iter(plan.params(None)), |r| {
        Ok((r.get::<_, i64>(2)?, r.get::<_, u64>(10)?, r.get::<_, bool>(6)?, r.get::<_, bool>(8)?))
    }).unwrap().collect::<duckdb::Result<Vec<_>>>().unwrap();
    assert_eq!(rows, [(1, 1, false, false), (2, 2, false, false), (3, 2, true, false), (4, 1, true, true)]);
}
