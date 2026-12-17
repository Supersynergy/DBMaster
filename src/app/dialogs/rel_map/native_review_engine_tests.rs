use std::fs;

use super::*;

fn create(root: &Path, name: &str, sql: &str) -> PathBuf {
    let path = root.join(name);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(sql).unwrap();
    drop(conn);
    path
}

fn endpoint(path: &Path, table: &str, fields: &[&str]) -> Endpoint {
    Endpoint {
        path: path.into(),
        table: table.into(),
        fields: fields.iter().map(|name| (*name).into()).collect(),
    }
}

fn counts(result: Counts) -> (u64, u64, u64) {
    (result.rows, result.no_match, result.blank)
}

#[test]
fn native_review_compares_whole_binary_tuples_across_quoted_read_only_files() {
    let temp = tempfile::tempdir().unwrap();
    let left = create(
        temp.path(),
        "left's native.duckdb",
        r#"
          CREATE SCHEMA "sa.les";
          CREATE TABLE "sa.les"."op""en" ("first""part" VARCHAR COLLATE NOCASE, n INTEGER);
          INSERT INTO "sa.les"."op""en" VALUES
            ('A',1), ('A',2), ('a',1), (NULL,1), ('',1), (chr(133)||chr(160)||chr(8239),1),
            ('A',NULL), (' A',1), ('é',1), ('e'||chr(769),1);
        "#,
    );
    let right = create(
        temp.path(),
        "right.duckdb",
        r#"
          CREATE TABLE "right.table" (id VARCHAR COLLATE NOCASE, number INTEGER);
          INSERT INTO "right.table" VALUES ('A',1), ('A',1), ('a',2), (' ',2), ('é',1);
        "#,
    );
    let original = [fs::read(&left).unwrap(), fs::read(&right).unwrap()];
    let control = Control::default();
    let plan = Plan::bind(
        &Request {
            left: endpoint(&left, r#""sa.les"."op""en""#, &["first\"part", "n"]),
            right: endpoint(&right, "main.right.table", &["id", "number"]),
        },
        &control,
    )
    .unwrap();
    assert_eq!(plan.table_label(Side::Left), r#""sa.les"."op""en""#);
    assert_eq!(plan.first_field(Side::Left), "first\"part");
    assert_eq!(plan.path(Side::Right), right.canonicalize().unwrap());
    assert_eq!(
        counts(plan.counts(Side::Left, &control).unwrap()),
        (10, 4, 4)
    );
    assert_eq!(
        counts(plan.counts(Side::Right, &control).unwrap()),
        (5, 1, 1)
    );

    let misses = plan
        .page(Side::Left, Kind::NoMatch, None, &control)
        .unwrap();
    assert!(!misses.more);
    assert_eq!(
        misses.rows.iter().map(|row| row.rowid).collect::<Vec<_>>(),
        [1, 2, 7, 9]
    );
    assert_eq!(misses.rows[0].keys, [Some("A".into()), Some("2".into())]);
    assert_eq!(
        misses.rows[0].digest,
        "559aead08264d5795d3909718cdd05abd49572e84fe55590eef31a88a08fdffd"
    );
    let blanks = plan.page(Side::Left, Kind::Blank, None, &control).unwrap();
    assert!(!blanks.more);
    assert_eq!(
        blanks.rows.iter().map(|row| row.rowid).collect::<Vec<_>>(),
        [3, 4, 5, 6]
    );
    assert_eq!(blanks.rows[0].keys, [None, Some("1".into())]);
    assert_eq!(blanks.rows[0].digest, "null");
    assert_eq!(
        plan.page(Side::Right, Kind::NoMatch, None, &control)
            .unwrap()
            .rows[0]
            .rowid,
        2
    );
    assert_eq!(fs::read(left).unwrap(), original[0]);
    assert_eq!(fs::read(right).unwrap(), original[1]);
}

#[test]
fn native_review_keyset_pages_over_a_single_file_without_losing_duplicate_rows() {
    let temp = tempfile::tempdir().unwrap();
    let path = create(
        temp.path(),
        "tables.duckdb",
        "CREATE TABLE source(key VARCHAR, n BIGINT);
         INSERT INTO source SELECT 'same', 9 FROM range(121);
         DELETE FROM source WHERE rowid IN (2, 73);
         CREATE TABLE target(key VARCHAR, n BIGINT);
         INSERT INTO target VALUES ('same', 10);",
    );
    let control = Control::default();
    let plan = Plan::bind(
        &Request {
            left: endpoint(&path, "source", &["key", "n"]),
            right: endpoint(&path, "target", &["key", "n"]),
        },
        &control,
    )
    .unwrap();
    assert_eq!(
        counts(plan.counts(Side::Left, &control).unwrap()),
        (119, 119, 0)
    );
    let expected = Connection::open_with_flags(
        &path,
        Config::default()
            .access_mode(duckdb::AccessMode::ReadOnly)
            .unwrap(),
    )
    .unwrap()
    .prepare("SELECT rowid FROM source ORDER BY rowid")
    .unwrap()
    .query_map([], |r| r.get::<_, i64>(0))
    .unwrap()
    .collect::<duckdb::Result<Vec<_>>>()
    .unwrap();
    let mut seen = Vec::new();
    let mut after = None;
    for (length, more) in [(50, true), (50, true), (19, false)] {
        let page = plan
            .page(Side::Left, Kind::NoMatch, after, &control)
            .unwrap();
        assert_eq!((page.rows.len(), page.more), (length, more));
        seen.extend(page.rows.iter().map(|row| row.rowid));
        after = seen.last().copied();
    }
    assert_eq!(seen, expected);
    assert!(
        plan.page(Side::Left, Kind::NoMatch, after, &control)
            .unwrap()
            .rows
            .is_empty()
    );
}

#[test]
fn native_review_rejects_views_wrong_types_mismatched_names_and_shadowed_physical_ids() {
    let temp = tempfile::tempdir().unwrap();
    let path = create(
        temp.path(),
        "catalogue.duckdb",
        r#"
          CREATE TABLE original(k INTEGER);
          CREATE TABLE other(k BIGINT);
          CREATE TABLE unsupported(k DOUBLE);
          CREATE TABLE shadowed(k INTEGER, "RoWiD" INTEGER);
          CREATE TABLE generated(raw INTEGER, k INTEGER GENERATED ALWAYS AS (raw + 1));
          CREATE VIEW exposed AS SELECT * FROM original;
        "#,
    );
    let control = Control::default();
    for (table, field) in [
        ("other", "k"),
        ("unsupported", "k"),
        ("shadowed", "k"),
        ("generated", "k"),
        ("exposed", "k"),
        ("original", "K"),
        ("original; DROP TABLE original", "k"),
    ] {
        assert!(
            Plan::bind(
                &Request {
                    left: endpoint(&path, "original", &["k"]),
                    right: endpoint(&path, table, &[field]),
                },
                &control,
            )
            .is_err(),
            "{table}.{field}"
        );
    }
    let request = Request {
        left: endpoint(&path, "original", &["k", "k"]),
        right: endpoint(&path, "original", &["k", "k"]),
    };
    assert!(Plan::bind(&request, &control).is_err());
}

#[test]
fn native_review_rejects_wal_changes_replacement_and_cancelled_operations() {
    let temp = tempfile::tempdir().unwrap();
    let left = create(temp.path(), "a.duckdb", "CREATE TABLE a(k BOOLEAN)");
    let right = create(temp.path(), "b.duckdb", "CREATE TABLE b(k BOOLEAN)");
    let request = Request {
        left: endpoint(&left, "a", &["k"]),
        right: endpoint(&right, "b", &["k"]),
    };
    let control = Control::default();
    let plan = Plan::bind(&request, &control).unwrap();
    let wal = right.with_extension("duckdb.wal");
    // Simulate a change between producing a SQL result and returning it.
    assert!(
        with_sources(&plan.sources, &control, |conn, _| {
            let result: i64 = conn.query_row("SELECT 1", [], |row| row.get(0))?;
            fs::write(&wal, b"new WAL")?;
            Ok(result)
        })
        .is_err()
    );
    assert!(plan.counts(Side::Left, &control).is_err());
    fs::remove_file(wal).unwrap();
    let replacement = create(
        temp.path(),
        "replace.duckdb",
        "CREATE TABLE b(k BOOLEAN); INSERT INTO b VALUES (TRUE)",
    );
    fs::remove_file(&right).unwrap();
    fs::rename(replacement, &right).unwrap();
    assert!(plan.check().is_err());

    let stopped = Control::default();
    stopped.cancel();
    assert!(Plan::bind(&request, &stopped).is_err());
    let fresh = Plan::bind(&request, &control).unwrap();
    assert!(
        fresh
            .page(Side::Right, Kind::NoMatch, None, &stopped)
            .is_err()
    );
}

#[test]
fn native_review_interrupts_a_statement_even_when_cancel_wins_its_start() {
    let control = Control::default();
    let conn = Connection::open_in_memory().unwrap();
    let mut statement = conn
        .prepare("SELECT CAST(sum(hash(i)) AS VARCHAR) FROM range(30000000000) AS items(i)")
        .unwrap();
    let _running = control.install(&conn).unwrap();
    control.cancel();
    assert!(
        statement
            .query_row([], |row| row.get::<_, String>(0))
            .is_err()
    );
    assert!(control.check().is_err());
}

#[test]
fn native_review_prefix_never_hides_sparse_matches_or_the_final_page() {
    let temp = tempfile::tempdir().unwrap();
    let path = create(
        temp.path(),
        "sparse.duckdb",
        "CREATE TABLE lhs AS SELECT i AS k FROM range(4000) r(i);
         CREATE TABLE rhs AS SELECT k FROM lhs WHERE k NOT IN (5, 1200, 1740, 3921);",
    );
    let control = Control::default();
    let plan = Plan::bind(
        &Request {
            left: endpoint(&path, "lhs", &["k"]),
            right: endpoint(&path, "rhs", &["k"]),
        },
        &control,
    )
    .unwrap();
    let first = plan
        .page(Side::Left, Kind::NoMatch, None, &control)
        .unwrap();
    assert_eq!(
        first.rows.into_iter().map(|r| r.rowid).collect::<Vec<_>>(),
        [5, 1200, 1740, 3921]
    );
    assert!(!first.more);
    let tail = plan
        .page(Side::Left, Kind::NoMatch, Some(1200), &control)
        .unwrap();
    assert_eq!(
        tail.rows.into_iter().map(|r| r.rowid).collect::<Vec<_>>(),
        [1740, 3921]
    );
    assert!(!tail.more);
}

#[test]
fn native_profiles_group_exact_binary_tuples_and_keep_blank_keys_out() {
    let dir = tempfile::tempdir().unwrap();
    let left = create(
        dir.path(),
        "profile_left.duckdb",
        "CREATE TABLE lhs(k VARCHAR COLLATE NOCASE, n INTEGER);
         INSERT INTO lhs VALUES ('A',1),('A',1),('a',1),('A',2),(' A',1),
            ('é',3),('e'||chr(769),3),(NULL,1),(chr(160),1),('A',NULL);",
    );
    let right = create(
        dir.path(),
        "profile_right.duckdb",
        "CREATE TABLE rhs(k VARCHAR, n INTEGER);
         INSERT INTO rhs VALUES (NULL,1),('',2),(chr(8239),3),('A',NULL);",
    );
    let snapshot = [fs::read(&left).unwrap(), fs::read(&right).unwrap()];
    let control = Control::default();
    let plan = Plan::bind(
        &Request {
            left: endpoint(&left, "lhs", &["k", "n"]),
            right: endpoint(&right, "rhs", &["k", "n"]),
        },
        &control,
    )
    .unwrap();
    assert_eq!(
        plan.profiles(&control).unwrap(),
        [
            KeyProfile {
                rows: 10,
                blank: 3,
                distinct: 6,
                repeated: 1,
                max_repetitions: 2
            },
            KeyProfile {
                rows: 4,
                blank: 4,
                distinct: 0,
                repeated: 0,
                max_repetitions: 0
            },
        ]
    );
    assert_eq!(fs::read(&left).unwrap(), snapshot[0]);
    assert_eq!(fs::read(&right).unwrap(), snapshot[1]);
    let cancelled = Control::default();
    cancelled.cancel();
    assert!(plan.profiles(&cancelled).is_err());
}
