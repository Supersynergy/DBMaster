use super::*;

#[cfg(unix)]
fn hit(path: &Path, rowid: i64, column: &str) -> Hit {
    let path = path.canonicalize().unwrap();
    let version = origin::SourceVersion::read(&path).unwrap();
    Hit {
        path,
        table: "leads".into(),
        column: column.into(),
        value: "private-name@example.org".into(),
        role: super::super::Role::Email,
        distance: 0,
        quality: 100,
        alias_match: false,
        tab: None,
        scan_row: None,
        origin: Some(origin::Anchor::Native {
            rowid,
            digest: "synthetic-digest".into(),
            version,
        }),
        context: Default::default(),
        namespace: None,
        rule_mask: 0,
    }
}

#[cfg(unix)]
fn context(paths: &[&Path], term: &str) -> SearchContext {
    let paths = paths.iter().map(|p| p.canonicalize().unwrap()).collect();
    SearchContext::capture(
        &paths,
        term,
        &FieldScope::default(),
        &Default::default(),
        None,
    )
    .unwrap()
}

#[cfg(unix)]
#[test]
fn same_source_row_cannot_be_both_candidates_even_with_different_proofs() {
    let src = tempfile::NamedTempFile::new().unwrap();
    let first = hit(src.path(), 42, "email");
    let other_proof = hit(src.path(), 42, "alternate_email");
    let ctx = context(&[src.path()], "name");
    assert!(Pair::prove(&[&first], &[&other_proof], &ctx).is_none());
    let other_row = hit(src.path(), 43, "email");
    let genuine = Pair::prove(&[&first, &other_proof], &[&other_row], &ctx).unwrap();
    let flipped = Pair::prove(&[&other_row], &[&other_proof, &first], &ctx).unwrap();
    assert_eq!(genuine.id, flipped.id);
    assert_ne!(genuine.reversed, flipped.reversed);
    let another = context(&[src.path()], "other name");
    assert_ne!(
        genuine.id,
        Pair::prove(&[&first, &other_proof], &[&other_row], &another)
            .unwrap()
            .id
    );

    let mut loaded = other_row.clone();
    loaded.tab = Some(123);
    assert!(Pair::prove(&[&first], &[&loaded], &ctx).is_none());
}

#[cfg(unix)]
#[test]
fn expanded_source_scope_aliases_and_field_mapping_never_reuse_the_old_decision() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let additional = tempfile::NamedTempFile::new().unwrap();
    let [a, b] = [hit(file.path(), 1, "email"), hit(file.path(), 2, "email")];
    let single = context(&[file.path()], "firm name");
    let id = Pair::prove(&[&a], &[&b], &single).unwrap().id;
    let expanded = context(&[file.path(), additional.path()], "firm name");
    assert_ne!(Pair::prove(&[&a], &[&b], &expanded).unwrap().id, id);

    let paths = [file.path().canonicalize().unwrap()].into_iter().collect();
    let alias = aliases::Expansion {
        canonical: "Firm Name".into(),
        keys: vec!["firmname".into()],
        blocked: 0,
    };
    let scope = FieldScope::default();
    let mut maps = mapping::Mappings::default();
    let aliased = SearchContext::capture(&paths, "firm name", &scope, &maps, Some(&alias)).unwrap();
    assert_ne!(Pair::prove(&[&a], &[&b], &aliased).unwrap().id, id);
    maps.import_native(
        mapping::TableKey::native(&a.path, "main", "leads"),
        [("email".into(), mapping::Rule::Email)]
            .into_iter()
            .collect(),
        Default::default(),
    );
    let remapped = SearchContext::capture(&paths, "firm name", &scope, &maps, None).unwrap();
    assert_ne!(Pair::prove(&[&a], &[&b], &remapped).unwrap().id, id);
}

#[cfg(unix)]
#[test]
fn a_new_wal_or_file_version_cannot_reuse_a_saved_decision() {
    let src = tempfile::tempdir().unwrap();
    let path = src.path().join("source.duckdb");
    fs::write(&path, "original fixture").unwrap();
    let [a, b] = [hit(&path, 4, "email"), hit(&path, 12, "email")];
    let ctx = context(&[&path], "private-name@example.org");
    let pair = Pair::prove(&[&a], &[&b], &ctx).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::at(Some(dir.path().into()));
    assert!(store.save(&pair, Verdict::Neither));
    let entry = fs::read_to_string(dir.path().join(FILENAME)).unwrap();
    assert!(!entry.contains(&a.value));
    assert!(!entry.contains(&*a.path.to_string_lossy()));
    assert!(!entry.contains("synthetic-digest"));
    fs::write(path.with_extension("duckdb.wal"), "new WAL fixture").unwrap();
    assert!(!pair.fresh());
    assert!(Pair::prove(&[&a], &[&b], &ctx).is_none());
    assert!(!store.save(&pair, Verdict::First));
    assert_eq!(store.get(&pair.id), Some(Verdict::Neither));

    let [a2, b2] = [hit(&path, 4, "email"), hit(&path, 12, "email")];
    let new_ctx = context(&[&path], "private-name@example.org");
    let new_pair = Pair::prove(&[&a2], &[&b2], &new_ctx).unwrap();
    assert_ne!(pair.id, new_pair.id);
    assert_eq!(store.get(&new_pair.id), None);
    assert!(store.remove(&pair.id));
    assert!(read(&dir.path().join(FILENAME)).unwrap().is_empty());
}

#[test]
fn concurrent_edits_preserve_unrelated_records_and_never_blindly_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILENAME);
    let ida = "a".repeat(64);
    let idb = "b".repeat(64);
    let mut first = Store::at(Some(dir.path().into()));
    let mut second = Store::at(Some(dir.path().into()));
    assert!(first.change(&ida, Some(Verdict::First)));
    assert!(second.change(&idb, Some(Verdict::Neither)));
    assert_eq!(read(&path).unwrap().len(), 2);

    let mut other = Store::at(Some(dir.path().into()));
    assert!(other.change(&ida, Some(Verdict::Second)));
    assert!(!second.remove(&ida));
    assert!(!second.available);
    assert_eq!(read(&path).unwrap()[&ida].verdict, Verdict::Second);
    second.reload();
    assert!(second.remove(&ida));
    let actual = read(&path).unwrap();
    assert!(!actual.contains_key(&ida));
    assert_eq!(actual[&idb].verdict, Verdict::Neither);
}

#[test]
fn unsupported_or_corrupt_journal_is_preserved() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILENAME);
    for bytes in [b"broken".as_slice(), br#"{"version":2,"entries":[]}"#] {
        fs::write(&path, bytes).unwrap();
        let mut store = Store::at(Some(dir.path().into()));
        assert!(!store.available);
        assert!(!store.change(&"a".repeat(64), Some(Verdict::Neither)));
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[cfg(unix)]
#[test]
fn journal_never_overwrites_a_symbolic_link_target() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("unrelated");
    let path = dir.path().join(FILENAME);
    fs::write(&target, b"keep").unwrap();
    std::os::unix::fs::symlink(&target, &path).unwrap();
    let mut store = Store::at(Some(dir.path().into()));
    assert!(!store.available);
    assert!(!store.change(&"a".repeat(64), Some(Verdict::Neither)));
    assert_eq!(fs::read(&target).unwrap(), b"keep");
    assert_eq!(fs::read_link(path).unwrap(), target);
}

#[cfg(unix)]
#[test]
fn sqlite_composite_decisions_are_opaque_and_wal_changes_invalidate_them() {
    use super::super::{Control, run_scoped};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private-fixture.sqlite");
    let writer = rusqlite::Connection::open(&path).unwrap();
    writer.execute_batch(
        "PRAGMA journal_mode=WAL;
         CREATE TABLE prospects (tenant INTEGER, external_key TEXT, email TEXT, alternate_email TEXT,
             PRIMARY KEY (tenant, external_key)) WITHOUT ROWID;
         INSERT INTO prospects VALUES
             (41, 'internal-witness-a', 'same-test@example.org', 'same-test@example.org'),
             (42, 'internal-witness-a', 'same-test@example.org', 'same-test@example.org');",
    ).unwrap();
    let query = "same-test@example.org";
    let mut maps = mapping::Mappings::default();
    maps.import_native(
        mapping::TableKey::native(&path.canonicalize().unwrap(), "main", "prospects"),
        BTreeMap::from([("alternate_email".into(), mapping::Rule::Email)]),
        Default::default(),
    );
    let search = || {
        run_scoped(
            vec![path.clone()],
            query,
            &Control::default(),
            &Default::default(),
            &maps,
            None,
            |_| {},
        )
        .unwrap()
    };
    let mut snapshot = search();
    assert!(snapshot.finished && snapshot.errors.is_empty());
    assert_eq!(snapshot.hits.len(), 4);
    let context = snapshot.decision_context.as_ref().unwrap();
    let first = &snapshot.hits[0];
    let Some(origin::Anchor::Sqlite(anchor)) = &first.origin else {
        panic!("no SQLite witness")
    };
    let (a, b): (Vec<_>, Vec<_>) = snapshot.hits.iter().partition(|hit| {
        matches!(&hit.origin, Some(origin::Anchor::Sqlite(other)) if anchor.same_record(other))
    });
    assert_eq!((a.len(), b.len()), (2, 2));
    assert!(Pair::prove(&[a[0]], &[a[1]], context).is_none());
    let pair = Pair::prove(&a, &b, context).unwrap();
    let reverse = Pair::prove(&b, &a, context).unwrap();
    assert_eq!(pair.id, reverse.id);
    assert_ne!(pair.reversed, reverse.reversed);

    let profile = tempfile::tempdir().unwrap();
    let mut store = Store::at(Some(profile.path().into()));
    assert!(store.save(&pair, Verdict::Neither));
    let journal = fs::read_to_string(profile.path().join(FILENAME)).unwrap();
    assert!(!journal.contains(query));
    assert!(!journal.contains("internal-witness-a"));
    assert!(!journal.contains("private-fixture"));
    assert!(!journal.contains("alternate_email"));

    // Keep the writer open: this change reaches the WAL but not the main DB.
    let before = fs::read(&path).unwrap();
    writer
        .execute(
            "INSERT INTO prospects VALUES (44, 'unrelated', 'other@example.org', NULL)",
            [],
        )
        .unwrap();
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(!pair.fresh());
    assert!(Pair::prove(&a, &b, context).is_none());
    assert!(!store.save(&pair, Verdict::First));
    snapshot.deliver_native(None);
    assert!(snapshot.decision_context.is_none() && snapshot.hits.is_empty());

    let new = search();
    let new_context = new.decision_context.as_ref().unwrap();
    let first = &new.hits[0];
    let Some(origin::Anchor::Sqlite(first_anchor)) = &first.origin else {
        panic!("no SQLite witness")
    };
    let (a, b): (Vec<_>, Vec<_>) = new.hits.iter().partition(|hit| {
        matches!(&hit.origin, Some(origin::Anchor::Sqlite(other)) if first_anchor.same_record(other))
    });
    let updated = Pair::prove(&a, &b, new_context).unwrap();
    assert_ne!(pair.id, updated.id);
    assert!(store.get(&updated.id).is_none());
    assert!(store.remove(&pair.id));
    assert!(read(&profile.path().join(FILENAME)).unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn sqlite_decisions_are_fenced_by_aliases_even_for_sources_without_matches() {
    use super::super::{Control, NativeInputs, NativeKind, run_scoped};
    let d = tempfile::tempdir().unwrap();
    let main = d.path().join("main.sqlite");
    rusqlite::Connection::open(&main)
        .unwrap()
        .execute_batch(
            "CREATE TABLE leads (email TEXT);
         INSERT INTO leads VALUES ('same-test@example.org'), ('same-test@example.org');",
        )
        .unwrap();
    let other = d.path().join("other.sqlite");
    rusqlite::Connection::open(&other)
        .unwrap()
        .execute_batch("CREATE TABLE leads (email TEXT)")
        .unwrap();
    let alias = d.path().join("alias.sqlite");
    std::os::unix::fs::symlink(&other, &alias).unwrap();
    let paths = vec![main.canonicalize().unwrap(), other.canonicalize().unwrap()];
    let aliases = BTreeMap::from([(
        paths[1].clone(),
        (NativeKind::Sqlite, BTreeSet::from([alias.clone()])),
    )]);
    let results = run_scoped(
        NativeInputs {
            paths,
            native_aliases: aliases,
        },
        "same-test@example.org",
        &Control::default(),
        &Default::default(),
        &Default::default(),
        None,
        |_| {},
    )
    .unwrap();
    let context = results.decision_context.as_ref().unwrap();
    let [a, b] = results.hits.as_slice() else {
        panic!("expected exactly two results")
    };
    let pair = Pair::prove(&[a], &[b], context).unwrap();
    std::fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(&main, &alias).unwrap();
    assert!(!pair.fresh());
    assert!(Pair::prove(&[a], &[b], context).is_none());

    std::fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(&other, &alias).unwrap();
    assert!(pair.fresh());
    let replacement = d.path().join("replacement.sqlite");
    fs::copy(&main, &replacement).unwrap();
    fs::rename(replacement, &main).unwrap();
    assert!(
        !pair.fresh(),
        "identical bytes at a new inode must invalidate the choice"
    );
}

#[cfg(unix)]
pub(in crate::app::multi_search::lead_lookup) fn projected_decision_workbook()
-> (tempfile::TempDir, PathBuf) {
    use rust_xlsxwriter::{Formula, Workbook};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("prospects.xlsx");
    let mut book = Workbook::new();
    for (name, formula) in [("North", false), ("South", true)] {
        let sheet = book.add_worksheet();
        sheet.set_name(name).unwrap();
        sheet.write_string(0, 0, "email").unwrap();
        sheet.write_string(0, 1, "company_name").unwrap();
        sheet.write_string(12, 1, "Martha Corp").unwrap();
        if formula {
            sheet
                .write_formula(
                    12,
                    0,
                    Formula::new("=\"not evaluated\"").set_result("same@example.org"),
                )
                .unwrap();
        } else {
            sheet.write_string(12, 0, "same@example.org").unwrap();
        }
    }
    book.save(&path).unwrap();
    (dir, path.canonicalize().unwrap())
}

#[cfg(unix)]
#[test]
fn projected_decisions_bind_distinct_rows_across_parquet_and_excel_and_discard_replacements() {
    use super::super::{Control, run_search, tests::parquet_lead_fixture};
    let (_pq, parquet) = parquet_lead_fixture();
    let (_xls, excel) = projected_decision_workbook();
    let query = "same@example.org";
    let search = || {
        run_search(
            vec![parquet.clone(), excel.clone()],
            query,
            &Control::default(),
            |_| {},
        )
        .unwrap()
    };
    let mut snapshot = search();
    assert!(snapshot.finished && snapshot.errors.is_empty());
    let ctx = snapshot.decision_context.as_ref().unwrap();
    let mut parquet_hits = Vec::new();
    let mut sheets = Vec::new();
    for hit in &snapshot.hits {
        match hit.origin {
            Some(origin::Anchor::Parquet(_)) => parquet_hits.push(hit),
            Some(origin::Anchor::Xlsx(_)) => sheets.push(hit),
            _ => panic!("missing projected original row"),
        }
    }
    assert_eq!((parquet_hits.len(), sheets.len()), (2, 2));
    // Parquet hits are at equal row offsets in different row groups.
    assert!(Pair::prove(&[parquet_hits[0]], &[parquet_hits[1]], ctx).is_some());
    // Excel hits are at the same physical row but on different sheets.
    assert!(Pair::prove(&[sheets[0]], &[sheets[1]], ctx).is_some());
    let mut incorrectly_named = sheets[0].clone();
    incorrectly_named.table = sheets[1].table.clone();
    assert!(Pair::prove(&[&incorrectly_named], &[parquet_hits[0]], ctx).is_none());
    let pair = Pair::prove(&[sheets[0]], &[parquet_hits[0]], ctx).unwrap();
    let reversed = Pair::prove(&[parquet_hits[0]], &[sheets[0]], ctx).unwrap();
    assert_eq!(pair.id, reversed.id);
    assert_ne!(pair.reversed, reversed.reversed);

    let profile = tempfile::tempdir().unwrap();
    let mut store = Store::at(Some(profile.path().into()));
    assert!(store.save(&pair, Verdict::Neither));
    let journal = fs::read_to_string(profile.path().join(FILENAME)).unwrap();
    assert!(!journal.contains(query));
    assert!(!journal.contains("North"));
    assert!(!journal.contains("South"));
    assert!(!journal.contains("prospects"));
    assert_eq!(
        Store::at(Some(profile.path().into())).get(&reversed.id),
        Some(Verdict::Neither)
    );

    let replaced_parquet = parquet.with_extension("replacement");
    fs::copy(&parquet, &replaced_parquet).unwrap();
    fs::rename(replaced_parquet, &parquet).unwrap();
    assert!(!pair.fresh());
    assert!(!store.save(&pair, Verdict::First));
    snapshot.deliver_native(None);
    assert!(snapshot.decision_context.is_none());

    let new = search();
    let ctx = new.decision_context.as_ref().unwrap();
    let (a, b) = (
        new.hits
            .iter()
            .find(|h| matches!(h.origin, Some(origin::Anchor::Parquet(_))))
            .unwrap(),
        new.hits
            .iter()
            .find(|h| matches!(h.origin, Some(origin::Anchor::Xlsx(_))))
            .unwrap(),
    );
    let current = Pair::prove(&[b], &[a], ctx).unwrap();
    assert_ne!(pair.id, current.id);
    assert!(store.get(&current.id).is_none());

    let replaced_excel = excel.with_extension("replacement");
    fs::copy(&excel, &replaced_excel).unwrap();
    fs::rename(replaced_excel, &excel).unwrap();
    assert!(!current.fresh());
    assert!(store.remove(&pair.id));
    assert!(read(&profile.path().join(FILENAME)).unwrap().is_empty());
}
