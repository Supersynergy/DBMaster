use super::*;

fn make(path: &Path, sql: &str) -> Connection {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(sql).unwrap();
    conn
}

fn columns(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

#[test]
fn streams_ordinary_columns_with_exact_types_and_identifiers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.sqlite");
    drop(make(
        &path,
        r#"
        CREATE TABLE "table "" with punctuation; --"(
            "id""exact", "payload", generated TEXT AS (hex(payload)) VIRTUAL);
        INSERT INTO "table "" with punctuation; --" VALUES ('001', x'8181'), (1, 1.5);
        CREATE VIEW ignored AS SELECT 1;
        CREATE VIRTUAL TABLE ignored_virtual USING fts5(body);
        CREATE TABLE sqliteLike(id);
        CREATE TABLE indexing(id INTEGER PRIMARY KEY AUTOINCREMENT);
        CREATE TABLE dbviewy_media(id TEXT, preview BLOB, thumbnail BLOB);
        "#,
    ));
    let control = Control::default();
    let binding = Binding::capture(&path).unwrap();
    binding
        .read(&control, |reader| {
            assert_eq!(
                reader
                    .tables()
                    .iter()
                    .map(|t| t.name.as_str())
                    .collect::<Vec<_>>(),
                ["indexing", "sqliteLike", "table \" with punctuation; --"]
            );
            let table = &reader.tables()[2];
            assert_eq!(table.columns, columns(&["id\"exact", "payload"]));
            assert_eq!(
                reader.visit(table, &table.columns, &control, |index, cells| {
                    let expected = match index {
                        0 => [Cell::Text("001"), Cell::Other],
                        1 => [Cell::Integer(1), Cell::Other],
                        _ => panic!("unexpected ordinal"),
                    };
                    assert_eq!(cells, &expected);
                    Ok(())
                })?,
                2
            );
            assert!(
                reader
                    .visit(
                        table,
                        &columns(&["generated"]),
                        &control,
                        |_, _| unreachable!()
                    )
                    .is_err()
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn same_name_as_media_is_not_reserved_with_extra_columns() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.db");
    drop(make(
        &path,
        "CREATE TABLE dbviewy_media(id, preview, thumbnail, extra);",
    ));
    let control = Control::default();
    Binding::capture(&path)
        .unwrap()
        .read(&control, |reader| {
            assert_eq!(reader.tables()[0].name, "dbviewy_media");
            Ok(())
        })
        .unwrap();
}

#[test]
fn preserves_without_rowid_ordinals_across_covering_index_projections() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.sqlite3");
    drop(make(
        &path,
        "CREATE TABLE source(key TEXT PRIMARY KEY, n INTEGER) WITHOUT ROWID;
         CREATE INDEX reversed ON source(n);
         INSERT INTO source VALUES ('zed', 1), ('alpha', 99), ('middle', 50);",
    ));
    let control = Control::default();
    let binding = Binding::capture(&path).unwrap();
    for (projection, expected) in [
        (
            "key",
            [Cell::Text("alpha"), Cell::Text("middle"), Cell::Text("zed")],
        ),
        (
            "n",
            [Cell::Integer(99), Cell::Integer(50), Cell::Integer(1)],
        ),
    ] {
        binding
            .read(&control, |reader| {
                let table = &reader.tables()[0];
                assert_eq!(
                    reader.visit(table, &columns(&[projection]), &control, |index, row| {
                        assert_eq!(row, &[expected[index]]);
                        Ok(())
                    })?,
                    3
                );
                Ok(())
            })
            .unwrap();
    }
}

#[test]
fn cancellation_and_invalid_projected_text_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.db");
    drop(make(
        &path,
        "CREATE TABLE source(id, payload);
         INSERT INTO source VALUES (1, 'ok'), (2, CAST(x'736563726574FF' AS TEXT));",
    ));
    let binding = Binding::capture(&path).unwrap();
    let control = Control::default();
    let error = binding
        .read(&control, |reader| {
            let table = &reader.tables()[0];
            reader.visit(table, &table.columns, &control, |index, _| {
                assert_eq!(index, 0);
                control.stop();
                Ok(())
            })
        })
        .unwrap_err();
    assert_eq!(error.to_string(), CANCELLED);

    let control = Control::default();
    binding
        .read(&control, |reader| {
            let table = &reader.tables()[0];
            assert_eq!(
                reader.visit(table, &columns(&["id"]), &control, |_, _| Ok(()))?,
                2
            );
            Ok(())
        })
        .unwrap();
    let error = binding
        .read(&control, |reader| {
            let table = &reader.tables()[0];
            reader.visit(table, &columns(&["payload"]), &control, |_, _| Ok(()))
        })
        .unwrap_err();
    assert_eq!(error.to_string(), INVALID);
}

#[test]
fn wal_commit_invalidates_stage_even_when_main_file_is_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("wal.sqlite");
    let writer = make(
        &path,
        "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
         CREATE TABLE source(id);
         INSERT INTO source VALUES (1);",
    );
    let binding = Binding::capture(&path).unwrap();
    let control = Control::default();
    let db_before = Stamp::optional(&path).unwrap().unwrap();
    let error = binding
        .read(&control, |reader| {
            let table = &reader.tables()[0];
            writer.execute("INSERT INTO source VALUES (2)", []).unwrap();
            assert_eq!(
                reader.visit(table, &table.columns, &control, |_, _| Ok(()))?,
                1
            );
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error.to_string(), CHANGED);
    assert_eq!(Stamp::optional(&path).unwrap().unwrap(), db_before);
    assert!(!binding.unchanged());
}

#[cfg(unix)]
#[test]
fn recognizes_alias_and_fences_relative_retarget_and_replacement() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let first = dir.path().join("source");
    let next = dir.path().join("replacement");
    drop(make(&first, "CREATE TABLE source(id);"));
    drop(make(&next, "CREATE TABLE source(id);"));
    let alias = dir.path().join("alias");
    symlink("source", &alias).unwrap();
    let relative = Path::new(dir.path().file_name().unwrap()).join("alias");
    assert!(candidate(&relative));
    let binding = Binding::capture(&relative).unwrap();
    assert_eq!(binding.canonical(), first.canonicalize().unwrap());
    assert!(binding.unchanged());
    assert!(Binding::capture(dir.path()).is_err());
    let duckdb_alias = dir.path().join("example.ddb");
    symlink("source", &duckdb_alias).unwrap();
    assert!(!candidate(&duckdb_alias));

    fs::remove_file(&alias).unwrap();
    symlink("replacement", &alias).unwrap();
    assert!(!binding.unchanged());
    assert!(
        binding
            .read::<()>(&Control::default(), |_| unreachable!())
            .is_err()
    );

    let rebound = Binding::capture(&relative).unwrap();
    fs::rename(&first, &next).unwrap();
    assert!(!rebound.unchanged());
}

#[test]
fn checkpointed_wal_reader_can_create_empty_coordination_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("checkpoint.sqlite");
    drop(make(
        &path,
        "PRAGMA journal_mode=WAL; CREATE TABLE leads(id TEXT); INSERT INTO leads VALUES('007');",
    ));
    let binding = Binding::capture(&path).unwrap();
    assert!(binding.version.wal.is_none());
    let control = Control::default();
    let before = fs::read(&path).unwrap();
    binding
        .read(&control, |db| {
            let table = &db.tables()[0];
            let count = db.visit(table, &columns(&["id"]), &control, |_, row| {
                assert_eq!(row, &[Cell::Text("007")]);
                Ok(())
            })?;
            assert_eq!(count, 1);
            Ok(())
        })
        .unwrap();
    assert!(binding.unchanged());
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[cfg(unix)]
fn key_for(binding: &Binding, table_name: &str, ordinal: usize) -> RowKey {
    let control = Control::default();
    binding
        .read(&control, |reader| {
            let table = reader
                .tables()
                .iter()
                .find(|table| table.name == table_name)
                .unwrap();
            let mut captured = None;
            reader.visit_with_keys(table, &[], &control, |index, cells, locator| {
                assert!(cells.is_empty());
                if index == ordinal {
                    captured = locator.and_then(Locator::key);
                }
                Ok(())
            })?;
            Ok(captured.unwrap())
        })
        .unwrap()
}

#[cfg(unix)]
#[test]
fn original_row_uses_a_physical_alias_not_scan_ordinal_or_shadowed_columns() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gapped.sqlite");
    drop(make(
        &path,
        r#"
          CREATE TABLE shown("ROWID" TEXT, oid TEXT AS ('generated') VIRTUAL, value);
          INSERT INTO shown(_rowid_, "ROWID", value) VALUES (-7, 'fake', ' 001 '), (501, 'fake', 1);
          CREATE TABLE unavailable(rowid, _ROWID_, oid, value);
          INSERT INTO unavailable VALUES (1, 2, 3, 'still found');
        "#,
    ));
    let before = fs::read(&path).unwrap();
    let binding = Binding::capture(&path).unwrap();
    let negative = key_for(&binding, "shown", 0);
    let far = key_for(&binding, "shown", 1);
    assert_eq!(negative.byte_len(), size_of::<i64>());
    assert!(matches!(negative.0, StoredKey::Rowid(-7)));
    assert!(matches!(far.0, StoredKey::Rowid(501)));
    let control = Control::default();
    let text = binding
        .read_record(&control, "shown", &negative, "value")
        .unwrap();
    let int = binding
        .read_record(&control, "shown", &far, "value")
        .unwrap();
    assert_eq!(text.column, 1);
    assert_eq!(
        text.table.rows,
        [vec![
            CellValue::String("fake".into()),
            CellValue::String(" 001 ".into())
        ]]
    );
    assert_eq!(int.table.rows[0][int.column], CellValue::Int(1));
    assert_eq!(text.witness, digest(" 001 ", false));
    assert_ne!(text.witness, digest("001", false));
    assert_eq!(int.witness, digest("1", true));
    assert_ne!(int.witness, digest("1", false));
    assert!(text.table.source_path.is_none() && text.table.db_meta.is_none());
    assert_eq!(text.table.col_count(), 2);

    binding
        .read(&control, |reader| {
            let table = reader
                .tables()
                .iter()
                .find(|table| table.name == "unavailable")
                .unwrap();
            assert_eq!(
                reader.visit_with_keys(
                    table,
                    &columns(&["value"]),
                    &control,
                    |_, cells, locator| {
                        assert_eq!(cells, [Cell::Text("still found")]);
                        assert!(locator.is_none());
                        Ok(())
                    }
                )?,
                1
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(fs::read(path).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn original_row_binds_ordered_quoted_primary_parts_with_the_actual_pk_collation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("composite.sqlite");
    drop(make(
        &path,
        r#"
          CREATE TABLE "a""b"(
            "value""text" TEXT, "first!" TEXT COLLATE NOCASE, "second.part" INTEGER,
            PRIMARY KEY ("second.part" DESC, "first!" COLLATE BINARY)
          ) WITHOUT ROWID;
          INSERT INTO "a""b" VALUES ('wrong', 'A', 99), ('  right  ', 'a', 99), ('later', 'a', 7);
        "#,
    ));
    let binding = Binding::capture(&path).unwrap();
    let key = key_for(&binding, "a\"b", 1);
    assert!(matches!(
        &key.0,
        StoredKey::Primary(values) if matches!(
            values.as_slice(), [KeyPart::Integer(99), KeyPart::Text(text)] if text == "a"
        )
    ));
    let record = binding
        .read_record(&Control::default(), "a\"b", &key, "value\"text")
        .unwrap();
    assert_eq!(record.column, 0);
    assert_eq!(
        record.table.rows[0],
        [
            CellValue::String("  right  ".into()),
            CellValue::String("a".into()),
            CellValue::Int(99)
        ]
    );
    assert_eq!(record.witness, digest("  right  ", false));
    assert!(
        binding
            .read_record(&Control::default(), "a\"b", &key, "Value\"text")
            .is_err()
    );
}

#[cfg(unix)]
#[test]
fn oversized_unsupported_or_missing_keys_do_not_suppress_search_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("limits.sqlite");
    drop(make(
        &path,
        &format!(
            "CREATE TABLE leads(k BLOB PRIMARY KEY, label TEXT) WITHOUT ROWID;
             INSERT INTO leads VALUES (x'AB', 'blob'), (1.5, 'float'), ('safe', 'text'),
                 (printf('%0{}d', 1), 'big');
             CREATE TABLE big(id INTEGER PRIMARY KEY, label TEXT, payload BLOB);
             INSERT INTO big VALUES (1, 'kept in search', zeroblob({}));",
            MAX_KEY_BYTES + 1,
            MAX_RECORD_CELL_BYTES + 1,
        ),
    ));
    let binding = Binding::capture(&path).unwrap();
    let control = Control::default();
    let mut supported = Vec::new();
    binding
        .read(&control, |reader| {
            let table = reader
                .tables()
                .iter()
                .find(|table| table.name == "leads")
                .unwrap();
            assert_eq!(
                reader.visit_with_keys(
                    table,
                    &columns(&["label"]),
                    &control,
                    |_, cells, locator| {
                        assert_eq!(
                            locator.and_then(Locator::key).is_some(),
                            cells == [Cell::Text("text")]
                        );
                        if let Some(key) = locator.and_then(Locator::key) {
                            supported.push(key);
                        }
                        Ok(())
                    }
                )?,
                4
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(supported.len(), 1);
    assert!(supported[0].byte_len() <= MAX_KEY_BYTES);
    let key = key_for(&binding, "big", 0);
    assert!(binding.read_record(&control, "big", &key, "label").is_err());
}

#[cfg(unix)]
#[test]
fn original_row_fails_closed_after_wal_change_replacement_or_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stale.sqlite");
    let writer = make(
        &path,
        "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
         CREATE TABLE leads(label); INSERT INTO leads VALUES('original');",
    );
    let binding = Binding::capture(&path).unwrap();
    let key = key_for(&binding, "leads", 0);
    let current = Control::default();
    assert!(
        binding
            .read_record(&current, "leads", &key, "label")
            .is_ok()
    );
    let control = Control::default();
    control.stop();
    assert_eq!(
        binding
            .read_record(&control, "leads", &key, "label")
            .unwrap_err()
            .to_string(),
        CANCELLED
    );

    writer
        .execute("UPDATE leads SET label='different'", [])
        .unwrap();
    assert_eq!(
        binding
            .read_record(&current, "leads", &key, "label")
            .unwrap_err()
            .to_string(),
        CHANGED
    );
    drop(writer);
    let rebound = Binding::capture(&path).unwrap();
    let latest = key_for(&rebound, "leads", 0);
    let replacement = dir.path().join("new.sqlite");
    drop(make(
        &replacement,
        "CREATE TABLE leads(label); INSERT INTO leads VALUES ('different');",
    ));
    fs::rename(replacement, &path).unwrap();
    assert_eq!(
        rebound
            .read_record(&current, "leads", &latest, "label")
            .unwrap_err()
            .to_string(),
        CHANGED
    );
}
