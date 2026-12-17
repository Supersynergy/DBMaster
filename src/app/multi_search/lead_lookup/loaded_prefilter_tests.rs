use super::*;

fn compare_file(
    conn: &Connection,
    source: &Arc<delimited::Binding>,
    request: &batch::Request,
    needles: &ExactNeedles<'_>,
) -> (batch::Lane, usize) {
    let path = source.canonical();
    let mut lane = batch::Lane::new(SourceKey::Native(path.into()), "contacts".into());
    let control = Control::default();
    let query = request.projection();
    let mut candidates = 0;
    let (rows, omitted) = scan_projection(
        &[(0, "email".into(), Role::Email), (1, "id".into(), Role::Id)],
        &details::Columns::default(),
        None,
        &query,
        Phase::Exact,
        &control,
        needles,
        |visitor| {
            source.visit_with_positions(&control, |row, record, position| {
                let record = CsvRow { record, projection: None };
                #[cfg(unix)]
                let projected = ProjectedRow::Csv(record, position);
                #[cfg(not(unix))]
                let projected = {
                    let _ = position;
                    ProjectedRow::Csv(record)
                };
                visitor(row, projected)
            })
        },
        |column| {
            candidates += column.values.len();
            Consumer::search_batch_column(
                conn,
                &batch::ColumnSearch {
                    request,
                    fuzzy: None,
                },
                &control,
                &mut lane,
                None,
                path,
                "contacts",
                column.name,
                column.role,
                None,
                std::mem::take(&mut column.values),
                column.checks.iter_mut().map(std::mem::take).collect(),
                &column.rows,
                &[],
                &[],
                DiskEvidence::for_delimited(source, &column.proofs),
            )
        },
    )
    .unwrap();
    assert!(rows > 4 && omitted == 0);
    // This helper drives the projection directly. Publish coverage only
    // after the full file and its source stamp were checked.
    lane.checked.extend([Role::Email, Role::Id]);
    lane.tables = 1;
    (lane, candidates)
}

fn assert_matches(request: Arc<batch::Request>, old: batch::Lane, new: batch::Lane) {
    let result = |lane| batch::ResultSet {
        request: Arc::clone(&request),
        lanes: vec![lane],
    };
    let before = result(old);
    let after = result(new);
    for (slot, (value, role)) in [
        ("KATE@EXAMPLE.test", Role::Email),
        ("İda@Example.test", Role::Email),
        ("ÄNNE@MÜNCHEN.example", Role::Email),
        ("001", Role::Id),
    ]
    .into_iter()
    .enumerate()
    {
        let expected = before.summary(slot);
        let found = after.summary(slot);
        assert_eq!(found.status, batch::Status::Found);
        assert_eq!(found.status, expected.status);
        let (prior, hit) = (expected.hits[0], found.hits[0]);
        assert_eq!((hit.value.as_str(), hit.role), (value, role));
        assert_eq!(
            (hit.column.as_str(), hit.scan_row),
            (prior.column.as_str(), prior.scan_row)
        );
        assert_eq!(hit.path, prior.path);
        #[cfg(unix)]
        {
            let Some(origin::Anchor::Delimited(bookmark)) = &hit.origin else {
                panic!("match lost the original record");
            };
            let record = bookmark
                .read_checked(&Control::default(), &hit.column)
                .unwrap();
            assert_eq!(
                record.table.get(0, record.column).unwrap().to_string(),
                value
            );
        }
    }
    for slot in [4, 5] {
        assert_eq!(before.summary(slot).status, batch::Status::Missing);
        assert_eq!(after.summary(slot).status, batch::Status::Missing);
    }
}

fn fixture(dir: &std::path::Path, unrelated: usize) -> Arc<delimited::Binding> {
    let path = dir.join("contacts.csv");
    let mut writer = csv::Writer::from_path(&path).unwrap();
    writer.write_record(["email", "id"]).unwrap();
    for row in 0..unrelated {
        writer
            .write_record([format!("SAMPLE{row}@EXAMPLE.test"), row.to_string()])
            .unwrap();
    }
    writer.write_record(["KATE@EXAMPLE.test", "001"]).unwrap();
    writer.write_record(["İda@Example.test", "id-two"]).unwrap();
    writer
        .write_record(["ÄNNE@MÜNCHEN.example", "id-three"])
        .unwrap();
    writer
        .write_record(["ANNE@MÜNCHEN.example", "id-four"])
        .unwrap();
    writer.flush().unwrap();
    Arc::new(delimited::Binding::capture(&path, b',', vec!["email".into(), "id".into()]).unwrap())
}

fn request() -> Arc<batch::Request> {
    Arc::new(batch::Request::parse(
        "\u{a0}Kate@example.test\u{2002}\nida@example.test\nänne@münchen.example\n001\nanne@munchen.example\n0001",
    ).unwrap())
}

#[test]
fn mixed_email_prefilter_keeps_exact_disk_matches_and_original_rows() {
    let dir = tempfile::tempdir().unwrap();
    let source = fixture(dir.path(), 600);
    let request = request();
    let conn = matching_connection().unwrap();
    let legacy = ExactNeedles::new(request.entries.iter().map(String::as_str));
    let optimized = ExactNeedles::for_batch(&conn, &request);

    // Check SQL-derived folding and the conservative non-ASCII path.
    assert!(optimized.accepts("KATE@EXAMPLE.test", Role::Email));
    assert!(optimized.accepts("İda@Example.test", Role::Email));
    assert!(!optimized.accepts("SAMPLE0@EXAMPLE.test", Role::Email));
    assert!(!optimized.accepts("001", Role::Email));
    assert!(optimized.accepts("001", Role::Id));
    let (before, unfiltered) = compare_file(&conn, &source, &request, &legacy);
    let (after, filtered) = compare_file(&conn, &source, &request, &optimized);
    assert_eq!((unfiltered, filtered), (605, 5));
    assert_matches(request, before, after);
}

#[test]
#[ignore = "opt-in synthetic mixed email CSV benchmark"]
fn benchmark_mixed_email_disk_prefilter() {
    let dir = tempfile::tempdir().unwrap();
    let source = fixture(dir.path(), 150_000);
    let request = request();
    for reverse in [false, true, false, true] {
        let run = |prefilter| {
            let conn = matching_connection().unwrap();
            let start = Instant::now();
            let filter = if prefilter {
                ExactNeedles::for_batch(&conn, &request)
            } else {
                ExactNeedles::new(request.entries.iter().map(String::as_str))
            };
            let (lane, candidates) = compare_file(&conn, &source, &request, &filter);
            (lane, candidates, start.elapsed().as_micros())
        };
        let (before, after) = if reverse {
            let after = run(true);
            (run(false), after)
        } else {
            let before = run(false);
            (before, run(true))
        };
        assert_eq!((before.1, after.1), (150_005, 5));
        assert_matches(Arc::clone(&request), before.0, after.0);
        println!(
            "mixed_csv reverse={reverse} prior_candidates={} filtered_candidates={} prior_us={} filtered_us={}",
            before.1, after.1, before.2, after.2
        );
    }
}

fn loaded_fixture(unrelated: usize) -> TabState {
    use dbmaster::data::ColumnInfo;
    let mut tab = TabState::new(Default::default());
    let mut rows: Vec<_> = (0..unrelated)
        .map(|row| {
            vec![
                CellValue::String(format!("sample{row}@example.test")),
                CellValue::Int(row as i64),
            ]
        })
        .collect();
    for (email, id) in [
        ("KATE@EXAMPLE.test", "001"),
        ("İda@Example.test", "id-two"),
        ("ÄNNE@MÜNCHEN.example", "id-three"),
        ("ANNE@MÜNCHEN.example", "id-four"),
    ] {
        rows.push(vec![
            CellValue::String(email.into()),
            CellValue::String(id.into()),
        ]);
    }
    tab.table = DataTable {
        columns: vec![
            ColumnInfo {
                name: "email".into(),
                data_type: "Utf8".into(),
            },
            ColumnInfo {
                name: "id".into(),
                data_type: "Utf8".into(),
            },
        ],
        rows,
        ..DataTable::empty()
    };
    tab
}

fn compare_loaded(
    conn: &Connection,
    tab: &TabState,
    request: &batch::Request,
    email_filter: Option<HashSet<String>>,
    filter_ids: bool,
) -> (batch::Lane, usize, usize) {
    let target = Target::from_tab(tab, &mapping::Mappings::default());
    let id = tab.id.0;
    let table = target.table.clone();
    let mut lane = target.batch_lane(request, std::slice::from_ref(tab));
    let (tx, _) = std::sync::mpsc::sync_channel(2);
    let mut producer = Producer::for_batch(tx, vec![target], request);
    if !filter_ids {
        producer.batch_numeric_ids = None;
    }
    let phase = request.phase();
    let query = request.projection();
    producer.begin_with_email_filter(phase, email_filter);
    let mut email_candidates = 0;
    let mut id_candidates = 0;
    let mut finished = false;
    while producer.phase.is_some() {
        match producer.next(std::slice::from_ref(tab), &query) {
            Some(Feed::Batch {
                role,
                values,
                anchors,
                column,
                rows,
                omitted,
                limited,
                ..
            }) => {
                assert!(!limited && omitted == 0);
                if role == Role::Email {
                    email_candidates += values.len();
                } else if role == Role::Id {
                    id_candidates += values.len();
                }
                Consumer::search_batch_column(
                    conn,
                    &batch::ColumnSearch {
                        request,
                        fuzzy: None,
                    },
                    &Control::default(),
                    &mut lane,
                    Some(id),
                    std::path::Path::new(""),
                    &table,
                    &column,
                    role,
                    None,
                    values,
                    Vec::new(),
                    &rows,
                    &anchors,
                    &[],
                    None,
                )
                .unwrap();
            }
            Some(Feed::Coverage {
                rows,
                partial,
                changed,
                ..
            }) => {
                assert_eq!(rows, tab.table.row_count());
                assert!(!partial && !changed);
            }
            Some(Feed::TableEnd { id: ended }) => {
                assert_eq!(id, ended);
                finished = true;
            }
            _ => {}
        }
    }
    assert!(finished && !lane.partial);
    (lane, email_candidates, id_candidates)
}

fn assert_loaded_matches(request: Arc<batch::Request>, old: batch::Lane, new: batch::Lane) {
    let result = |lane| batch::ResultSet {
        request: Arc::clone(&request),
        lanes: vec![lane],
    };
    let before = result(old);
    let after = result(new);
    for slot in 0..6 {
        let prior = before.summary(slot);
        let hit = after.summary(slot);
        assert_eq!(hit.status, prior.status);
        if slot < 4 {
            assert_eq!(hit.status, batch::Status::Found);
            let (new, old) = (hit.hits[0], prior.hits[0]);
            assert_eq!(
                (new.value.as_str(), new.scan_row),
                (old.value.as_str(), old.scan_row)
            );
            assert_eq!(
                (&new.column, new.role, new.tab),
                (&old.column, old.role, old.tab)
            );
            assert!(matches!(new.origin, Some(origin::Anchor::Loaded(_))));
        } else {
            assert_eq!(hit.status, batch::Status::Missing);
        }
    }
}

#[test]
fn loaded_mixed_email_prefilter_keeps_exact_rows_and_missing_status() {
    let tab = loaded_fixture(600);
    let request = request();
    let conn = matching_connection().unwrap();
    let keys = ExactNeedles::for_batch(&conn, &request).emails;
    let (before, unfiltered, _) = compare_loaded(&conn, &tab, &request, None, true);
    let (after, filtered, _) = compare_loaded(&conn, &tab, &request, keys, true);
    assert_eq!((unfiltered, filtered), (604, 4));
    assert_loaded_matches(request, before, after);
}

#[test]
#[ignore = "opt-in synthetic mixed email open-table benchmark"]
fn benchmark_mixed_email_loaded_prefilter() {
    let tab = loaded_fixture(150_000);
    let request = request();
    for reverse in [false, true, false, true] {
        let run = |prefilter| {
            let conn = matching_connection().unwrap();
            let start = Instant::now();
            let filter = if prefilter {
                ExactNeedles::for_batch(&conn, &request).emails
            } else {
                None
            };
            let (lane, candidates, _) = compare_loaded(&conn, &tab, &request, filter, true);
            (lane, candidates, start.elapsed().as_micros())
        };
        let (before, after) = if reverse {
            let after = run(true);
            (run(false), after)
        } else {
            let before = run(false);
            (before, run(true))
        };
        assert_eq!((before.1, after.1), (150_004, 4));
        assert_loaded_matches(Arc::clone(&request), before.0, after.0);
        println!(
            "mixed_loaded reverse={reverse} prior_candidates={} filtered_candidates={} prior_us={} filtered_us={}",
            before.1, after.1, before.2, after.2,
        );
    }
}

fn loaded_id_fixture(unrelated: usize) -> TabState {
    let mut tab = loaded_fixture(unrelated);
    for (i, id) in [
        CellValue::String("001".into()),
        CellValue::String("+1".into()),
        CellValue::String(" 1 ".into()),
        CellValue::String("-0".into()),
        CellValue::Int(i64::MIN),
        CellValue::Int(i64::MAX),
    ]
    .into_iter()
    .enumerate()
    {
        tab.table
            .rows
            .push(vec![CellValue::String(format!("source{i}")), id]);
    }
    tab
}

fn id_request() -> Arc<batch::Request> {
    Arc::new(
        batch::Request::parse(
            "001\n1\n+1\n 1 \n-0\n0\n-9223372036854775808\n9223372036854775807\n0001\n+0",
        )
        .unwrap(),
    )
}

fn assert_loaded_id_matches(request: Arc<batch::Request>, old: batch::Lane, new: batch::Lane) {
    let result = |lane| batch::ResultSet {
        request: Arc::clone(&request),
        lanes: vec![lane],
    };
    let before = result(old);
    let after = result(new);
    for slot in 0..10 {
        let prior = before.summary(slot);
        let next = after.summary(slot);
        assert_eq!(next.status, prior.status);
        let expected = match slot {
            0 => batch::Status::Ambiguous,
            1..=7 => batch::Status::Found,
            _ => batch::Status::Missing,
        };
        assert_eq!(next.status, expected);
        assert_eq!(next.hits.len(), prior.hits.len());
        assert!(!next.partial && !prior.partial);
        for (next, prior) in next.hits.iter().zip(&prior.hits) {
            assert_eq!(next.value, request.entries[slot]);
            assert_eq!(
                (&next.column, next.scan_row),
                (&prior.column, prior.scan_row)
            );
            assert_eq!(next.role, Role::Id);
            assert!(matches!(next.origin, Some(origin::Anchor::Loaded(_))));
        }
    }
}

#[test]
fn loaded_id_prefilter_preserves_literal_numeric_and_ambiguous_evidence() {
    let tab = loaded_id_fixture(600);
    let request = id_request();
    let conn = matching_connection().unwrap();
    let (before, _, unfiltered) = compare_loaded(&conn, &tab, &request, None, false);
    let (after, _, filtered) = compare_loaded(&conn, &tab, &request, None, true);
    assert_eq!((unfiltered, filtered), (610, 9));
    assert_loaded_id_matches(request, before, after);
}

#[test]
#[ignore = "opt-in synthetic exact ID open-table benchmark"]
fn benchmark_exact_id_loaded_prefilter() {
    let tab = loaded_id_fixture(150_000);
    let request = id_request();
    for reverse in [false, true, false, true] {
        let run = |prefilter| {
            let conn = matching_connection().unwrap();
            let start = Instant::now();
            let (lane, _, candidates) = compare_loaded(&conn, &tab, &request, None, prefilter);
            (lane, candidates, start.elapsed().as_micros())
        };
        let (before, after) = if reverse {
            let after = run(true);
            (run(false), after)
        } else {
            let before = run(false);
            (before, run(true))
        };
        assert_eq!((before.1, after.1), (150_010, 9));
        assert_loaded_id_matches(Arc::clone(&request), before.0, after.0);
        println!(
            "loaded_ids reverse={reverse} prior_candidates={} filtered_candidates={} prior_us={} filtered_us={}",
            before.1, after.1, before.2, after.2,
        );
    }
}
