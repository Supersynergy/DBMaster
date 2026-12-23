use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Read,
    path::PathBuf,
    sync::Arc,
    time::Instant,
};

use calamine::Reader;
use dbmaster::formats::{
    csv_reader::write_delimited, excel_reader::write_workbook_with, write_options::XlsxOptions,
};

use super::*;
use crate::app::multi_search::lead_lookup::{
    Control, FieldScope, ResultFilter, RowContext, fuzzy_batch, loaded, mapping::Mappings, open,
};

fn col(report: &DataTable, name: &str) -> usize {
    report.columns.iter().position(|c| c.name == name).unwrap()
}

fn at<'a>(report: &'a DataTable, row: usize, name: &str) -> &'a CellValue {
    &report.rows[row][col(report, name)]
}

fn hit(path: &str, value: &str, role: Role) -> Hit {
    Hit {
        path: PathBuf::from(path),
        table: "＝PRIVATE_TABLE".into(),
        column: "+PRIVATE_COLUMN".into(),
        value: value.into(),
        role,
        distance: 0,
        quality: 10_000,
        alias_match: false,
        tab: None,
        scan_row: Some(987654321),
        origin: None,
        context: RowContext {
            person: Some(("PRIVATE_PERSON_COLUMN".into(), "PRIVATE_PERSON".into())),
            emails: vec!["PRIVATE_EMAIL".into()],
            ..RowContext::default()
        },
        namespace: Some("PRIVATE_NAMESPACE".into()),
        rule_mask: 0,
    }
}

fn lane(path: &str) -> batch::Lane {
    let mut lane = batch::Lane::new(SourceKey::Native(path.into()), "PRIVATE_SOURCE".into());
    lane.checked.insert(Role::Id);
    lane.tables = 1;
    lane
}

fn write_xlsx(path: &Path, report: &DataTable) {
    write_workbook_with(
        path,
        &[("Review".into(), report, None)],
        &XlsxOptions {
            preserve_formulas: true,
            ..XlsxOptions::default()
        },
    )
    .unwrap();
}

fn archive_text(path: &Path) -> Vec<String> {
    let mut zip = zip::ZipArchive::new(File::open(path).unwrap()).unwrap();
    (0..zip.len())
        .filter_map(|i| {
            let mut item = zip.by_index(i).unwrap();
            let name = item.name().unwrap();
            let is_xml = name.ends_with(".xml") || name.ends_with(".rels");
            is_xml.then(|| {
                let mut text = String::new();
                item.read_to_string(&mut text).unwrap();
                text
            })
        })
        .collect()
}

#[test]
fn review_report_guards_formula_and_url_prefixes() {
    for unsafe_text in [
        "=1+2",
        " +1",
        "\t-1",
        "\u{0001}@SUM(1)",
        "＝1",
        "＋1",
        "－1",
        "＠1",
        "\u{feff}\u{200b}\u{2060}\u{200d} =1",
        "\u{00ad}\u{061c}HTTPS://example.test/a",
        "http://example.test",
        " ftp://example.test",
        "file:///tmp/x",
        "mailto:a@example.test",
    ] {
        assert_eq!(guarded(unsafe_text), format!("text: {unsafe_text}"));
    }
    for text in ["00120", "12-34", "user@example.test", "name=note"] {
        assert_eq!(guarded(text), text);
    }
}

#[test]
fn review_report_full_and_redacted_csv_xlsx_are_detached_and_safe() {
    let path = "－PRIVATE_PATH";
    let mut loaded_hit = hit(path, "https://example.test/PRIVATE_LINK", Role::Id);
    loaded_hit.tab = Some(9191);
    let mut loaded = batch::Lane::new(
        SourceKey::Loaded(9191),
        "\u{feff}\u{200b}mailto:PRIVATE_TAB".into(),
    );
    loaded.checked.insert(Role::Id);
    loaded.add(1, loaded_hit);
    let mut native = lane(path);
    native.issues.push("PRIVATE_ERROR".into());
    native.partial = true;
    native.add(0, hit(path, "00120", Role::Id));
    let input = "00120\n\u{feff}\u{200b}＝PRIVATE_INPUT";
    let result = batch::ResultSet {
        request: Arc::new(batch::Request::parse(input).unwrap()),
        lanes: vec![native, loaded],
    };
    let dir = tempfile::tempdir().unwrap();
    for privacy in [Privacy::Full, Privacy::Redacted] {
        let report = for_batch(&result, privacy).unwrap();
        assert_eq!(report.source_path, None);
        assert!(report.db_meta.is_none());
        assert!(report.formulas.is_empty());
        assert_eq!(
            report.columns[col(&report, "match_value")].data_type,
            "Utf8"
        );
        let csv = dir.path().join("review.csv");
        let xlsx = dir.path().join("review.xlsx");
        write_delimited(&csv, b',', &report).unwrap();
        write_xlsx(&xlsx, &report);

        let csv = fs::read_to_string(csv).unwrap();
        let records = csv::Reader::from_reader(csv.as_bytes())
            .records()
            .collect::<csv::Result<Vec<_>>>()
            .unwrap();
        let mut book = calamine::open_workbook_auto(&xlsx).unwrap();
        let sheet = book.worksheet_range("Review").unwrap();
        let xml = archive_text(&xlsx).join("\n");
        assert!(!xml.contains("<f>") && !xml.contains("<f "));
        assert!(!xml.contains("<hyperlink") && !xml.contains("/hyperlink"));
        for secret in [
            "PRIVATE_ERROR",
            "PRIVATE_NAMESPACE",
            "PRIVATE_PERSON",
            "PRIVATE_EMAIL",
            "987654321",
            "9191",
        ] {
            assert!(
                !xml.contains(secret) && !csv.contains(secret),
                "unexpected metadata"
            );
        }
        let match_col = col(&report, "match_value");
        let input_col = col(&report, "input");
        if privacy == Privacy::Full {
            assert_eq!(at(&report, 1, "input"), &CellValue::String("00120".into()));
            assert_eq!(
                sheet.get((2, match_col)),
                Some(&calamine::Data::String("00120".into()))
            );
            assert_eq!(&records[1][input_col], "00120");
            for (row, column, expected) in [
                (1, "source_path", "text: －PRIVATE_PATH"),
                (1, "table", "text: ＝PRIVATE_TABLE"),
                (1, "column", "text: +PRIVATE_COLUMN"),
                (2, "input", "text: \u{feff}\u{200b}＝PRIVATE_INPUT"),
                (3, "source", "text: \u{feff}\u{200b}mailto:PRIVATE_TAB"),
                (3, "match_value", "text: https://example.test/PRIVATE_LINK"),
            ] {
                assert_eq!(
                    at(&report, row, column),
                    &CellValue::String(expected.into())
                );
                assert_eq!(&records[row][col(&report, column)], expected);
            }
        } else {
            assert!(!xml.contains("PRIVATE") && !csv.contains("PRIVATE"));
            assert!(!xml.contains("00120") && !csv.contains("00120"));
            assert!(
                report
                    .rows
                    .iter()
                    .all(|row| row[input_col] == CellValue::Null
                        && row[match_col] == CellValue::Null)
            );
            assert_eq!(
                at(&report, 1, "source"),
                &CellValue::String("source_1".into())
            );
            assert_eq!(
                at(&report, 3, "source"),
                &CellValue::String("source_2".into())
            );
            assert_eq!(at(&report, 1, "source"), at(&report, 4, "source"));
            assert_eq!(at(&report, 3, "source"), at(&report, 5, "source"));
            assert_eq!(
                at(&report, 1, "table"),
                &CellValue::String("table_1".into())
            );
            assert_eq!(
                at(&report, 3, "table"),
                &CellValue::String("table_2".into())
            );
        }
    }
}

#[test]
fn review_report_preserves_batch_lines_duplicates_and_negative_coverage() {
    let request = Arc::new(batch::Request::parse("\n001\n\nmissing\n001").unwrap());
    for partial in [false, true] {
        let mut first = lane("first");
        first.add(0, hit("first", "001", Role::Id));
        let mut second = lane("second");
        second.add(0, hit("second", "001", Role::Id));
        if partial {
            second.partial = true;
            second.issues.push("reason not to copy".into());
        }
        let result = batch::ResultSet {
            request: request.clone(),
            lanes: vec![first, second],
        };
        let report = for_batch(&result, Privacy::Redacted).unwrap();
        assert_eq!(report.rows.len(), 9);
        for (row, line, slot, status) in [
            (0, 2, 1, "ambiguous"),
            (3, 4, 2, if partial { "unchecked" } else { "missing" }),
            (4, 5, 1, "ambiguous"),
        ] {
            assert_eq!(at(&report, row, "kind"), &CellValue::String("input".into()));
            assert_eq!(at(&report, row, "input_line"), &CellValue::Int(line));
            assert_eq!(at(&report, row, "input_group"), &CellValue::Int(slot));
            assert_eq!(
                at(&report, row, "status"),
                &CellValue::String(status.into())
            );
            assert_eq!(
                at(&report, row, "coverage"),
                &CellValue::String(extent(partial).into())
            );
        }
        for (row, rank) in [(1, 1), (2, 2), (5, 1), (6, 2)] {
            assert_eq!(at(&report, row, "witness_rank"), &CellValue::Int(rank));
        }
        assert_eq!(at(&report, 1, "source"), at(&report, 5, "source"));
        assert_eq!(at(&report, 2, "source"), at(&report, 6, "source"));
        assert_eq!(
            at(&report, 8, "coverage"),
            &CellValue::String(extent(partial).into())
        );
        assert_eq!(
            at(&report, 8, "issue_count"),
            &CellValue::Int(i64::from(partial))
        );
    }
}

#[test]
fn review_report_includes_unranked_spelling_without_leaking_redacted_values() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("PRIVATE_ALT_SOURCE.duckdb");
    let alternative = format!("+Anne{}Marix", "-".repeat(256));
    {
        let conn = duckdb::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE people(full_name VARCHAR);
             INSERT INTO people VALUES ('Anne Marie'), ('Anne Marie');",
        )
        .unwrap();
        conn.execute("INSERT INTO people VALUES (?)", [&alternative])
            .unwrap();
    }
    let before = fs::read(&path).unwrap();
    let request = Arc::new(
        batch::Request::in_mode("Anne Marie\nNoMatchZXQ\nAnne Marie", batch::Mode::Person).unwrap(),
    );
    let plan = fuzzy_batch::Plan::build(&request.entries).unwrap();
    let lanes = batch::native_planned(
        vec![path.clone()],
        &batch::ColumnSearch {
            request: &request,
            fuzzy: Some(&plan),
        },
        &Control::default(),
        &FieldScope::default(),
        &Mappings::default(),
    );
    let result = batch::ResultSet { request, lanes };
    assert_eq!(
        result.summary(0).alternative_spelling.unwrap().raw,
        alternative
    );
    assert_eq!(result.summary(1).status, batch::Status::Missing);

    for privacy in [Privacy::Redacted, Privacy::Full] {
        let report = for_batch(&result, privacy).unwrap();
        let csv_path = dir.path().join("review.csv");
        let excel_path = dir.path().join("review.xlsx");
        write_delimited(&csv_path, b',', &report).unwrap();
        write_xlsx(&excel_path, &report);
        let csv = fs::read_to_string(csv_path).unwrap();
        let records = csv::Reader::from_reader(csv.as_bytes())
            .records()
            .collect::<csv::Result<Vec<_>>>()
            .unwrap();
        let mut book = calamine::open_workbook_auto(&excel_path).unwrap();
        let sheet = book.worksheet_range("Review").unwrap();
        let xml = archive_text(&excel_path).join("\n");
        assert!(!xml.contains("<f>") && !xml.contains("<f "));
        assert!(!xml.contains("<hyperlink") && !xml.contains("/hyperlink"));
        for (first, line) in [(0, 1), (5, 3)] {
            assert_eq!(
                at(&report, first, "kind"),
                &CellValue::String("input".into())
            );
            assert_eq!(
                at(&report, first, "status"),
                &CellValue::String("ambiguous".into())
            );
            assert_eq!(at(&report, first + 1, "witness_rank"), &CellValue::Int(1));
            assert_eq!(at(&report, first + 2, "witness_rank"), &CellValue::Int(2));
            let row = first + 3;
            assert_eq!(
                at(&report, row, "kind"),
                &CellValue::String("witness".into())
            );
            assert_eq!(at(&report, row, "witness_rank"), &CellValue::Null);
            assert_eq!(at(&report, row, "input_line"), &CellValue::Int(line));
            assert_eq!(at(&report, row, "input_group"), &CellValue::Int(1));
            assert_eq!(
                at(&report, row, "reason"),
                &CellValue::String("fuzzy_person".into())
            );
            assert_eq!(at(&report, row, "distance"), &CellValue::Int(1));
            assert_eq!(at(&report, row, "source"), at(&report, first + 1, "source"));
            assert_eq!(at(&report, row, "column"), at(&report, first + 1, "column"));
            let c = col(&report, "match_value");
            if privacy == Privacy::Full {
                let protected = format!("text: {alternative}");
                assert_eq!(&records[row][c], protected);
                assert_eq!(
                    sheet.get((row + 1, c)),
                    Some(&calamine::Data::String(protected))
                );
                assert_eq!(
                    at(&report, row, "source_path"),
                    &CellValue::String(path.canonicalize().unwrap().to_string_lossy().into_owned())
                );
            } else {
                assert_eq!(at(&report, row, "match_value"), &CellValue::Null);
                assert_eq!(at(&report, row, "source_path"), &CellValue::Null);
                assert_eq!(&records[row][c], "");
                for private in ["Anne", "Marix", "PRIVATE_ALT_SOURCE", "NoMatchZXQ"] {
                    assert!(!csv.contains(private) && !xml.contains(private));
                }
            }
        }
        assert_eq!(
            at(&report, 4, "status"),
            &CellValue::String("missing".into())
        );
    }
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn review_report_uses_visible_single_witnesses_and_all_coverage() {
    let path = "PRIVATE_FILE";
    let mut shown = hit(path, "shown", Role::Person);
    shown.distance = 2;
    shown.rule_mask = 3;
    let loaded_coverage = |title: &str, partial: bool, changed: bool| loaded::Coverage {
        title: title.into(),
        rows: 4,
        total: Some(if partial { 10 } else { 4 }),
        partial,
        covered: !changed,
        changed,
        omitted: usize::from(partial),
        missing_details: if partial {
            vec![details::Facet::Company]
        } else {
            vec![]
        },
    };
    let snapshot = Snapshot {
        finished: true,
        hits: vec![hit(path, "PRIVATE_HIDDEN", Role::Id), shown],
        errors: BTreeSet::from(["PRIVATE_RULE_OR_ERROR".into()]),
        tables: BTreeSet::from([(path.into(), "＝PRIVATE_TABLE".into())]),
        native_failed: BTreeSet::from([(path.into(), "PRIVATE_FAILED".into())]),
        native_unmatched: BTreeSet::from([(path.into(), "PRIVATE_UNMATCHED".into())]),
        missing_details: BTreeMap::from([(
            (path.into(), "PRIVATE_FAILED".into()),
            vec![details::Facet::City],
        )]),
        loaded: BTreeMap::from([
            (42, loaded_coverage("PRIVATE_COMPLETE_TAB", false, false)),
            (43, loaded_coverage("PRIVATE_PARTIAL_TAB", true, false)),
            (44, loaded_coverage("PRIVATE_CHANGED_TAB", false, true)),
        ]),
        ..Snapshot::default()
    };
    let grouped = groups::View::from_hits(&snapshot.hits);
    let visible = grouped.visible(&snapshot.hits, ResultFilter::Similar, None);
    let report = for_single(&snapshot, "001", false, &visible, None, Privacy::Full).unwrap();
    assert_eq!(at(&report, 0, "row_count"), &CellValue::Int(1));
    assert_eq!(at(&report, 0, "issue_count"), &CellValue::Int(1));
    assert_eq!(
        at(&report, 0, "coverage"),
        &CellValue::String("partial".into())
    );
    assert_eq!(
        at(&report, 1, "match_value"),
        &CellValue::String("shown".into())
    );
    assert_eq!(
        at(&report, 1, "reason"),
        &CellValue::String("fuzzy_person".into())
    );
    assert_eq!(at(&report, 1, "distance"), &CellValue::Int(2));
    assert_eq!(at(&report, 1, "rule_mask"), &CellValue::Int(3));
    let full = format!("{report:?}");
    assert!(!full.contains("PRIVATE_HIDDEN") && !full.contains("PRIVATE_RULE_OR_ERROR"));
    let redacted = for_single(&snapshot, "", true, &visible, None, Privacy::Redacted).unwrap();
    assert_eq!(
        at(&redacted, 1, "reason"),
        &CellValue::String("rule_match".into())
    );
    assert_eq!(at(&redacted, 1, "score"), &CellValue::Null);
    assert_eq!(at(&redacted, 1, "distance"), &CellValue::Null);
    assert!(!format!("{redacted:?}").contains("PRIVATE"));
    assert_eq!(at(&redacted, 1, "table"), at(&redacted, 2, "table"));
    let statuses = redacted
        .rows
        .iter()
        .skip(2)
        .map(|row| row[col(&redacted, "status")].to_string())
        .collect::<Vec<_>>();
    assert_eq!(
        statuses,
        [
            "checked",
            "unmatched",
            "failed",
            "missing_field",
            "complete",
            "partial",
            "missing_field",
            "changed"
        ]
    );
    let filtered = for_single(&snapshot, "", false, &[], None, Privacy::Redacted).unwrap();
    assert_eq!(
        at(&filtered, 0, "status"),
        &CellValue::String("filtered".into())
    );
    for (errors, status) in [(BTreeSet::new(), "empty"), (snapshot.errors, "incomplete")] {
        let report = for_single(
            &Snapshot {
                finished: true,
                errors,
                ..Snapshot::default()
            },
            "",
            false,
            &[],
            None,
            Privacy::Redacted,
        )
        .unwrap();
        assert_eq!(at(&report, 0, "status"), &CellValue::String(status.into()));
    }
}

#[test]
fn review_report_rejects_unfinished_stale_and_oversized_results() {
    assert!(
        for_single(
            &Snapshot::default(),
            "",
            false,
            &[],
            None,
            Privacy::Redacted
        )
        .is_err()
    );
    let finished = Snapshot {
        finished: true,
        ..Snapshot::default()
    };
    let stale = hit("stale", "001", Role::Id);
    let row = groups::Row::default();
    assert!(
        for_single(
            &finished,
            "001",
            false,
            &[(&row, vec![&stale])],
            None,
            Privacy::Redacted
        )
        .is_err()
    );
    let mut report = Report::new(Privacy::Full);
    assert!(
        report
            .push(Row {
                input: txt(&"a".repeat(32_768)),
                ..Row::default()
            })
            .is_err()
    );
    report.table.rows.resize_with(MAX_ROWS, Vec::new);
    assert!(report.push(Row::default()).is_err());
}

#[test]
#[ignore = "opt-in read-only benchmark; prints counts and timings only"]
fn benchmark_real_lead_review_export() {
    let path = PathBuf::from(
        std::env::var_os("DBMASTER_BENCH_DUCKDB").expect("benchmark fixture required"),
    )
    .canonicalize()
    .ok()
    .expect("benchmark fixture unavailable");
    let terms = {
        let conn = open(&path)
            .ok()
            .expect("benchmark fixture could not be opened");
        let mut stmt = conn
            .prepare(
                "SELECT DISTINCT CAST(id AS VARCHAR) AS value FROM main.leads
             WHERE id IS NOT NULL AND length(CAST(id AS VARCHAR)) BETWEEN 1 AND 256
               AND trim(CAST(id AS VARCHAR)) != ''
               AND NOT contains(CAST(id AS VARCHAR), chr(10))
               AND NOT contains(CAST(id AS VARCHAR), chr(13))
             LIMIT 32",
            )
            .ok()
            .expect("benchmark sample could not be prepared");
        let mut rows = stmt
            .query([])
            .ok()
            .expect("benchmark sample could not be queried");
        let mut values = Vec::<String>::new();
        while let Some(row) = rows.next().ok().expect("benchmark sample read failed") {
            values.push(row.get(0).ok().expect("benchmark sample decode failed"));
        }
        values
    };
    assert_eq!(terms.len(), 32, "benchmark fixture needs 32 eligible IDs");
    let request = Arc::new(
        batch::Request::parse(&terms.join("\n"))
            .ok()
            .expect("benchmark input parse failed"),
    );
    let fields = FieldScope {
        schema: "main".into(),
        table: "leads".into(),
        column: "id".into(),
        ..FieldScope::default()
    };
    let start = Instant::now();
    let lanes = batch::native(
        vec![path.clone()],
        &request,
        &Control::default(),
        &fields,
        &Mappings::default(),
    );
    let search = start.elapsed();
    let result = batch::ResultSet { request, lanes };
    assert_eq!(result.lanes.len(), 1);
    assert!(!result.lanes[0].partial);
    assert_eq!(result.lanes[0].tables, 1);
    assert_eq!(result.lanes[0].checked, BTreeSet::from([Role::Id]));
    let mut verified = 0;
    for (slot, term) in result.request.entries.iter().enumerate() {
        let summary = result.summary(slot);
        assert!(!summary.partial && !summary.hits.is_empty());
        for hit in summary.hits {
            assert!(
                hit.path == path
                    && hit.role == Role::Id
                    && hit.column == "id"
                    && hit.value == *term
            );
            verified += 1;
        }
    }
    assert!(verified >= 2, "too few eligible witnesses");
    let start = Instant::now();
    let report = for_batch(&result, Privacy::Redacted).expect("benchmark redacted report failed");
    let build = start.elapsed();
    assert!(report.source_path.is_none() && report.formulas.is_empty());
    assert!(report.rows.iter().all(|row| {
        ["input", "match_value", "source_path"]
            .into_iter()
            .all(|field| row[col(&report, field)] == CellValue::Null)
    }));
    let dir = tempfile::tempdir().expect("benchmark temp directory unavailable");
    let start = Instant::now();
    write_delimited(&dir.path().join("review.csv"), b',', &report)
        .expect("benchmark redacted CSV failed");
    println!(
        "inputs={} witnesses={} rows={} search_ms={} report_us={} csv_us={}",
        result.request.lines.len(),
        verified,
        report.rows.len(),
        search.as_millis(),
        build.as_micros(),
        start.elapsed().as_micros(),
    );
}

#[test]
fn review_report_keeps_failed_file_and_redacts_only_rule_terms() {
    use details::Facet::{City, Company, Person};
    use rules::{Logic, Rule};

    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("working.duckdb");
    let unreadable = d.path().join("PRIVATE_UNREADABLE.duckdb");
    std::fs::write(&unreadable, b"not a database").unwrap();
    let unreadable = unreadable.canonicalize().unwrap();
    let conn = duckdb::Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TABLE sample AS SELECT 'Private Acme' AS company_name, 'Private Bonn' AS city, 'Another' AS full_name").unwrap();
    drop(conn);
    let leaf = |facet, term: &str| Rule::Match {
        facet,
        term: term.into(),
    };
    let rule = Rule::Group {
        op: Logic::Any,
        rules: vec![
            Rule::Group {
                op: Logic::All,
                rules: vec![leaf(Company, "Private Acme"), leaf(City, "Private Bonn")],
            },
            leaf(Person, "Private Other"),
        ],
    };
    let snapshot = super::super::run_scoped(
        vec![path, unreadable.clone()],
        "",
        &Control::default(),
        &FieldScope {
            criteria: details::Criteria {
                rule: Some(rule.clone()),
                ..Default::default()
            },
            ..Default::default()
        },
        &Mappings::default(),
        None,
        |_| {},
    )
    .unwrap();
    assert_eq!(
        snapshot.native_files_failed,
        BTreeSet::from([unreadable.clone()])
    );
    let grouped = groups::View::from_hits(&snapshot.hits);
    let visible = grouped.visible(&snapshot.hits, ResultFilter::All, None);
    assert!(!visible.is_empty());
    let full = for_single(&snapshot, "", true, &visible, Some(&rule), Privacy::Full).unwrap();
    let redacted = for_single(
        &snapshot,
        "",
        true,
        &visible,
        Some(&rule),
        Privacy::Redacted,
    )
    .unwrap();
    for (report, reason, mode) in [
        (
            &full,
            r#"((Company: "Private Acme" AND City: "Private Bonn"))"#,
            Privacy::Full,
        ),
        (
            &redacted,
            r#"((Company: "condition_1" AND City: "condition_2"))"#,
            Privacy::Redacted,
        ),
    ] {
        assert_eq!(
            at(report, 1, "rule_reason"),
            &CellValue::String(reason.into())
        );
        let failed = (0..report.rows.len())
            .find(|&r| at(report, r, "status").to_string() == "failed")
            .unwrap();
        assert_eq!(
            at(report, failed, "coverage"),
            &CellValue::String("partial".into())
        );
        if mode == Privacy::Full {
            assert_eq!(
                at(report, failed, "source_path"),
                &CellValue::String(unreadable.to_string_lossy().into_owned())
            );
        } else {
            assert!(
                at(report, failed, "source")
                    .to_string()
                    .starts_with("source_")
            );
            assert_ne!(at(report, failed, "source"), at(report, 1, "source"));
            assert_eq!(at(report, failed, "source_path"), &CellValue::Null);
            assert!(
                !format!("{report:?}").contains("Private")
                    && !format!("{report:?}").contains("PRIVATE_UNREADABLE")
            );
        }
    }
}
