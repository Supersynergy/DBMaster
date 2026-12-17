use super::*;
use super::super::{FieldScope, OctaApp, Role, SourceKey, batch, jsonl_origin, mapping, origin, run_search, run_scoped};

#[test]
fn jsonl_catalogue_is_complete_and_numeric_identifiers_are_literal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("export.NDJSON");
    let original = concat!(
        "\u{feff}{\"id\":900719925474099312345678, \"company\":{\"name\":\"North Ridge\"}}\r\n",
        "\r\n",
        "{\"id\":\"0007\", \"company.name\":\"West\", \"email\":\"new@example.invalid\", \"ignored\":[1,2]}\n",
        "{\"id\":9e6, \"full_name\":\"A Person\"}",
    );
    std::fs::write(&path, original).unwrap();
    assert!(candidate(&path));
    let source = Binding::capture(&path, None).unwrap();
    let control = Control::default();
    let fields = source.fields(&control).unwrap();
    assert_eq!(fields, ["company.name", "company\\.name", "email", "full_name", "id", "ignored"]);
    let mut ids = Vec::new();
    source.visit(&control, &["id".into()], |ordinal, cells, position, raw| {
        assert_eq!(&original.as_bytes()[position.start as usize..position.start as usize + position.len], raw);
        assert_eq!(source.original(&control, position, &digest(raw))?["id"], cells[0]);
        ids.push((ordinal, cells[0].clone()));
        Ok(())
    }).unwrap();
    assert_eq!(ids, [
        (0, Cell::Integer("900719925474099312345678".into())),
        (1, Cell::Text("0007".into())),
        (2, Cell::Unsupported("9e6".into())),
    ]);
}

#[test]
fn jsonl_rejects_bad_late_rows_duplicates_and_unbounded_records() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("broken.jsonl");
    let control = Control::default();
    for invalid in [
        "{\"id\":\"first\",\"id\":\"second\"}",
        "{\"lead\":{\"id\":\"first\",\"id\":\"second\"}}",
        "{\"id\":01}",
        "[{\"id\":1}]",
    ] {
        std::fs::write(&path, format!("{{\"id\":\"earlier\"}}\n{invalid}\n")).unwrap();
        let source = Binding::capture(&path, None).unwrap();
        assert!(source.fields(&control).is_err());
    }
    std::fs::write(&path, vec![b' '; LINE_LIMIT + 1]).unwrap();
    let source = Binding::capture(&path, None).unwrap();
    assert!(source.fields(&control).is_err());
    let invalid = run_search(vec![path.clone()], "missing", &Control::default(), |_| {}).unwrap();
    assert!(invalid.hits.is_empty());
    let bound_path = path.canonicalize().unwrap();
    assert!(invalid.native_failed.contains(&(bound_path.clone(), "broken.jsonl".into())),
        "a malformed file must be recorded as a failed source table");
    assert!(!invalid.native_unmatched.iter().any(|(path, _)| path == &bound_path));
    let mut app = OctaApp::new(vec![], Default::default(), dbmaster::ui::settings::IconVariant::Rose);
    let ctx = egui::Context::default();
    app.open_lead_batch(&ctx);
    let lead = &mut app.multi_search.lead;
    lead.batch.draft = "missing".into();
    lead.batch.mode = batch::Mode::Exact;
    let key = SourceKey::Native(bound_path.clone());
    lead.start_batch_request(vec![bound_path], vec![], FieldScope::default(),
        BTreeSet::from([key]), &app.tabs, ctx.clone()).unwrap();
    super::super::tests::wait_lead(&mut app, &ctx);
    let batch = app.multi_search.lead.batch.result.as_ref().unwrap();
    assert_eq!(batch.summary(0).status, batch::Status::Unchecked);
    assert!(batch.summary(0).partial);

    std::fs::write(&path, "{\"id\":\"visible\"}\n").unwrap();
    let bound = Binding::capture(&path, None).unwrap();
    assert_eq!(bound.fields(&Control::default()).unwrap(), ["id"]);
    std::fs::write(&path, "{\"id\":\"altered\"}\n").unwrap();
    assert!(!bound.unchanged());
    assert!(bound.fields(&control).is_err());
}

#[test]
fn jsonl_searches_all_objects_with_exact_first_and_verified_originals() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let json = root.join("leads.jsonl");
    let duck = root.join("crm.duckdb");
    let original = concat!(
        "{\"id\":900719925474099312345678,\"person\":{\"name\":\"Maria Adler\"}}\n",
        "{\"id\":\"0007\",\"email\":\" West@Example.Invalid \",\"company\":{\"name\":\"North Bridge\"}}\n",
        "{\"id\":\"007\",\"full_name\":\"Elena Example\"}\n",
    );
    std::fs::write(&json, original).unwrap();
    super::super::Connection::open(&duck).unwrap().execute_batch(
        "CREATE TABLE leads AS SELECT 'Nort Bridge' AS id, 'Other' AS company_name"
    ).unwrap();
    let input = vec![duck.clone(), json.clone()];
    let names = run_search(input.clone(), "Nort Bridge", &Control::default(), |_| {}).unwrap();
    assert_eq!(names.hits[0].role, Role::Id);
    assert_eq!(names.hits[0].path, duck);
    let alternative = names.hits.iter().find(|h| h.path == json && h.role == Role::Company).unwrap();
    assert_eq!(alternative.distance, 1);
    let Some(origin::Anchor::Jsonl(bookmark)) = &alternative.origin else {
        panic!("unopened JSONL did not provide an original proof");
    };
    let row = jsonl_origin::test_read(bookmark, &alternative.column).unwrap();
    let col = row.columns.iter().position(|c| c.name == "id").unwrap();
    assert_eq!(row.get(0, col).unwrap().to_string(), "0007");

    let out = run_search(input.clone(), "900719925474099312345678", &Control::default(), |_| {}).unwrap();
    assert_eq!(out.hits.len(), 1);
    assert_eq!(out.hits[0].role, Role::Id);
    assert_eq!(out.hits[0].value, "900719925474099312345678");
    assert!(out.decision_context.is_none());

    let mut app = OctaApp::new(vec![], Default::default(), dbmaster::ui::settings::IconVariant::Rose);
    let ctx = egui::Context::default();
    app.open_lead_batch(&ctx);
    let lead = &mut app.multi_search.lead;
    lead.batch.draft = "west@example.invalid\n0007\nMaria Adlre".into();
    lead.batch.mode = batch::Mode::Mixed;
    lead.start_batch_request(input, vec![], FieldScope::default(),
        BTreeSet::from([SourceKey::Native(json.clone()), SourceKey::Native(duck)]),
        &app.tabs, ctx.clone()).unwrap();
    super::super::tests::wait_lead(&mut app, &ctx);
    let result = app.multi_search.lead.batch.result.as_ref().unwrap();
    assert_eq!(result.summary(0).hits[0].role, Role::Email);
    assert_eq!(result.summary(1).hits[0].value, "0007");
    let person = result.summary(2);
    assert!(person.hits.iter().chain(&person.suggestions)
        .any(|h| h.role == Role::Person && h.path == json && h.distance == 1));
    std::fs::write(&json, original.replace("0007", "9997")).unwrap();
    assert!(jsonl_origin::test_read(bookmark, &alternative.column).is_err());
}

#[test]
fn jsonl_registered_source_opens_a_read_only_proof_and_revokes_it_on_removal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("export.ndjson");
    std::fs::write(&path, r#"{"id":"0007","email":"record@example.invalid"}"#).unwrap();
    let mut app = OctaApp::new(vec![], Default::default(), dbmaster::ui::settings::IconVariant::Rose);
    let ctx = egui::Context::default();
    app.multi_search.lead.add_direct_files(vec![path.clone()]);
    let (sources, _, native_aliases) = super::super::lead_sources(&app);
    let key = SourceKey::Native(path.clone());
    assert_eq!(sources.keys().collect::<Vec<_>>(), [&key]);
    assert!(app.tabs.iter().all(|tab| tab.table.col_count() == 0));
    let out = run_scoped(super::super::NativeInputs { paths: vec![path.clone()], native_aliases },
        "record@example.invalid", &Control::default(), &FieldScope::default(),
        &mapping::Mappings::default(), None, |_| {}).unwrap();
    assert_eq!(out.hits.len(), 1);
    assert!(super::super::contact::Offer::single(&out, "record@example.invalid").is_none());
    app.begin_lead_origin(out.hits[0].clone());
    assert!(app.multi_search.lead.jsonl_origin.is_some());
    app.multi_search.lead.direct_files.remove(&path);
    ctx.run_ui(Default::default(), |ui| app.poll_lead_origin(ui.ctx())).textures_delta.clear();
    assert!(app.multi_search.lead.jsonl_origin.is_none());
    assert_eq!(app.multi_search.lead.origin_error.as_deref(), Some(super::super::direct_source_unavailable()));
}

#[test]
fn jsonl_keeps_typed_text_and_original_non_search_values_distinct() {
    use dbmaster::data::CellValue;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("typed.jsonl");
    std::fs::write(&path, concat!(
        r#"{"id":"7","company_name":"True","tags":["VIP"],"score":1.5,"note":null}"#, "\n",
        r#"{"id":"8","company_name":"2026-12-03"}"#, "\n",
    )).unwrap();
    let scope = FieldScope {
        target: Some(super::super::details::Facet::Company),
        ..Default::default()
    };
    for term in ["True", "2026-12-03"] {
        let out = run_scoped(vec![path.clone()], term, &Control::default(),
            &scope, &mapping::Mappings::default(), None, |_| {}).unwrap();
        assert!(out.errors.is_empty());
        let hit = out.hits.iter().find(|h| h.role == Role::Company && h.distance == 0)
            .expect("typed string was incorrectly inferred as a different type");
        let Some(origin::Anchor::Jsonl(bookmark)) = &hit.origin else { panic!("no original proof"); };
        let row = jsonl_origin::test_read(bookmark, &hit.column).unwrap();
        if term == "True" {
            let at = |key| row.columns.iter().position(|c| c.name == key).unwrap();
            assert_eq!(row.get(0, at("tags")), Some(&CellValue::Nested(r#"["VIP"]"#.into())));
            assert_eq!(row.get(0, at("score")), Some(&CellValue::Nested("1.5".into())));
            assert_eq!(row.get(0, at("note")), Some(&CellValue::Null));
        }
    }
}

#[test]
#[ignore = "synthetic JSONL throughput and original-row benchmark"]
fn benchmark_synthetic_jsonl_leads() {
    use std::{io::{BufWriter, Write}, time::Instant};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap().join("benchmark.jsonl");
    let rows = 200_000;
    let mut writer = BufWriter::new(File::create(&path).unwrap());
    for id in 0..rows {
        writeln!(&mut writer, r#"{{"id":{id},"company_name":"Example Group","email":"record{id}@example.invalid"}}"#).unwrap();
    }
    writer.flush().unwrap();
    drop(writer);
    let start = Instant::now();
    let out = run_scoped(vec![path.clone()], "record199999@example.invalid", &Control::default(),
        &FieldScope::default(), &mapping::Mappings::default(), None, |_| {}).unwrap();
    assert!(out.errors.is_empty());
    assert_eq!(out.hits.len(), 1);
    assert_eq!(out.hits[0].scan_row, Some(rows - 1));
    let elapsed = start.elapsed().as_millis();
    let Some(origin::Anchor::Jsonl(bookmark)) = &out.hits[0].origin else { panic!("no benchmark proof"); };
    let proof = jsonl_origin::test_read(bookmark, "email").unwrap();
    assert_eq!(proof.row_count(), 1);
    println!("synthetic_jsonl records={rows} elapsed_ms={elapsed} original_reread=1");
}
