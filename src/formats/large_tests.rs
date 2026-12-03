use super::*;
use std::io::Write;

fn big_csv(rows: usize) -> tempfile::NamedTempFile {
    let mut f = tempfile::Builder::new().suffix(".csv").tempfile().unwrap();
    writeln!(f, "id,name").unwrap();
    for i in 0..rows {
        writeln!(f, "{i},row{i}").unwrap();
    }
    f.flush().unwrap();
    f
}

#[test]
fn reports_columns_and_row_count_without_loading() {
    let f = big_csv(1000);
    let t = open(f.path()).unwrap();
    assert_eq!(t.row_count(), 1000);
    assert_eq!(t.columns().len(), 2);
    assert_eq!(t.columns()[0].name, "id");
}

#[test]
fn pages_from_the_middle() {
    let f = big_csv(1000);
    let t = open(f.path()).unwrap();
    // Ordered, because DuckDB parallelises a CSV scan: OFFSET without an
    // ORDER BY is a slice of an unspecified order, so asserting a value
    // there would be asserting an accident.
    let page = t.page(500, 3, Some((0, true)), None).unwrap();
    assert_eq!(page.row_count(), 3);
    assert_eq!(page.get(0, 0).unwrap().to_string(), "500");
    assert_eq!(page.total_rows, Some(1000), "the page knows its whole");
    assert_eq!(page.row_offset, 500);
    // Unordered still pages, it just does not promise which rows.
    assert_eq!(t.page(500, 3, None, None).unwrap().row_count(), 3);
}

#[test]
fn sorts_descending_on_a_column() {
    let f = big_csv(100);
    let t = open(f.path()).unwrap();
    let page = t.page(0, 1, Some((0, false)), None).unwrap();
    assert_eq!(page.get(0, 0).unwrap().to_string(), "99");
}

#[test]
fn filters_and_counts() {
    let f = big_csv(100);
    let t = open(f.path()).unwrap();
    let filter = "\"name\" = 'row7'";
    assert_eq!(t.filtered_count(Some(filter)).unwrap(), 1);
    let page = t.page(0, 10, None, Some(filter)).unwrap();
    assert_eq!(page.row_count(), 1);
}

#[test]
fn refuses_a_format_duckdb_cannot_scan() {
    let f = tempfile::Builder::new().suffix(".sav").tempfile().unwrap();
    assert!(ScanKind::for_path(f.path()).is_none());
}

#[test]
fn exports_the_whole_file_or_what_the_filter_keeps_in_order() {
    let f = big_csv(1000);
    let t = open(f.path()).unwrap();
    let dir = tempfile::tempdir().unwrap();

    // Whole file, sorted descending, as a semicolon CSV with a BOM.
    let out = dir.path().join("all.csv");
    let fmt = ExportFormat::Delimited {
        delimiter: b';',
        decimal_comma: false,
        bom: true,
    };
    let (job, _) = t
        .export_job(&out, fmt, Some((0, false)), String::new())
        .unwrap();
    assert_eq!(job().unwrap(), 1000);
    let bytes = std::fs::read(&out).unwrap();
    assert!(bytes.starts_with(b"\xEF\xBB\xBF"), "the BOM goes first");
    let text = String::from_utf8(bytes[3..].to_vec()).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "id;name");
    assert_eq!(lines[1], "999;row999");
    assert_eq!(lines.len(), 1001);
    let leftovers: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
    assert_eq!(leftovers.len(), 1, "no temp file stays behind");

    // What a filter keeps, as Parquet, read back.
    let out = dir.path().join("some.parquet");
    let fmt = ExportFormat::for_path(&out, None, &Default::default()).unwrap();
    let (job, _) = t
        .export_job(&out, fmt, Some((0, true)), "id < 10".to_string())
        .unwrap();
    assert_eq!(job().unwrap(), 10);
    let back = open(&out).unwrap();
    assert_eq!(back.row_count(), 10);
    assert_eq!(
        back.page(0, 1, None, None)
            .unwrap()
            .get(0, 1)
            .unwrap()
            .to_string(),
        "row0"
    );
}

#[test]
fn tab_and_tsv_page_with_tab_delimiters_and_only_skip_a_real_directive() {
    let dir = tempfile::tempdir().unwrap();
    for suffix in ["tab", "TSV"] {
        let path = dir.path().join(format!("source.{suffix}"));
        let rows = "id\tname\n1\tAcme, GmbH\n2\tBeta; Ltd\n";
        for directive in ["", "sep=\t\n"] {
            std::fs::write(&path, format!("{directive}{rows}")).unwrap();
            let table = open(&path).unwrap();
            assert_eq!(table.row_count(), 2);
            assert_eq!(table.columns()[0].name, "id");
            let page = table.page(0, 1, Some((0, true)), None).unwrap();
            assert_eq!(page.get(0, 1).unwrap().to_string(), "Acme, GmbH");
            let out = dir.path().join("copy.tab");
            let fmt = ExportFormat::for_path(&out, None, &Default::default()).unwrap();
            let (job, _) = table.export_job(&out, fmt, Some((0, true)), String::new()).unwrap();
            assert_eq!(job().unwrap(), 2);
            let back = std::fs::read_to_string(out).unwrap();
            assert_eq!(back, rows);
        }
        std::fs::write(&path, "10\t20\n30\t40\n50\t60\n").unwrap();
        let without_header = open(&path).unwrap();
        assert_eq!(without_header.row_count(), 3);
        let page = without_header.page(0, 1, Some((0, true)), None).unwrap();
        assert_eq!(page.get(0, 0).unwrap().to_string(), "10");
        assert_eq!(page.get(0, 1).unwrap().to_string(), "20");
        std::fs::write(&path, "sep=;\nid;company\n1;nope\n").unwrap();
        assert!(open(&path).is_err());
    }
}

#[test]
fn parq_alias_roundtrips_a_paged_parquet_export() {
    let src = big_csv(50);
    let table = open(src.path()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("export.PARQ");
    let fmt = ExportFormat::for_path(&target, None, &Default::default()).unwrap();
    let (job, _) = table.export_job(&target, fmt, Some((0, true)), "id >= 25".into()).unwrap();
    assert_eq!(job().unwrap(), 25);
    let back = open(&target).unwrap();
    assert_eq!(back.row_count(), 25);
    assert_eq!(back.page(0, 1, Some((0, true)), None).unwrap().get(0, 0).unwrap().to_string(), "25");
}

#[test]
fn exports_decimal_commas_and_refuses_formats_copy_cannot_write() {
    let mut f = tempfile::Builder::new().suffix(".csv").tempfile().unwrap();
    writeln!(f, "x").unwrap();
    writeln!(f, "1.5").unwrap();
    f.flush().unwrap();
    let t = open(f.path()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("eu.csv");
    let fmt = ExportFormat::for_path(&out, Some((b';', true, false)), &Default::default()).unwrap();
    let (job, _) = t.export_job(&out, fmt, None, String::new()).unwrap();
    if let Err(e) = job() {
        panic!("{e:#}");
    }
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "x\n1,5\n");
    assert!(
        ExportFormat::for_path(&dir.path().join("a.xlsx"), None, &Default::default()).is_none()
    );
}

#[test]
fn native_duckdb_pages_sorted_and_filtered_without_writing_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("leads.duckdb");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            r#"CREATE SCHEMA "local.crm";
               CREATE TABLE "local.crm"."12""leads" AS
                  SELECT i AS id, i % 2 AS bucket, i % 2 AS rowid FROM range(350) r(i);"#,
        )
        .unwrap();
    }
    let before = std::fs::read(&path).unwrap();
    let tables = crate::formats::duckdb_reader::list_paged_tables(&path).unwrap();
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].row_count, None);
    let handle = open_duckdb_table(&path, &tables[0].qualified_name()).unwrap();
    assert_eq!(handle.row_count(), 350);
    assert!(
        handle
            .conn
            .execute("CREATE TABLE forbidden (x int)", [])
            .is_err()
    );
    let first = handle.page(0, 100, None, None).unwrap();
    assert_eq!(first.row_count(), 100);
    assert_eq!(first.get(99, 0).unwrap().to_string(), "99");
    let (page, count) = handle
        .page_job(100, 50, Some((1, true)), "id >= 100".into(), true)
        .unwrap()()
    .unwrap();
    assert_eq!(count, Some(250));
    // The visible 'rowid' column shadows the pseudocolumn and contains
    // duplicates. Ties still retain physical order across the page seam.
    assert_eq!(page.get(0, 0).unwrap().to_string(), "300");
    assert_eq!(page.get(24, 0).unwrap().to_string(), "348");
    assert_eq!(page.get(25, 0).unwrap().to_string(), "101");
    let freq = handle.value_frequency_job(1, "", 3).unwrap()().unwrap();
    assert_eq!(freq.rows.len(), 2);
    assert_eq!(freq.rows[0].count, 175);
    let target = dir.path().join("filtered.parquet");
    let (export, _) = handle
        .export_job(
            &target,
            ExportFormat::Parquet {
                codec: "zstd".into(),
                row_group_size: None,
            },
            Some((1, true)),
            "id >= 100".into(),
        )
        .unwrap();
    assert_eq!(export().unwrap(), 250);
    assert_eq!(open(&target).unwrap().row_count(), 250);
    drop(handle);
    assert_eq!(std::fs::read(path).unwrap(), before);
}

#[test]
#[ignore = "opt-in local DuckDB benchmark; does not print row data"]
fn benchmark_native_duckdb_page() {
    use std::time::Instant;

    let path = std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap();
    let path = Path::new(&path);
    let table = std::env::var("DBMASTER_BENCH_TABLE").unwrap();
    let total = Instant::now();
    let catalogue = crate::formats::duckdb_reader::list_paged_tables(path).unwrap();
    let listed = total.elapsed();
    let handle = open_duckdb_table(path, &table).unwrap();
    let described = total.elapsed();
    let first = handle.page(0, 100, None, None).unwrap();
    let first_elapsed = total.elapsed();
    let deep_at = handle.row_count().saturating_sub(100) / 2;
    let deep = handle.page(deep_at, 100, None, None).unwrap();
    let deep_elapsed = total.elapsed() - first_elapsed;
    assert_eq!(first.row_count(), 100);
    assert_eq!(deep.row_count(), 100);
    assert_eq!(deep.row_offset, deep_at);
    println!(
        "catalogue_ms={} catalogue_tables={} open_ms={} first_total_ms={} deep_page_ms={} rows={} columns={}",
        listed.as_millis(),
        catalogue.len(),
        (described - listed).as_millis(),
        first_elapsed.as_millis(),
        deep_elapsed.as_millis(),
        handle.row_count(),
        handle.columns().len()
    );
}

#[test]
fn locate_native_duckdb_null_only_matches_null_and_keeps_a_dense_page_after_deletions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nulls.duckdb");
    let conn = duckdb::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE native_data AS SELECT i, CASE WHEN i = 1200 THEN NULL ELSE '' END AS k
            FROM range(1260) r(i);
         DELETE FROM native_data WHERE i % 7 = 0;",
    )
    .unwrap();
    drop(conn);
    let handle = open_duckdb_table(&path, "native_data").unwrap();
    let (page, row, col) = handle.locate_duckdb_row(1200, "k", "null", 100).unwrap();
    assert_eq!(col, 1);
    assert_eq!(page.row_count(), 100);
    assert_eq!(page.row_offset + row, 1028);
    assert_eq!(page.get(row, 0), Some(&CellValue::Int(1200)));
    assert_eq!(page.get(row, col), Some(&CellValue::Null));
    assert!(handle.locate_duckdb_row(1201, "k", "null", 100).is_err());
    assert!(handle.locate_duckdb_row(1197, "k", "null", 100).is_err());
}
