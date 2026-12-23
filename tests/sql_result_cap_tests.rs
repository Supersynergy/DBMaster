use dbmaster::data::{CellValue, ColumnInfo, DataTable};
use dbmaster::sql::{DataFeed, JobQuery, SqlWorkspace, run_query};

/// SQL results honour the initial-load row cap: an unbounded SELECT must
/// stop collecting at the cap instead of materialising every row (a huge
/// server-side result used to OOM-crash the app). Lives in its own test
/// binary because the guard mutates a process-wide atomic.
#[test]
fn test_sql_result_stops_at_initial_load_row_cap() {
    let mut table = DataTable::empty();
    table.columns = vec![ColumnInfo {
        name: "n".to_string(),
        data_type: "Int64".to_string(),
    }];
    table.rows = (0..10).map(|i| vec![CellValue::Int(i)]).collect();

    let _guard = dbmaster::formats::InitialLoadRowsGuard::new(3);
    let result = run_query(&table, "SELECT * FROM data").unwrap();
    assert_eq!(
        result.table.row_count(),
        3,
        "result capped at the guard value"
    );
    // First rows come through intact, in order.
    assert_eq!(result.table.get(0, 0), Some(&CellValue::Int(0)));
    assert_eq!(result.table.get(2, 0), Some(&CellValue::Int(2)));

    // Called here rather than a `#[test]` of its own: the guard is one number
    // for the whole process, and tests in a binary run in parallel.
    aggregates_cover_every_queried_row_not_the_page();
}

/// Rows on screen, and the row cap the guard above sets.
const PAGE: usize = 3;

/// `id, region, amount`. Page one is ids 1 to 3, every `b` lies past it, and
/// one amount is empty.
const SALES: [(i64, &str, Option<i64>); 8] = [
    (1, "a", Some(10)),
    (2, "a", Some(-4)),
    (3, "a", Some(7)),
    (4, "b", Some(100)),
    (5, "b", None),
    (6, "b", Some(-30)),
    (7, "b", Some(5)),
    (8, "a", Some(2)),
];

fn sales_table() -> DataTable {
    let mut table = DataTable::empty();
    table.columns = [("id", "Int64"), ("region", "Utf8"), ("amount", "Int64")]
        .map(|(name, data_type)| ColumnInfo {
            name: name.to_string(),
            data_type: data_type.to_string(),
        })
        .to_vec();
    table.rows = SALES
        .iter()
        .map(|(id, region, amount)| {
            vec![
                CellValue::Int(*id),
                CellValue::String(region.to_string()),
                amount.map_or(CellValue::Null, CellValue::Int),
            ]
        })
        .collect();
    table
}

/// Run `sql` as the SQL panel's Run does: a job on the workspace's second
/// connection, off this thread, handing back one page and the exact total.
fn run_in_panel(ws: &SqlWorkspace, sql: &str) -> (DataTable, Option<usize>) {
    let query = JobQuery {
        sql: sql.to_string(),
        page_rows: PAGE,
        slot: 1,
    };
    let (job, _) = ws.run_job(None, None, Some(query)).unwrap();
    let done = std::thread::spawn(job).join().unwrap();
    let paged = done.query.unwrap().unwrap();
    (paged.outcome.table, paged.total_rows)
}

/// A SUM or COUNT answers for every row the query matches, however few rows
/// fit on screen, on each way the app gets a table into SQL.
fn aggregates_cover_every_queried_row_not_the_page() {
    let table = sales_table();

    // An ordinary tab: its rows are copied into `data` a slice at a time.
    let ws = SqlWorkspace::new().unwrap();
    let (tx, rx) = std::sync::mpsc::sync_channel(SALES.len());
    for rows in table.rows.chunks(2) {
        let mut slice = table.clone();
        slice.rows = rows.to_vec();
        tx.send(Some(slice)).unwrap();
    }
    tx.send(None).unwrap();
    let feed = DataFeed {
        columns: table.columns.clone(),
        rows: rx,
    };
    let (copy, _) = ws.run_job(Some(feed), None, None).unwrap();
    let copied = std::thread::spawn(copy).join().unwrap().copied;
    assert_eq!(copied, Some(Ok(SALES.len())));
    check_aggregates("tab", true, |sql| run_in_panel(&ws, sql));

    // A large-file tab: `data` scans the file, the tab holds only a page.
    let mut csv = tempfile::Builder::new().suffix(".csv").tempfile().unwrap();
    let mut text = String::from("id,region,amount\n");
    for (id, region, amount) in SALES {
        let amount = amount.map_or(String::new(), |a| a.to_string());
        text.push_str(&format!("{id},{region},{amount}\n"));
    }
    std::io::Write::write_all(&mut csv, text.as_bytes()).unwrap();
    let mut ws = SqlWorkspace::new().unwrap();
    ws.set_active_scan(csv.path(), SALES.len()).unwrap();
    check_aggregates("large file", true, |sql| run_in_panel(&ws, sql));

    // The one-shot path: no paging, only the row cap.
    check_aggregates("run_query", false, |sql| {
        (run_query(&table, sql).unwrap().table, None)
    });
}

fn check_aggregates(
    path: &str,
    paged: bool,
    mut run: impl FnMut(&str) -> (DataTable, Option<usize>),
) {
    let int = CellValue::Int;
    // DuckDB sums a BIGINT as a HUGEINT, which arrives as its digits.
    let sum = |digits: &str| CellValue::String(digits.to_string());

    // Counter-check: plain SELECTs do stop at the page, and only the total
    // tells of the rows behind it.
    for (filter, ids, total) in [("", [1, 2, 3], 8), ("WHERE region = 'b'", [4, 5, 6], 4)] {
        let (page, all) = run(&format!("SELECT id FROM data {filter} ORDER BY id"));
        assert_eq!(page.rows, ids.map(|id| vec![int(id)]), "{path}: {filter}");
        assert_eq!(all, paged.then_some(total), "{path}: {filter}");
    }

    // (filter, answer over every matching row, answer over page one alone)
    let cases = [
        ("", [int(8), int(7), sum("90")], [int(3), int(3), sum("13")]),
        (
            "WHERE region = 'b'",
            [int(4), int(3), sum("75")],
            [int(0), int(0), CellValue::Null],
        ),
        (
            "WHERE amount < 0",
            [int(2), int(2), sum("-34")],
            [int(1), int(1), sum("-4")],
        ),
    ];
    for (filter, every_row, page_one) in cases {
        let select = "SELECT COUNT(*), COUNT(amount), SUM(amount) FROM";
        let (all, _) = run(&format!("{select} data {filter}"));
        assert_eq!(all.rows, [every_row.to_vec()], "{path}: {filter}");
        let (page, _) = run(&format!(
            "{select} (SELECT * FROM data ORDER BY id LIMIT {PAGE}) {filter}"
        ));
        assert_eq!(page.rows, [page_one.to_vec()], "{path}, page: {filter}");
    }
}
