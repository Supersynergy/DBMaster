use std::{collections::VecDeque, fs, path::Path, time::Instant};

use egui::accesskit::{Action, ActionRequest, Role, TreeId};

use super::*;

fn make_db(path: &Path, sql: &str) {
    duckdb::Connection::open(path)
        .unwrap()
        .execute_batch(sql)
        .unwrap();
}

fn wait_open(app: &mut OctaApp, ctx: &egui::Context) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while app.large_open_job.is_some() {
        assert!(Instant::now() < deadline, "opening native table timed out");
        app.poll_large_open(ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn frame(
    panel: &mut Panel,
    app: &OctaApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> (egui::FullOutput, Option<i64>) {
    let mut jump = None;
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(870.0, 720.0),
            )),
            events,
            ..Default::default()
        },
        |ui| jump = panel.render(app, ui),
    );
    out.textures_delta.clear();
    (out, jump)
}

fn press(panel: &mut Panel, app: &OctaApp, ctx: &egui::Context, label: &str) -> Option<i64> {
    let (out, _) = frame(panel, app, ctx, vec![]);
    let (node, _) = out
        .platform_output
        .accesskit_update
        .unwrap()
        .nodes
        .into_iter()
        .find(|(_, node)| node.role() == Role::Button && node.label() == Some(label))
        .unwrap_or_else(|| panic!("missing button {label}"));
    frame(
        panel,
        app,
        ctx,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: node,
            data: None,
        })],
    );
    frame(
        panel,
        app,
        ctx,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    )
    .1
}

fn wait_review(panel: &mut Panel, app: &OctaApp, ctx: &egui::Context) {
    let deadline = Instant::now() + Duration::from_secs(8);
    let sources: Vec<_> = app.tabs.iter().filter_map(Source::from_tab).collect();
    while panel.work.is_some() {
        assert!(Instant::now() < deadline, "native inspection timed out");
        panel.poll(&sources, ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        panel.error.is_none(),
        "native inspection: {:?}",
        panel.error
    );
}

#[test]
fn native_review_opens_verified_original_with_keyboard_and_keeps_both_source_tabs() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("left.duckdb");
    let right = dir.path().join("right.duckdb");
    make_db(
        &left,
        "CREATE TABLE lhs(k VARCHAR, hint INTEGER); INSERT INTO lhs VALUES ('shared',1),('missing',2),(NULL,3),('missing',4)",
    );
    make_db(
        &right,
        "CREATE TABLE rhs(k VARCHAR, hint INTEGER); INSERT INTO rhs VALUES ('shared',1),('other',9)",
    );
    let before = [fs::read(&left).unwrap(), fs::read(&right).unwrap()];
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.start_large_duckdb_tables(left.clone(), VecDeque::from(["lhs".to_string()]));
    wait_open(&mut app, &ctx);
    app.start_large_duckdb_tables(right.clone(), VecDeque::from(["rhs".to_string()]));
    wait_open(&mut app, &ctx);
    assert_eq!(app.tabs.len(), 2);
    app.active_tab = 0;
    let source_ids = [app.tabs[0].id, app.tabs[1].id];
    app.tabs[0].search_text = "shared".into();
    app.tabs[0].hidden_columns.insert(1);

    let mut panel = Panel::new(&app);
    let sources: Vec<_> = app.tabs.iter().filter_map(Source::from_tab).collect();
    assert!(panel.selection(&sources).is_none());
    panel.pairs[0] = [Some("k".into()), Some("k".into())];
    assert!(press(&mut panel, &app, &ctx, &t("relmap_native.run")).is_none());
    wait_review(&mut panel, &app, &ctx);
    let review = panel.review.as_ref().unwrap();
    assert_eq!(
        review.page.rows.iter().map(|r| r.rowid).collect::<Vec<_>>(),
        [1, 3]
    );
    panel.run_counts();
    wait_review(&mut panel, &app, &ctx);
    let stats = panel.review.as_ref().unwrap().counts[0].as_ref().unwrap();
    assert_eq!((stats.rows, stats.no_match, stats.blank), (4, 2, 1));
    let original = t("relmap_native.original").replace("{row}", "3");
    assert_eq!(press(&mut panel, &app, &ctx, &original), Some(3));
    assert!(panel.open_original(&mut app, 3));
    wait_open(&mut app, &ctx);
    assert_eq!(app.tabs.len(), 3);
    assert_eq!([app.tabs[0].id, app.tabs[1].id], source_ids);
    assert_eq!(app.tabs[0].search_text, "shared");
    assert!(app.tabs[0].hidden_columns.contains(&1));
    assert!(app.is_readonly());
    let original = &app.tabs[app.active_tab];
    let (row, col) = original
        .table_state
        .selected_cell
        .expect("verified original row");
    assert_eq!(original.table.get(row, col).unwrap().to_string(), "missing");
    assert_eq!(original.table.get(row, 1).unwrap().to_string(), "4");

    // Replacing a tab identity or source must not route a pending old result.
    app.tabs[1].sheet_name = Some("not_the_checked_table".into());
    assert!(!panel.open_original(&mut app, 3));
    assert!(panel.review.is_none());
    assert!(app.large_open_job.is_none());
    assert_eq!(fs::read(left).unwrap(), before[0]);
    assert_eq!(fs::read(right).unwrap(), before[1]);
}

#[test]
#[cfg(unix)]
fn native_review_rejects_replaced_file_even_before_first_query() {
    let dir = tempfile::tempdir().unwrap();
    let left = dir.path().join("left.duckdb");
    let right = dir.path().join("right.duckdb");
    let replacement = dir.path().join("other.duckdb");
    make_db(
        &left,
        "CREATE TABLE lhs(k VARCHAR); INSERT INTO lhs VALUES ('belongs')",
    );
    make_db(
        &right,
        "CREATE TABLE rhs(k VARCHAR); INSERT INTO rhs VALUES ('belongs')",
    );
    make_db(
        &replacement,
        "CREATE TABLE rhs(k VARCHAR); INSERT INTO rhs VALUES ('different')",
    );
    let ctx = egui::Context::default();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.start_large_duckdb_tables(left, VecDeque::from(["lhs".to_string()]));
    wait_open(&mut app, &ctx);
    app.start_large_duckdb_tables(right.clone(), VecDeque::from(["rhs".to_string()]));
    wait_open(&mut app, &ctx);
    assert_eq!(app.tabs[1].table.get(0, 0).unwrap().to_string(), "belongs");
    app.active_tab = 0;
    let mut panel = Panel::new(&app);
    panel.pairs[0] = [Some("k".into()), Some("k".into())];
    let sources: Vec<_> = app.tabs.iter().filter_map(Source::from_tab).collect();
    let selected = panel.selection(&sources).unwrap();
    fs::rename(replacement, &right).unwrap();
    panel.run_page(selected, Cursor::default(), None);
    let deadline = Instant::now() + Duration::from_secs(8);
    while panel.work.is_some() {
        assert!(Instant::now() < deadline);
        panel.poll(&sources, &ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(panel.review.is_none());
    assert!(panel.error.as_ref().unwrap().contains("Reopen"));
    assert_eq!(app.tabs[1].table.get(0, 0).unwrap().to_string(), "belongs");
}

#[test]
#[ignore = "opt-in benchmark for the local lead catalogue; no contact values are printed"]
fn benchmark_native_lead_relationship_review() {
    let path = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap());
    let before = native_source::SourceVersion::read(&path).unwrap();
    let request = Request {
        left: Endpoint {
            path: path.clone(),
            table: "leads".into(),
            fields: vec!["id".into()],
        },
        right: Endpoint {
            path: path.clone(),
            table: "lead_kategorien".into(),
            fields: vec!["id".into()],
        },
    };
    let control = Control::default();
    let started = Instant::now();
    let plan = Plan::bind(&request, &control).unwrap();
    let bind = started.elapsed();
    let tick = Instant::now();
    let first = plan
        .page(Side::Left, Kind::NoMatch, None, &control)
        .unwrap();
    let first_time = tick.elapsed();
    assert!(first.more && first.rows.len() == 50);
    let tick = Instant::now();
    let last = first.rows.last().unwrap().rowid;
    let second = plan
        .page(Side::Left, Kind::NoMatch, Some(last), &control)
        .unwrap();
    let second_time = tick.elapsed();
    assert!(second.more && second.rows.len() == 50 && second.rows[0].rowid > last);
    let tick = Instant::now();
    let deep = plan
        .page(Side::Left, Kind::NoMatch, Some(8_000_000), &control)
        .unwrap();
    let deep_time = tick.elapsed();
    let witness = &deep.rows[0];
    assert!(witness.rowid > 8_000_000);
    let tick = Instant::now();
    let (_, page, row, col) = native_source::open_native(
        plan.path(Side::Left).to_owned(),
        plan.table_label(Side::Left).to_owned(),
        plan.first_field(Side::Left).to_owned(),
        witness.rowid,
        witness.digest.clone(),
        plan.version(Side::Left).clone(),
    )
    .unwrap();
    let jump_time = tick.elapsed();
    assert!(page.row_offset > 1_000_000);
    assert_eq!(page.row_count(), 100);
    assert_eq!(
        Some(page.get(row, col).unwrap().to_string()),
        witness.keys[0]
    );
    let tick = Instant::now();
    let counts = plan.counts(Side::Left, &control).unwrap();
    let count_time = tick.elapsed();
    assert_eq!(
        (counts.rows, counts.no_match, counts.blank),
        (12_010_444, 4_731_225, 0)
    );
    plan.check().unwrap();
    assert_eq!(native_source::SourceVersion::read(&path).unwrap(), before);
    println!(
        "rows={} no_match={} blank={} bind_ms={} first_ms={} second_ms={} deep_ms={} deep_jump_ms={} count_ms={}",
        counts.rows,
        counts.no_match,
        counts.blank,
        bind.as_millis(),
        first_time.as_millis(),
        second_time.as_millis(),
        deep_time.as_millis(),
        jump_time.as_millis(),
        count_time.as_millis()
    );
}

fn binding_fixture(root: &Path) -> (PathBuf, PathBuf) {
    let left = root.join("private-source-left.duckdb");
    let right = root.join("private-source-right.duckdb");
    make_db(
        &left,
        "CREATE TABLE lhs(tag VARCHAR, code INTEGER);
                    INSERT INTO lhs VALUES ('secret-key-from-row', 10), ('both', 20)",
    );
    make_db(
        &right,
        "CREATE TABLE rhs(tag VARCHAR, other_code INTEGER);
                     INSERT INTO rhs VALUES ('both', 20)",
    );
    (left, right)
}

fn binding_app(ctx: &egui::Context, left: &Path, right: &Path) -> OctaApp {
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.start_large_duckdb_tables(left.into(), VecDeque::from(["lhs".into()]));
    wait_open(&mut app, ctx);
    app.start_large_duckdb_tables(right.into(), VecDeque::from(["rhs".into()]));
    wait_open(&mut app, ctx);
    assert_eq!(app.tabs.len(), 2);
    app.active_tab = 0;
    app
}

fn opened_sources(app: &OctaApp) -> Vec<Source<'_>> {
    app.tabs.iter().filter_map(Source::from_tab).collect()
}

fn fixture_binding(ctx: &egui::Context, left: &Path, right: &Path, path: &Path) {
    let app = binding_app(ctx, left, right);
    let sources = opened_sources(&app);
    let mut panel = Panel::new(&app);
    panel.pairs = vec![
        [Some("tag".into()), Some("tag".into())],
        [Some("code".into()), Some("other_code".into())],
    ];
    assert!(panel.save_binding(&sources, path).is_err());
    panel.run_page(panel.selection(&sources).unwrap(), Cursor::default(), None);
    wait_review(&mut panel, &app, ctx);
    assert_eq!(panel.review.as_ref().unwrap().page.rows.len(), 1);
    panel.save_binding(&sources, path).unwrap();
}

#[test]
#[cfg(any(unix, windows))]
fn saved_relationship_only_persists_identifiers_and_reopens_a_fresh_result_by_keyboard() {
    let dir = tempfile::tempdir().unwrap();
    let (left, right) = binding_fixture(dir.path());
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let path = dir.path().join("checked.json");
    fixture_binding(&ctx, &left, &right, &path);
    let json = fs::read_to_string(&path).unwrap();
    assert!(json.contains("VARCHAR") && json.contains("INTEGER"));
    for secret in [
        "secret-key-from-row",
        "private-source-left",
        "private-source-right",
        "rowid",
        "total_rows",
    ] {
        assert!(!json.contains(secret));
    }
    make_db(&right, "INSERT INTO rhs VALUES ('secret-key-from-row', 10)");
    let before = [fs::read(&left).unwrap(), fs::read(&right).unwrap()];
    let mut app = binding_app(&ctx, &left, &right);
    app.active_tab = 1; // deliberately initialise the opposite draft order
    let mut panel = Panel::new(&app);
    let sources = opened_sources(&app);
    let old_ids = panel.ids;
    panel
        .load_binding(&sources, Binding::read(&path).unwrap())
        .unwrap();
    assert_eq!(panel.ids, [old_ids[1], old_ids[0]]);
    assert!(panel.review.is_none());
    assert_eq!(
        panel.binding_note.as_deref(),
        Some(t("relmap_binding.loaded").as_str())
    );
    assert!(press(&mut panel, &app, &ctx, &t("relmap_native.run")).is_none());
    wait_review(&mut panel, &app, &ctx);
    assert!(
        panel.review.as_ref().unwrap().page.rows.is_empty(),
        "old result cannot survive a reload"
    );
    assert_eq!(
        panel.binding_note.as_deref(),
        Some(t("relmap_binding.checked").as_str())
    );
    assert_eq!(fs::read(&left).unwrap(), before[0]);
    assert_eq!(fs::read(&right).unwrap(), before[1]);
}

#[test]
#[cfg(any(unix, windows))]
fn saved_relationship_refuses_renamed_keys_and_even_matching_new_types() {
    let dir = tempfile::tempdir().unwrap();
    let (left, right) = binding_fixture(dir.path());
    let ctx = egui::Context::default();
    let path = dir.path().join("checked.json");
    fixture_binding(&ctx, &left, &right, &path);
    let binding = Binding::read(&path).unwrap();

    make_db(
        &right,
        "ALTER TABLE rhs RENAME COLUMN other_code TO renamed",
    );
    {
        let app = binding_app(&ctx, &left, &right);
        let mut panel = Panel::new(&app);
        let err = panel
            .load_binding(&opened_sources(&app), binding.clone())
            .unwrap_err();
        assert_eq!(
            err.to_string(),
            t("relmap_binding.column_changed").replace("{table}", "rhs")
        );
        assert!(panel.saved_binding.is_none() && panel.review.is_none());
    }
    make_db(
        &right,
        "ALTER TABLE rhs RENAME COLUMN renamed TO other_code; ALTER TABLE rhs ALTER other_code TYPE BIGINT",
    );
    make_db(&left, "ALTER TABLE lhs ALTER code TYPE BIGINT");
    let app = binding_app(&ctx, &left, &right);
    let sources = opened_sources(&app);
    let mut panel = Panel::new(&app);
    panel.load_binding(&sources, binding.clone()).unwrap();
    let selected = panel.selection(&sources).unwrap();
    // Both sides still agree with each other. Only the original contract
    // distinguishes this from a valid fresh mapping with the new types.
    assert!(Plan::bind(&selected.request, &Control::default()).is_ok());
    panel.run_page(selected, Cursor::default(), None);
    let deadline = Instant::now() + Duration::from_secs(8);
    while panel.work.is_some() {
        assert!(Instant::now() < deadline);
        panel.poll(&sources, &ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        panel.error.as_deref(),
        Some(t("relmap_binding.type_changed").as_str())
    );
    assert!(panel.review.is_none());
    assert_eq!(panel.saved_binding.as_ref(), Some(&binding));
}

#[test]
#[cfg(any(unix, windows))]
fn saved_relationship_does_not_substitute_a_different_file_with_the_same_path_and_schema() {
    let dir = tempfile::tempdir().unwrap();
    let (left, right) = binding_fixture(dir.path());
    let ctx = egui::Context::default();
    let path = dir.path().join("checked.json");
    fixture_binding(&ctx, &left, &right, &path);
    let replacement = dir.path().join("copy.duckdb");
    fs::copy(&right, &replacement).unwrap();
    fs::rename(&right, dir.path().join("original.duckdb")).unwrap();
    fs::rename(replacement, &right).unwrap();

    let app = binding_app(&ctx, &left, &right);
    let mut panel = Panel::new(&app);
    let original_ids = panel.ids;
    let err = panel
        .load_binding(&opened_sources(&app), Binding::read(&path).unwrap())
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        t("relmap_binding.missing").replace("{table}", "rhs")
    );
    assert_eq!(panel.ids, original_ids);
    assert!(panel.saved_binding.is_none() && panel.review.is_none());
}

#[test]
#[ignore = "opt-in local roundtrip on the real lead catalogue; no contact values are printed"]
fn benchmark_saved_native_binding_reopens_largest_lead_list() {
    let path = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap());
    let before = native_source::SourceVersion::read(&path).unwrap();
    let request = Request {
        left: Endpoint {
            path: path.clone(),
            table: "leads".into(),
            fields: vec!["id".into()],
        },
        right: Endpoint {
            path: path.clone(),
            table: "lead_kategorien".into(),
            fields: vec!["id".into()],
        },
    };
    let control = Control::default();
    let initial = Plan::bind(&request, &control).unwrap();
    let first = initial
        .page(Side::Left, Kind::NoMatch, None, &control)
        .unwrap();
    assert!(first.more && first.rows.len() == 50);
    let dest = tempfile::tempdir().unwrap();
    let saved = dest.path().join("checked.json");
    let tick = Instant::now();
    initial.binding().unwrap().write_new(&saved).unwrap();
    let save = tick.elapsed();
    let bytes = fs::metadata(&saved).unwrap().len();
    drop(initial);
    let tick = Instant::now();
    let binding = Binding::read(&saved).unwrap();
    let reopened = Plan::bind(&request, &control).unwrap();
    reopened.verify_binding(&binding).unwrap();
    let revalidate = tick.elapsed();
    let tick = Instant::now();
    let fresh = reopened
        .page(Side::Left, Kind::NoMatch, None, &control)
        .unwrap();
    let page = tick.elapsed();
    assert!(fresh.more && fresh.rows.len() == 50);
    assert!(
        first
            .rows
            .iter()
            .zip(&fresh.rows)
            .all(|(a, b)| a.rowid == b.rowid && a.digest == b.digest)
    );
    assert!(bytes < 1024);
    assert_eq!(native_source::SourceVersion::read(&path).unwrap(), before);
    println!(
        "binding_bytes={bytes} save_ms={} revalidate_ms={} fresh_page_ms={} rows={}",
        save.as_millis(),
        revalidate.as_millis(),
        page.as_millis(),
        fresh.rows.len()
    );
}

#[test]
#[cfg(any(unix, windows))]
fn saved_key_profiles_report_loss_and_gain_after_reopen_and_keyboard_measurement() {
    let dir = tempfile::tempdir().unwrap();
    let (left, right) = binding_fixture(dir.path());
    make_db(&right, "INSERT INTO rhs VALUES ('both',20)");
    let path = dir.path().join("measured.json");
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    {
        let app = binding_app(&ctx, &left, &right);
        let mut panel = Panel::new(&app);
        panel.pairs = vec![
            [Some("tag".into()), Some("tag".into())],
            [Some("code".into()), Some("other_code".into())],
        ];
        let sources = opened_sources(&app);
        panel.run_page(panel.selection(&sources).unwrap(), Cursor::default(), None);
        wait_review(&mut panel, &app, &ctx);
        assert!(press(&mut panel, &app, &ctx, &t("relmap_uniq.measure")).is_none());
        wait_review(&mut panel, &app, &ctx);
        panel.save_binding(&sources, &path).unwrap();
    }
    let stored = Binding::read(&path).unwrap();
    let old = *stored.baseline().unwrap();
    assert_eq!(old[0].repeated, 0);
    assert_eq!(old[1].repeated, 1);
    make_db(&left, "INSERT INTO lhs VALUES ('both',20)");
    make_db(&right, "DELETE FROM rhs WHERE rowid=1");
    let app = binding_app(&ctx, &left, &right);
    let sources = opened_sources(&app);
    let mut panel = Panel::new(&app);
    panel.load_binding(&sources, stored).unwrap();
    assert!(press(&mut panel, &app, &ctx, &t("relmap_native.run")).is_none());
    wait_review(&mut panel, &app, &ctx);
    assert!(
        panel.review.as_ref().unwrap().profiles.is_none(),
        "historical counts must not appear as current"
    );
    assert!(press(&mut panel, &app, &ctx, &t("relmap_uniq.measure")).is_none());
    wait_review(&mut panel, &app, &ctx);
    let now = panel.review.as_ref().unwrap().profiles.unwrap();
    assert_eq!(now[0].repeated, 1);
    assert_eq!(now[1].repeated, 0);
    assert_eq!(profile_change(old[0], now[0]), "relmap_uniq.lost");
    assert_eq!(profile_change(old[1], now[1]), "relmap_uniq.gained");
    let (ui, _) = frame(&mut panel, &app, &ctx, vec![]);
    let update = ui.platform_output.accesskit_update.unwrap();
    for key in ["relmap_uniq.lost", "relmap_uniq.gained"] {
        let label = t(key);
        assert!(
            update
                .nodes
                .iter()
                .any(|(_, node)| node.label() == Some(&label) || node.value() == Some(&label)),
            "missing comparison label {key}"
        );
    }
    assert_eq!(
        Binding::read(&path).unwrap().baseline(),
        Some(&old),
        "rechecking does not change the stored file"
    );
    // Simulate a WAL change while the result is idle. No subsequent query
    // or click should be required to retract the current measurement.
    let mut wal = right.as_os_str().to_os_string();
    wal.push(".wal");
    fs::write(PathBuf::from(wal), b"changed fixture").unwrap();
    panel.next_profile_check = None;
    let (ui, _) = frame(&mut panel, &app, &ctx, vec![]);
    assert!(panel.review.is_none());
    assert_eq!(panel.saved_binding.as_ref().unwrap().baseline(), Some(&old));
    assert!(
        panel
            .error
            .as_ref()
            .unwrap()
            .contains(&t("relmap_binding.source_changed"))
    );
    let update = ui.platform_output.accesskit_update.unwrap();
    let pending = t("relmap_uniq.not_measured");
    assert!(
        update
            .nodes
            .iter()
            .any(|(_, node)| node.label() == Some(&pending) || node.value() == Some(&pending))
    );
}

#[test]
fn empty_keys_do_not_count_as_gaining_uniqueness() {
    let old = KeyProfile {
        rows: 2,
        blank: 0,
        distinct: 1,
        repeated: 1,
        max_repetitions: 2,
    };
    let now = KeyProfile {
        rows: 2,
        blank: 2,
        distinct: 0,
        repeated: 0,
        max_repetitions: 0,
    };
    assert_eq!(profile_status(now), "relmap_uniq.empty");
    assert_eq!(profile_change(old, now), "relmap_uniq.changed");
    assert_eq!(profile_change(now, now), "relmap_uniq.unchanged");
}

#[test]
#[ignore = "opt-in profiling of the largest local lead catalogue; aggregate counts only"]
fn benchmark_native_lead_key_profiles_both_sides() {
    let path = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap());
    let before = native_source::SourceVersion::read(&path).unwrap();
    let req = Request {
        left: Endpoint {
            path: path.clone(),
            table: "leads".into(),
            fields: vec!["id".into()],
        },
        right: Endpoint {
            path: path.clone(),
            table: "lead_kategorien".into(),
            fields: vec!["id".into()],
        },
    };
    let control = Control::default();
    let plan = Plan::bind(&req, &control).unwrap();
    let start = Instant::now();
    let profiles = plan.profiles(&control).unwrap();
    let measured = start.elapsed();
    assert_eq!(
        profiles,
        [
            KeyProfile {
                rows: 12_010_444,
                blank: 0,
                distinct: 12_010_444,
                repeated: 0,
                max_repetitions: 1
            },
            KeyProfile {
                rows: 7_505_364,
                blank: 0,
                distinct: 7_279_219,
                repeated: 223_242,
                max_repetitions: 4
            },
        ]
    );
    let dir = tempfile::tempdir().unwrap();
    let binding = dir.path().join("checked.json");
    plan.binding()
        .unwrap()
        .with_baseline(profiles)
        .unwrap()
        .write_new(&binding)
        .unwrap();
    let saved = Binding::read(&binding).unwrap();
    assert_eq!(saved.baseline(), Some(&profiles));
    plan.verify_binding(&saved).unwrap();
    assert_eq!(native_source::SourceVersion::read(&path).unwrap(), before);
    println!(
        "left_rows={} left_distinct={} left_repeated={} right_rows={} right_distinct={} right_repeated={} max_right={} profile_ms={} binding_bytes={}",
        profiles[0].rows,
        profiles[0].distinct,
        profiles[0].repeated,
        profiles[1].rows,
        profiles[1].distinct,
        profiles[1].repeated,
        profiles[1].max_repetitions,
        measured.as_millis(),
        fs::metadata(binding).unwrap().len()
    );
}
