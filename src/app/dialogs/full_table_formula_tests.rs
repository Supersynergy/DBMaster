use std::{
    path::PathBuf,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

use duckdb::{AccessMode, Config, Connection};

use super::*;

struct Fixture {
    _dir: tempfile::TempDir,
    path: PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test's leads.duckdb");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        r#"
        CREATE SCHEMA "Team.A";
        CREATE TABLE "Team.A"."raw leads" (
            "Amount""quoted" DECIMAL(38, 4), state VARCHAR, event_date DATE, rank HUGEINT
        );
        INSERT INTO "Team.A"."raw leads" VALUES
            (9007199254740993.0001, 'keep', '2025-01-03',  9223372036854775808),
            (               0.0002, 'keep', '2025-01-01',  9223372036854775809),
            (               5.0000, 'skip', '2025-01-02',  9),
            (                 NULL, 'keep', NULL,         NULL);
        CREATE TABLE main."raw leads" AS SELECT 99 AS dummy;
        CREATE VIEW main.not_data AS SELECT * FROM "Team.A"."raw leads";
        CHECKPOINT;
    "#,
    )
    .unwrap();
    drop(conn);
    Fixture { _dir: dir, path }
}

fn spec(path: &Path) -> Source {
    Source::bind(
        path,
        Table::Exact {
            schema: "Team.A".into(),
            name: "raw leads".into(),
        },
        file_stamp(path),
    )
    .unwrap()
}

fn run(source: &Source, f: Function, col: Option<&str>, filter: Option<&str>) -> Aggregate {
    engine::execute(source, f, col, filter, &AtomicBool::new(false), |_| {}).unwrap()
}

#[test]
fn full_table_formula_preserves_decimal_hugeint_date_null_and_schema() {
    let db = fixture();
    let source = spec(&db.path);
    let whole = run(&source, Function::Sum, Some("Amount\"quoted"), None);
    assert_eq!(whole.rows, 4);
    assert_eq!(
        whole.value,
        CellValue::String("9007199254740998.0003".into())
    );
    assert_eq!(whole.native_type, "DECIMAL(38,4)");
    assert!(whole.cell_type.starts_with("Decimal"));
    let filter = Some("\"state\" = 'keep'");
    let kept = run(&source, Function::Sum, Some("Amount\"quoted"), filter);
    assert_eq!(kept.rows, 3);
    assert_eq!(
        kept.value,
        CellValue::String("9007199254740993.0003".into())
    );
    let nonnull = run(&source, Function::Count, Some("Amount\"quoted"), filter);
    assert_eq!(nonnull.rows, 3);
    assert_eq!(nonnull.value, CellValue::Int(2));
    let huge = run(&source, Function::Max, Some("rank"), filter);
    assert_eq!(huge.value, CellValue::String("9223372036854775809".into()));
    assert_eq!(huge.native_type, "HUGEINT");
    let date = run(&source, Function::Min, Some("event_date"), filter);
    assert_eq!(date.value, CellValue::Date("2025-01-01".into()));
    let empty = run(
        &source,
        Function::Average,
        Some("Amount\"quoted"),
        Some("1 = 0"),
    );
    assert_eq!(empty.rows, 0);
    assert_eq!(empty.value, CellValue::Null);
    assert_eq!(empty.native_type, "DOUBLE");
    source.check().unwrap();
}

#[test]
fn full_table_formula_distinct_uses_column_rules_and_ignores_only_null() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("distinct.duckdb");
    let writer = Connection::open(&path).unwrap();
    writer
        .execute_batch(
            r#"CREATE SCHEMA "Team.A";
        CREATE TABLE "Team.A"."raw leads" (
            "Lead""ID" VARCHAR, folded VARCHAR COLLATE NOCASE, keep BOOLEAN
        );
        INSERT INTO "Team.A"."raw leads" VALUES
            ('A-01', 'A-01', true), ('a-01', 'a-01', true),
            ('001', '001', true), ('1', '1', true),
            ('001', '001', true), ('', '', true),
            (NULL, NULL, true), ('excluded', 'excluded', false);
        CHECKPOINT;"#,
        )
        .unwrap();
    drop(writer);
    let bytes = std::fs::read(&path).unwrap();
    let source = spec(&path);
    let whole = run(&source, Function::Distinct, Some("Lead\"ID"), None);
    assert_eq!(
        (whole.rows, whole.value, whole.native_type.as_str()),
        (8, CellValue::Int(6), "BIGINT")
    );
    let filtered = run(&source, Function::Distinct, Some("Lead\"ID"), Some("keep"));
    assert_eq!((filtered.rows, filtered.value), (7, CellValue::Int(5)));
    let folded = run(&source, Function::Distinct, Some("folded"), Some("keep"));
    assert_eq!((folded.rows, folded.value), (7, CellValue::Int(4)));
    let blank = run(&source, Function::Distinct, Some("folded"), Some("FALSE"));
    assert_eq!((blank.rows, blank.value), (0, CellValue::Int(0)));
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}

#[test]
fn full_table_formula_distinct_partition_guard_uses_ddl_keywords_not_column_names() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "ATTACH ':memory:' AS octa_formula_src;
         CREATE TABLE octa_formula_src.main.ordinary(id VARCHAR, generated_at BIGINT);
         CREATE TABLE octa_formula_src.main.collated(id VARCHAR COLLATE NOCASE);
         CREATE TABLE octa_formula_src.main.generated_id(n BIGINT, id VARCHAR GENERATED ALWAYS AS ('x'));",
    )
    .unwrap();
    assert!(engine::allows_distinct_partitions(
        &conn, "main", "ordinary", "VARCHAR"
    ));
    assert!(!engine::allows_distinct_partitions(
        &conn, "main", "collated", "VARCHAR"
    ));
    assert!(!engine::allows_distinct_partitions(
        &conn,
        "main",
        "generated_id",
        "VARCHAR"
    ));
    assert!(!engine::allows_distinct_partitions(
        &conn, "main", "ordinary", "DATE"
    ));
    assert!(!engine::allows_distinct_partitions(
        &conn, "main", "absent", "VARCHAR"
    ));
}

#[test]
fn full_table_formula_retries_large_distinct_without_losing_filter_or_null_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("budget.duckdb");
    let writer = Connection::open(&path).unwrap();
    writer
        .execute_batch(
            r#"CREATE SCHEMA "Team.A";
        CREATE TABLE "Team.A"."raw leads" AS
            SELECT sha256(i::VARCHAR) AS id, i < 450000 AS keep
            FROM range(524288) AS r(i)
            UNION ALL SELECT sha256('0'::VARCHAR), TRUE
            UNION ALL SELECT NULL, TRUE;
        CHECKPOINT;"#,
        )
        .unwrap();
    drop(writer);
    let stamp = file_stamp(&path);
    let source = spec(&path);
    let reference = Connection::open_with_flags(
        &path,
        Config::default().access_mode(AccessMode::ReadOnly).unwrap(),
    )
    .unwrap();
    reference
        .execute_batch("SET threads=2; SET memory_limit='24MB'; SET temp_directory='';")
        .unwrap();
    let failed = reference
        .query_row(
            r#"SELECT count(*), count(DISTINCT id) FROM "Team.A"."raw leads" WHERE keep"#,
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )
        .unwrap_err();
    assert!(
        matches!(failed, duckdb::Error::DuckDBFailure(_, Some(message))
        if message.starts_with("Out of Memory Error:"))
    );
    drop(reference);
    let (exact, partitioned) = engine::execute_with_budget(
        &source,
        Function::Distinct,
        Some("id"),
        Some("keep"),
        &AtomicBool::new(false),
        |_| {},
        24,
    )
    .unwrap();
    assert!(partitioned, "the app must take the bounded fallback");
    assert_eq!(
        (exact.rows, exact.value),
        (450_002, CellValue::Int(450_000))
    );
    assert_eq!(file_stamp(&path), stamp);
    source.check().unwrap();
}

#[test]
fn full_table_formula_refuses_view_unsupported_type_and_changed_source() {
    let db = fixture();
    let source = spec(&db.path);
    let stop = AtomicBool::new(false);
    assert!(engine::execute(&source, Function::Sum, Some("state"), None, &stop, |_| {}).is_err());
    let view = Source::bind(
        &db.path,
        Table::Exact {
            schema: "main".into(),
            name: "not_data".into(),
        },
        file_stamp(&db.path),
    )
    .unwrap();
    assert!(engine::execute(&view, Function::Rows, None, None, &stop, |_| {}).is_err());
    stop.store(true, std::sync::atomic::Ordering::Release);
    assert!(
        engine::execute(&source, Function::Rows, None, None, &stop, |_| panic!(
            "already stopped"
        ))
        .is_err()
    );
    let conn = Connection::open(&db.path).unwrap();
    conn.execute_batch(
        r#"INSERT INTO "Team.A"."raw leads" VALUES (1, 'late', NULL, NULL); CHECKPOINT;"#,
    )
    .unwrap();
    drop(conn);
    assert!(source.check().is_err());
    assert!(
        engine::execute(
            &source,
            Function::Rows,
            None,
            None,
            &AtomicBool::new(false),
            |_| {}
        )
        .is_err()
    );
}

fn app(db: &Fixture) -> OctaApp {
    let mut app = OctaApp::new(
        vec![],
        dbmaster::ui::settings::AppSettings::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let loaded =
        dbmaster::formats::large::open_duckdb_table(&db.path, r#""Team.A"."raw leads""#).unwrap();
    let tab = &mut app.tabs[0];
    tab.table = loaded.page(0, 1, None, None).unwrap();
    tab.table.source_path = Some(db.path.to_str().unwrap().into());
    tab.table.format_name = Some("DuckDB".into());
    tab.file_stamp = file_stamp(&db.path);
    tab.sheet_name = Some(r#""Team.A"."raw leads""#.into());
    tab.large = Some(loaded);
    tab.large_page_key = Some(crate::app::large_file::LargePageKey {
        offset: 0,
        len: 1,
        order: None,
        filter: String::new(),
    });
    tab.filter_dirty = false;
    app
}

fn apply_keep_filter(app: &mut OctaApp) {
    let tab = &mut app.tabs[0];
    tab.column_filters
        .insert(1, ["keep".to_owned()].into_iter().collect());
    let (applied, refused) = crate::app::large_file::view_filter(tab, &tab.search_text);
    assert!(refused.is_empty());
    assert!(!applied.is_empty());
    tab.large_page_key.as_mut().unwrap().filter = applied;
}

#[test]
fn full_table_formula_does_not_drop_unapplied_or_unsupported_filters() {
    let db = fixture();
    let mut app = app(&db);
    let tab = &mut app.tabs[0];
    tab.column_filters
        .insert(1, ["keep".to_owned()].into_iter().collect());
    let mut draft = State::open(tab).unwrap();
    assert!(draft.scope == Scope::Filtered);
    assert_eq!(
        draft.start(tab).err(),
        Some(t("duckdb_formula.filter_unavailable"))
    );
    apply_keep_filter(&mut app);
    let tab = &mut app.tabs[0];
    assert!(draft.scope.filter(tab).is_ok());
    tab.table.hidden_rows.insert(0);
    assert!(draft.scope.filter(tab).is_err());
    draft.scope = Scope::Whole;
    assert_eq!(draft.scope.filter(tab), Ok(None));
    tab.table.set(0, 0, CellValue::Int(1));
    assert!(candidate(tab).is_none());
}

#[test]
fn full_table_formula_keyboard_run_reads_all_filtered_rows_in_read_only_mode() {
    check_full_table_formula_keyboard(Function::Rows, "COUNT(*)", 3);
}

#[test]
fn full_table_formula_distinct_keyboard_run_counts_filtered_values() {
    check_full_table_formula_keyboard(Function::Distinct, r#"COUNT(DISTINCT "state")"#, 1);
}

fn check_full_table_formula_keyboard(function: Function, formula: &str, value: i64) {
    use egui::accesskit::{Action, ActionRequest, TreeId};

    fn frame(app: &mut OctaApp, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(920.0, 680.0),
                )),
                events,
                ..Default::default()
            },
            |ui| render(app, ui.ctx()),
        );
        out.textures_delta.clear();
        out
    }

    let db = fixture();
    let mut app = app(&db);
    apply_keep_filter(&mut app);
    app.readonly_mode = true;
    assert!(app.is_readonly());
    app.open_full_table_formula();
    let draft = app.full_table_formula_dialog.as_mut().unwrap();
    draft.function = function;
    draft.column = Some(1);
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    frame(&mut app, &ctx, vec![]);
    let settled = frame(&mut app, &ctx, vec![]);
    let label = t("duckdb_formula.run");
    let target = settled
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| {
            node.label() == Some(label.as_str()) && node.supports_action(Action::Focus)
        })
        .expect("focusable calculate button")
        .0;
    let focused = frame(
        &mut app,
        &ctx,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: target,
            data: None,
        })],
    );
    assert_eq!(
        focused.platform_output.accesskit_update.unwrap().focus,
        target
    );
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    let until = Instant::now() + Duration::from_secs(8);
    while app.tabs.len() == 1 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
        frame(&mut app, &ctx, vec![]);
    }
    assert_eq!(
        app.tabs.len(),
        2,
        "{:?}",
        app.full_table_formula_dialog
            .as_ref()
            .and_then(|d| d.error.as_ref())
    );
    let src = &app.tabs[0].table;
    let result = &app.tabs[1];
    assert_eq!(src.col_count(), 4);
    assert_eq!(src.row_count(), 1);
    assert!(src.undo_stack.is_empty());
    assert!(result.table.source_path.is_none());
    assert_eq!(
        result.tab_hint.as_deref(),
        Some(t("duckdb_formula.engine").as_str())
    );
    assert_eq!(result.table.get(0, 3), Some(&CellValue::Int(3)));
    assert_eq!(result.table.get(0, 4), Some(&CellValue::Int(value)));
    assert_eq!(
        result.table.get(0, 2),
        Some(&CellValue::String(formula.into()))
    );
}

#[test]
#[ignore = "opt-in read-only benchmark; prints no lead values"]
fn benchmark_full_table_formula_actual_lead_source() {
    let path = PathBuf::from(
        std::env::var_os("DBMASTER_FORMULA_BENCH_DB").expect("explicit benchmark path"),
    );
    let source = Source::bind(
        &path,
        Table::Exact {
            schema: "main".into(),
            name: "leads".into(),
        },
        file_stamp(&path),
    )
    .unwrap();
    let reference = Connection::open_with_flags(
        &path,
        Config::default().access_mode(AccessMode::ReadOnly).unwrap(),
    )
    .unwrap();
    reference
        .execute_batch("SET enable_external_access = false; SET threads = 2")
        .unwrap();
    let started = Instant::now();
    let independent_count: (i64, i64) = reference
        .query_row("SELECT count(*), count(id) FROM main.leads", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .unwrap();
    let reference_count_ms = started.elapsed().as_millis();
    let started = Instant::now();
    let independent_sum: (i64, Option<String>) = reference
        .query_row(
            "SELECT count(*), CAST(sum(quality_score) AS VARCHAR) FROM main.leads",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let reference_sum_ms = started.elapsed().as_millis();
    drop(reference);
    assert!(independent_count.0 >= 12_010_444);
    assert_eq!(independent_count.0, independent_sum.0);

    for _ in 0..3 {
        let start = Instant::now();
        let count = run(&source, Function::Count, Some("id"), None);
        let count_ms = start.elapsed().as_millis();
        assert_eq!(count.rows, independent_count.0);
        assert_eq!(count.value, CellValue::Int(independent_count.1));
        let start = Instant::now();
        let sum = run(&source, Function::Sum, Some("quality_score"), None);
        let sum_ms = start.elapsed().as_millis();
        assert_eq!(sum.rows, independent_sum.0);
        assert_eq!(
            (sum.value != CellValue::Null).then(|| sum.value.to_string()),
            independent_sum.1,
        );
        source.check().unwrap();
        println!(
            "rows={} count_ms={count_ms} sum_ms={sum_ms} reference_count_ms={reference_count_ms} reference_sum_ms={reference_sum_ms} valid=true",
            count.rows,
        );
    }
}

#[test]
#[ignore = "opt-in read-only benchmark; prints only counts and time"]
fn benchmark_full_table_formula_distinct_real_leads() {
    let path = PathBuf::from(
        std::env::var_os("DBMASTER_FORMULA_BENCH_DB").expect("explicit benchmark path"),
    );
    let rows = std::env::var("DBMASTER_FORMULA_EXPECTED_ROWS")
        .expect("independent row count")
        .parse::<i64>()
        .unwrap();
    let distinct = std::env::var("DBMASTER_FORMULA_EXPECTED_DISTINCT")
        .expect("independent distinct count")
        .parse::<i64>()
        .unwrap();
    let source = Source::bind(
        &path,
        Table::Exact {
            schema: "main".into(),
            name: "leads".into(),
        },
        file_stamp(&path),
    )
    .unwrap();
    let start = Instant::now();
    let report = run(&source, Function::Distinct, Some("company_name"), None);
    let elapsed_ms = start.elapsed().as_millis();
    assert_eq!(
        (report.rows, report.value),
        (rows, CellValue::Int(distinct))
    );
    assert_eq!(report.native_type, "BIGINT");
    source.check().unwrap();
    println!("distinct_leads rows={rows} distinct={distinct} elapsed_ms={elapsed_ms}");
}

#[test]
#[ignore = "opt-in read-only test on the largest lead source before and after the fallback"]
fn benchmark_full_table_formula_distinct_lead_ids() {
    let path = PathBuf::from(
        std::env::var_os("DBMASTER_FORMULA_BENCH_DB").expect("explicit benchmark path"),
    );
    let rows = std::env::var("DBMASTER_FORMULA_EXPECTED_ROWS")
        .expect("independent row count")
        .parse::<i64>()
        .unwrap();
    let distinct = std::env::var("DBMASTER_FORMULA_EXPECTED_DISTINCT")
        .expect("independent distinct count")
        .parse::<i64>()
        .unwrap();
    let source = Source::bind(
        &path,
        Table::Exact {
            schema: "main".into(),
            name: "leads".into(),
        },
        file_stamp(&path),
    )
    .unwrap();
    let start = Instant::now();
    let (result, partitioned) = engine::execute_with_budget(
        &source,
        Function::Distinct,
        Some("id"),
        None,
        &AtomicBool::new(false),
        |_| {},
        engine::DISTINCT_BUDGET_MB,
    )
    .unwrap();
    let elapsed_ms = start.elapsed().as_millis();
    assert!(
        partitioned,
        "the real source must exercise the bounded fallback"
    );
    assert_eq!(
        (result.rows, result.value),
        (rows, CellValue::Int(distinct))
    );
    assert_eq!(result.native_type, "BIGINT");
    source.check().unwrap();
    println!("distinct_lead_ids rows={rows} distinct={distinct} elapsed_ms={elapsed_ms}");
}

#[test]
fn full_table_formula_retries_interrupt_if_the_first_hits_an_idle_connection() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    };
    let finished = Arc::new(AtomicBool::new(false));
    let pulses = Arc::new(AtomicUsize::new(0));
    let (observed, reply) = mpsc::channel();
    let done = finished.clone();
    let count = pulses.clone();
    let cancel = private_duckdb_cancel(finished.clone(), move || {
        if count.fetch_add(1, Ordering::AcqRel) == 1 {
            // The first interrupt was ignored while no statement ran.
            done.store(true, Ordering::Release);
            observed.send(()).unwrap();
        }
    });
    cancel();
    reply.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(finished.load(Ordering::Acquire));
    assert_eq!(pulses.load(Ordering::Acquire), 2);
}

#[test]
fn full_table_formula_will_not_rebind_a_tab_to_an_uncheckpointed_snapshot() {
    let db = fixture();
    let mut name = db.path.as_os_str().to_os_string();
    name.push(".wal");
    std::fs::write(&name, "uncheckpointed").unwrap();
    let bound = Source::bind(
        &db.path,
        Table::Exact {
            schema: "Team.A".into(),
            name: "raw leads".into(),
        },
        file_stamp(&db.path),
    );
    assert!(bound.is_err());
}
