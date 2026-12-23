use super::*;
use crate::app::multi_search::lead_lookup::{
    Control, Event, FieldScope, LeadLookup, OctaApp, batch, mapping, run_scoped,
};

fn state(ledger: &Ledger, source: &SourceKey, table: Option<&str>, stage: Stage) -> Option<State> {
    ledger
        .view()?
        .rows
        .iter()
        .find(|row| row.source == *source && row.relation.as_deref() == table && row.stage == stage)
        .map(|row| row.entry.state)
}

#[test]
fn cancelled_coverage_distinguishes_checked_active_and_not_reached_and_ignores_late_updates() {
    let source = Path::new("source.sqlite");
    let file = SourceKey::Native(source.into());
    let control = Arc::new(Control::default());
    let ledger = Arc::clone(&control.coverage);
    ledger.native_plan(Stage::Exact, source);
    ledger.native_catalog(Stage::Exact, source, &["first".into()]);
    ledger.native_table(Stage::Exact, source, "first", State::Checked);
    ledger.native_plan(Stage::Similar, source);
    ledger.native_catalog(Stage::Similar, source, &["first".into(), "second".into()]);
    ledger.native_table(Stage::Similar, source, "first", State::Running);
    let unrelated = Path::new("not-opened.xlsx");
    ledger.native_plan(Stage::Similar, unrelated);
    ledger.loaded_plan(Stage::Similar, 2, "Third tab");
    let (tx, rx) = std::sync::mpsc::channel::<Event>();
    let mut lead = LeadLookup::default();
    lead.coverage = Some(Arc::clone(&ledger));
    lead.control = Some(Arc::clone(&control));
    lead.rx = Some(rx);
    lead.cancel_search();
    assert!(control.stopped());
    assert!(tx.send(Event::StopFeed).is_err());
    ledger.native_table(Stage::Similar, source, "first", State::Checked);
    ledger.native_catalog(Stage::Similar, unrelated, &["invented".into()]);
    ledger.invalidate(&file);
    assert!(ledger.view().unwrap().interrupted);
    assert_eq!(
        state(&ledger, &file, Some("first"), Stage::Exact),
        Some(State::Checked)
    );
    assert_eq!(
        state(&ledger, &file, Some("first"), Stage::Similar),
        Some(State::Interrupted)
    );
    assert_eq!(
        state(&ledger, &file, Some("second"), Stage::Similar),
        Some(State::NotReached)
    );
    assert_eq!(
        state(
            &ledger,
            &SourceKey::Native(unrelated.into()),
            None,
            Stage::Similar
        ),
        Some(State::NotReached)
    );
    assert_eq!(
        state(&ledger, &SourceKey::Loaded(2), None, Stage::Similar),
        Some(State::NotReached)
    );
}

#[test]
fn coverage_source_failure_does_not_invent_a_scan_and_restart_drops_previous_round() {
    let path = Path::new("db.duckdb");
    let source = SourceKey::Native(path.into());
    let ledger = Ledger::default();
    ledger.native_plan(Stage::Exact, path);
    ledger.native_catalog(Stage::Exact, path, &["a".into(), "b".into(), "c".into()]);
    ledger.native_table(Stage::Exact, path, "a", State::Checked);
    ledger.native_table(Stage::Exact, path, "b", State::Running);
    ledger.native_failure(Stage::Exact, path);
    assert_eq!(
        state(&ledger, &source, Some("a"), Stage::Exact),
        Some(State::Checked)
    );
    assert_eq!(
        state(&ledger, &source, Some("b"), Stage::Exact),
        Some(State::Failed)
    );
    assert_eq!(
        state(&ledger, &source, Some("c"), Stage::Exact),
        Some(State::Queued)
    );
    ledger.restart();
    assert_eq!(state(&ledger, &source, Some("a"), Stage::Exact), None);
    assert_eq!(
        state(&ledger, &source, None, Stage::Exact),
        Some(State::Queued)
    );
    ledger.native_failure(Stage::Exact, path);
    ledger.complete();
    assert_eq!(
        state(&ledger, &source, None, Stage::Exact),
        Some(State::Failed)
    );
}

#[test]
fn sqlite_table_coverage_reports_scan_failures_even_without_hits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coverage.sqlite");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE a_hit (id TEXT, company_name TEXT);
         INSERT INTO a_hit VALUES ('1', 'Martha Corp');
         CREATE TABLE b_unreadable (id TEXT, company_name TEXT);
         INSERT INTO b_unreadable VALUES ('2', CAST(x'FF' AS TEXT));
         CREATE TABLE c_no_match (id TEXT, company_name TEXT);
         INSERT INTO c_no_match VALUES ('3', 'Unrelated');
         CREATE TABLE d_no_columns (notes TEXT);
         INSERT INTO d_no_columns VALUES ('Marhta Corp');",
    )
    .unwrap();
    drop(db);
    let path = path.canonicalize().unwrap();
    let before = std::fs::read(&path).unwrap();
    let control = Control::default();
    let out = run_scoped(
        vec![path.clone()],
        "Marhta Corp",
        &control,
        &FieldScope::default(),
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert!(out.finished);
    assert!(
        out.hits
            .iter()
            .any(|hit| hit.table == "main.\"a_hit\"" && hit.distance == 1)
    );
    assert!(
        out.hits
            .iter()
            .all(|hit| hit.table != "main.\"b_unreadable\"")
    );
    let source = SourceKey::Native(path.clone());
    let lookup = |table, stage| state(&control.coverage, &source, Some(table), stage);
    assert_eq!(
        lookup("main.\"b_unreadable\"", Stage::Exact),
        Some(State::Checked)
    );
    assert_eq!(
        lookup("main.\"a_hit\"", Stage::Similar),
        Some(State::Checked)
    );
    assert_eq!(
        lookup("main.\"b_unreadable\"", Stage::Similar),
        Some(State::Failed)
    );
    assert_eq!(
        lookup("main.\"c_no_match\"", Stage::Similar),
        Some(State::Checked)
    );
    assert_eq!(
        lookup("main.\"d_no_columns\"", Stage::Similar),
        Some(State::Skipped)
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
}

#[test]
fn duckdb_batch_coverage_distinguishes_empty_result_and_skipped_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coverage.duckdb");
    let db = duckdb::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE ok (id VARCHAR); INSERT INTO ok VALUES ('missing_other_id');
         CREATE TABLE no_fields (notes VARCHAR); INSERT INTO no_fields VALUES ('lookup_id');",
    )
    .unwrap();
    drop(db);
    let path = path.canonicalize().unwrap();
    let request = batch::Request::in_mode("lookup_id", batch::Mode::Exact).unwrap();
    let search = batch::ColumnSearch {
        request: &request,
        fuzzy: None,
    };
    let control = Control::default();
    let lanes = batch::native_planned(
        vec![path.clone()],
        &search,
        &control,
        &FieldScope::default(),
        &mapping::Mappings::default(),
    );
    let source = SourceKey::Native(path);
    for (table, expected) in [
        ("\"main\".\"ok\"", State::Checked),
        ("\"main\".\"no_fields\"", State::Skipped),
    ] {
        assert_eq!(
            state(&control.coverage, &source, Some(table), Stage::Batch),
            Some(expected)
        );
    }
    let outcome = batch::ResultSet {
        request: Arc::new(request),
        lanes,
    };
    assert_eq!(outcome.summary(0).status, batch::Status::Missing);
}

#[test]
fn keyboard_opens_phase_coverage_and_renders_failure_with_no_result_rows() {
    use egui::accesskit::{Action, ActionRequest, TreeId};

    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let ledger = Arc::new(Ledger::default());
    let path = Path::new("local-test.sqlite");
    let failed = "fixture-failed-table";
    ledger.native_catalog(Stage::Similar, path, &[failed.into()]);
    ledger.native_table(Stage::Similar, path, failed, State::Failed);
    ledger.complete();
    app.multi_search.lead.coverage = Some(ledger);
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
    let title = t("lead_coverage.title");
    let initial = frame(&mut app, vec![]);
    let header = initial
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| {
            node.label() == Some(title.as_str()) && node.supports_action(Action::Focus)
        })
        .expect("focusable coverage header")
        .0;
    let focused = frame(
        &mut app,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            target_tree: TreeId::ROOT,
            target_node: header,
            data: None,
            action: Action::Focus,
        })],
    );
    assert_eq!(
        focused.platform_output.accesskit_update.unwrap().focus,
        header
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
    ctx.all_styles_mut(|style| style.animation_time = 0.0);
    let out = frame(&mut app, vec![]);
    let failed_status = t("lead_coverage.failed");
    assert!(
        out.shapes
            .iter()
            .any(|shape| matches!(&shape.shape, egui::Shape::Text(text)
        if text.galley.text().contains(failed) && text.galley.text().contains(&failed_status)))
    );
    assert!(app.multi_search.lead.snapshot.hits.is_empty());
}

#[test]
fn finalized_coverage_is_withdrawn_after_a_loaded_edit_or_native_write() {
    use crate::app::multi_search::lead_lookup::loaded::Target;
    use dbmaster::data::CellValue;

    let dir = tempfile::tempdir().unwrap();
    let csv = dir.path().join("local.csv");
    std::fs::write(&csv, "id,company\nA,Example\n").unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.load_file(csv);
    let id = app.tabs[0].id.0;
    let ledger = Arc::new(Ledger::default());
    let target = Target::from_tab(&app.tabs[0], &mapping::Mappings::default());
    target.plan_coverage(&ledger, Stage::Exact);
    ledger.loaded(Stage::Exact, id, State::Checked);

    let path = dir.path().join("file.sqlite");
    let writer = rusqlite::Connection::open(&path).unwrap();
    writer
        .execute_batch("CREATE TABLE a(id TEXT); INSERT INTO a VALUES ('test');")
        .unwrap();
    drop(writer);
    let path = path.canonicalize().unwrap();
    let control = Control::default();
    let snapshot = run_scoped(
        vec![path.clone()],
        "test",
        &control,
        &FieldScope::default(),
        &mapping::Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert!(snapshot.finished);
    control.coverage.complete();
    assert_eq!(
        state(
            &control.coverage,
            &SourceKey::Native(path.clone()),
            Some("main.\"a\""),
            Stage::Exact
        ),
        Some(State::Checked)
    );
    let writer = rusqlite::Connection::open(&path).unwrap();
    writer.execute("UPDATE a SET id='changed'", []).unwrap();
    drop(writer);
    control.coverage.refresh_native();
    assert_eq!(
        state(
            &control.coverage,
            &SourceKey::Native(path),
            Some("main.\"a\""),
            Stage::Exact
        ),
        Some(State::Failed)
    );

    ledger.complete();
    app.multi_search.lead.coverage = Some(ledger.clone());
    app.multi_search.lead.coverage_targets.push(target);
    let ctx = egui::Context::default();
    app.multi_search.lead.refresh_coverage(&app.tabs, &ctx);
    assert_eq!(
        state(&ledger, &SourceKey::Loaded(id), None, Stage::Exact),
        Some(State::Checked)
    );
    app.tabs[0].table.set(0, 0, CellValue::String("B".into()));
    app.multi_search.lead.coverage_checked =
        Some(std::time::Instant::now() - std::time::Duration::from_secs(2));
    app.multi_search.lead.refresh_coverage(&app.tabs, &ctx);
    assert_eq!(
        state(&ledger, &SourceKey::Loaded(id), None, Stage::Exact),
        Some(State::Failed)
    );
}
