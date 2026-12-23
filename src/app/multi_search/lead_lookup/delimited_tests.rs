use super::*;

fn bind(path: &Path, delimiter: u8, headers: &[&str]) -> Result<Binding> {
    Binding::capture(
        path,
        delimiter,
        headers.iter().map(|name| (*name).to_owned()).collect(),
    )
}

#[test]
fn quote_blocks_match_byte_oracle_at_arbitrary_read_boundaries() {
    fn byte_oracle(prefix: &mut usize, quote: &mut QuoteState, delimiter: u8, bytes: &[u8]) {
        use QuoteState::{AfterQuote, FieldStart, Quoted, Unquoted};
        for &byte in bytes {
            if let Some(&next) = b"\xef\xbb\xbf".get(*prefix) {
                if byte == next {
                    *prefix += 1;
                    continue;
                }
                if *prefix != 0 {
                    *quote = Unquoted;
                }
                *prefix = 3;
            }
            *quote = match (*quote, byte) {
                (FieldStart | AfterQuote, b'"') => Quoted,
                (Quoted, b'"') => AfterQuote,
                (Quoted, _) => Quoted,
                (_, b'\r' | b'\n') => FieldStart,
                (_, value) if value == delimiter => FieldStart,
                _ => Unquoted,
            };
        }
    }

    let file = tempfile::tempfile().unwrap();
    for delimiter in [b',', b';', b'\t', b'|'] {
        let mut content = Vec::new();
        // Exercise quote-free blocks, doubled quotes, and a quoted span
        // that carries over line breaks and many block boundaries.
        content.extend(std::iter::repeat_n(b'x', 377));
        content.extend([delimiter, b'"']);
        content.extend(std::iter::repeat_n(b'z', 514));
        content.extend([b'\r', b'\n', b'"', b'"', delimiter, b'"', delimiter]);
        let mut state = 17u32;
        let alphabet = [b'x', b'"', b'\n', b'\r', delimiter, b'\xef'];
        for _ in 0..2048 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            content.push(alphabet[(state >> 16) as usize % alphabet.len()]);
        }

        for prefix in [&b""[..], b"\xef", b"\xef\xbb", b"\xef\xbb\xbf"] {
            let stream = [prefix, &content].concat();
            for stride in [1, 2, 3, 5, 127, 128, 129, 255, 256, 511, BUFFER_BYTES] {
                let mut reader = RecordReader {
                    file: file.try_clone().unwrap(),
                    decoded: None,
                    left: RECORD_BYTES,
                    range_left: None,
                    delimiter,
                    quote: QuoteState::FieldStart,
                    bom_prefix: 0,
                    prefix_newline: false,
                };
                let (mut oracle_prefix, mut oracle_quote) = (0, QuoteState::FieldStart);
                for chunk in stream.chunks(stride) {
                    reader.track_quotes(chunk);
                    byte_oracle(&mut oracle_prefix, &mut oracle_quote, delimiter, chunk);
                    assert_eq!(reader.bom_prefix, oracle_prefix);
                    assert_eq!(
                        std::mem::discriminant(&reader.quote),
                        std::mem::discriminant(&oracle_quote),
                        "delimiter={delimiter} stride={stride}"
                    );
                }
            }
        }
    }
}

#[test]
fn reads_bom_and_literal_fields_at_logical_indices_for_each_delimiter() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source");
    for delimiter in [b',', b';', b'\t', b'|'] {
        let sep = char::from(delimiter);
        fs::write(
            &path,
            format!(
                "\u{feff}Id{sep} Name \r\n\r\n001{sep}\"One{sep}first\r\nsecond\"\"line\"\r\n002{sep}Two"
            ),
        )
        .unwrap();
        let binding = bind(&path, delimiter, &["Id", " Name "]).unwrap();
        assert_eq!(binding.canonical(), path.canonicalize().unwrap());
        assert!(binding.unchanged());
        let mut rows = Vec::new();
        let count = binding
            .visit(&Control::default(), |index, row| {
                rows.push((index, row[0].to_owned(), row[1].to_owned()));
                Ok(())
            })
            .unwrap();
        assert_eq!(count, 2);
        assert_eq!(
            rows,
            [
                (0, "001".into(), format!("One{sep}first\r\nsecond\"line")),
                (1, "002".into(), "Two".into()),
            ]
        );
    }
    assert!(bind(&path, b'^', &["Id"]).is_err());
    assert!(bind(dir.path(), b',', &["Id"]).is_err());
}

#[test]
fn header_only_is_successful_and_header_drift_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source");
    fs::write(&path, "Id,Name\n\n").unwrap();
    let binding = bind(&path, b',', &["Id", "Name"]).unwrap();
    assert_eq!(
        binding
            .visit(&Control::default(), |_, _| unreachable!())
            .unwrap(),
        0
    );
    for headers in [&["Name", "Id"][..], &["id", "Name"], &["Id"]] {
        let wrong = bind(&path, b',', headers).unwrap();
        assert!(
            wrong
                .visit(&Control::default(), |_, _| unreachable!())
                .is_err()
        );
    }
}

#[test]
fn invalid_utf8_and_ragged_rows_fail_without_echoing_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source");
    for content in [
        &b"Id,Name\n1,ok\n2,fixture-secret\xff\n"[..],
        &b"Id,Name\n1,ok\nfixture-secret\n"[..],
        &b"Id,Name\n1,ok\n2,fixture-secret,extra\n"[..],
    ] {
        fs::write(&path, content).unwrap();
        let binding = bind(&path, b',', &["Id", "Name"]).unwrap();
        let mut staged = 0;
        let error = binding
            .visit(&Control::default(), |_, _| {
                staged += 1;
                Ok(())
            })
            .unwrap_err();
        assert_eq!(staged, 1);
        assert_eq!(format!("{error:#}"), INVALID);
    }
    fs::write(&path, b"Id,fixture-secret\xff\n").unwrap();
    let binding = bind(&path, b',', &["Id", "Name"]).unwrap();
    assert_eq!(
        binding
            .visit(&Control::default(), |_, _| unreachable!())
            .unwrap_err()
            .to_string(),
        INVALID
    );
}

#[test]
fn quote_closure_must_survive_read_boundaries_and_true_eof() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source");
    // The pair of escaped quotes straddles the first parser buffer boundary.
    let prefix = "\u{feff}\"Id\"\tName\r\n001\tValid\r\n002\t\"";
    let padding = "x".repeat(BUFFER_BYTES - prefix.len() - 1);
    let unclosed = format!("{prefix}{padding}\"\"tail\r\n003\tAnother");
    fs::write(&path, &unclosed).unwrap();
    let binding = bind(&path, b'\t', &["Id", "Name"]).unwrap();
    let mut staged = 0;
    let error = binding
        .visit(&Control::default(), |index, row| {
            assert_eq!(index, 0);
            assert_eq!(&row[0], "001");
            staged += 1;
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error.to_string(), INVALID);
    assert_eq!(staged, 1);

    // Closing at EOF (without a final newline) is sufficient.
    fs::write(&path, format!("{unclosed}\"")).unwrap();
    let binding = bind(&path, b'\t', &["Id", "Name"]).unwrap();
    let count = binding
        .visit(&Control::default(), |index, row| {
            if index == 1 {
                assert_eq!(&row[0], "002");
                assert_eq!(row[1], format!("{padding}\"tail\r\n003\tAnother"));
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(count, 2);
}

#[test]
fn allowance_refuses_oversized_records_and_accepts_exact_limit_at_eof() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source");
    for len in [
        RECORD_BYTES,
        RECORD_BYTES + 1,
        RECORD_BYTES + BUFFER_BYTES * 2,
    ] {
        let content = format!("Id\n{}", "x".repeat(len));
        fs::write(&path, content).unwrap();
        let binding = bind(&path, b',', &["Id"]).unwrap();
        let mut visited = 0;
        let result = binding.visit(&Control::default(), |index, row| {
            assert_eq!(index, 0);
            assert_eq!(row[0].len(), RECORD_BYTES);
            visited += 1;
            Ok(())
        });
        if len == RECORD_BYTES {
            assert_eq!(result.unwrap(), 1);
            assert_eq!(visited, 1);
        } else {
            assert_eq!(result.unwrap_err().to_string(), INVALID);
            assert_eq!(visited, 0);
        }
    }

    // The limit also covers the header, before any data callback can run.
    fs::write(&path, "x".repeat(RECORD_BYTES + 2)).unwrap();
    let binding = bind(&path, b',', &["Id"]).unwrap();
    assert_eq!(
        binding
            .visit(&Control::default(), |_, _| unreachable!())
            .unwrap_err()
            .to_string(),
        INVALID
    );
}

#[test]
fn cancellation_before_open_and_inside_visit_never_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source");
    fs::write(&path, "Id\n1\n2\n").unwrap();
    let binding = bind(&path, b',', &["Id"]).unwrap();
    let stopped = Control::default();
    stopped.stop();
    assert!(binding.visit(&stopped, |_, _| unreachable!()).is_err());
    let control = Control::default();
    assert!(
        binding
            .visit(&control, |index, _| {
                assert_eq!(index, 0);
                control.stop();
                Ok(())
            })
            .is_err()
    );
}

#[test]
fn changed_length_invalidates_without_parsing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source");
    fs::write(&path, "Id\n1\n").unwrap();
    let binding = bind(&path, b',', &["Id"]).unwrap();
    fs::write(&path, "Id\n11\n").unwrap();
    assert!(!binding.unchanged());
    assert!(
        binding
            .visit(&Control::default(), |_, _| unreachable!())
            .is_err()
    );
}

#[cfg(unix)]
#[test]
fn rejects_retargeted_link_even_if_targets_share_an_inode() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original");
    let other = dir.path().join("other");
    let link = dir.path().join("link");
    fs::write(&path, "Id\n1\n").unwrap();
    fs::hard_link(&path, &other).unwrap();
    symlink(&path, &link).unwrap();
    let binding = bind(&link, b',', &["Id"]).unwrap();
    assert!(binding.unchanged());
    fs::remove_file(&link).unwrap();
    symlink(&other, &link).unwrap();
    assert!(!binding.unchanged());
    assert!(
        binding
            .visit(&Control::default(), |_, _| unreachable!())
            .is_err()
    );
}

#[cfg(unix)]
#[test]
fn rejects_same_size_and_mtime_replacement_during_visit() {
    use std::fs::FileTimes;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source");
    let replacement = dir.path().join("replacement");
    fs::write(&path, "Id\n1\n").unwrap();
    fs::write(&replacement, "Id\n2\n").unwrap();
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    File::open(&replacement)
        .unwrap()
        .set_times(FileTimes::new().set_modified(modified))
        .unwrap();
    let binding = bind(&path, b',', &["Id"]).unwrap();
    let error = binding
        .visit(&Control::default(), |index, row| {
            assert_eq!(index, 0);
            assert_eq!(&row[0], "1");
            fs::rename(&replacement, &path)?;
            Ok(())
        })
        .unwrap_err();
    assert_eq!(error.to_string(), CHANGED);
    assert!(!binding.unchanged());
}

#[cfg(unix)]
fn positions(source: &Binding) -> Vec<Position> {
    let mut positions = Vec::new();
    let count = source
        .visit_with_positions(&Control::default(), |i, _, pos| {
            assert_eq!(i, positions.len());
            positions.push(pos);
            Ok(())
        })
        .unwrap();
    assert_eq!(count, positions.len());
    positions
}

#[cfg(unix)]
#[test]
fn original_delimited_rows_keep_bom_crlf_quotes_multiline_and_literal_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("source");
    let control = Control::default();
    for delimiter in [b',', b';', b'\t', b'|'] {
        let sep = char::from(delimiter);
        let fixture = format!(
            "\u{feff}Id{sep} Name \r\n\r\n\u{feff}01{sep}\" A{sep}B\r\nC\"\" D \"\r\n002{sep}  End  "
        );
        fs::write(&path, &fixture).unwrap();
        let source = bind(&path, delimiter, &["Id", " Name "]).unwrap();
        let selected = positions(&source);
        assert_eq!(selected.len(), 2);
        let first = source.read_record(&control, selected[0], "Id").unwrap();
        assert_eq!(first.column, 0);
        assert_eq!(first.omitted, 0);
        assert_eq!(first.witness, digest("\u{feff}01"));
        assert_ne!(first.witness, digest("01"));
        assert_eq!(
            first.table.rows,
            [vec![
                CellValue::String("\u{feff}01".into()),
                CellValue::String(format!(" A{sep}B\r\nC\" D "))
            ]]
        );
        let last = source.read_record(&control, selected[1], " Name ").unwrap();
        assert_eq!(last.column, 1);
        assert_eq!(last.witness, digest("  End  "));
        assert_eq!(last.table.rows[0][0], CellValue::String("002".into()));
        assert!(last.table.source_path.is_none() && last.table.db_meta.is_none());
        assert_eq!(fs::read(&path).unwrap(), fixture.as_bytes());
    }
}

#[cfg(unix)]
#[test]
fn original_delimited_access_rejects_bad_boundaries_wrong_header_and_replaced_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("leads.csv");
    fs::write(&path, "Id,Name\r\n0001,Alpha\r\n0002,Second").unwrap();
    let source = bind(&path, b',', &["Id", "Name"]).unwrap();
    let rows = positions(&source);
    let control = Control::default();
    let first = rows[0];
    let last = rows[1];
    let junk = [
        Position {
            start: 0,
            end: first.end,
        },
        Position {
            start: first.start,
            end: first.start,
        },
        Position {
            start: first.start + 3,
            end: first.end,
        },
        Position {
            start: first.start,
            end: first.start + 4,
        },
        Position {
            start: first.start,
            end: last.end,
        },
        Position {
            start: last.start,
            end: last.end + 1,
        },
    ];
    for pos in junk {
        assert!(
            source.read_record(&control, pos, "Name").is_err(),
            "{pos:?}"
        );
    }
    assert!(source.read_record(&control, last, "name").is_err());
    let dialect = bind(&path, b';', &["Id", "Name"]).unwrap();
    let header = bind(&path, b',', &["Name", "Id"]).unwrap();
    assert!(source.same_version(&bind(&path, b',', &["Id", "Name"]).unwrap()));
    assert!(!source.same_version(&dialect));
    assert!(!source.same_version(&header));
    assert!(dialect.read_record(&control, last, "Name").is_err());
    assert!(header.read_record(&control, last, "Name").is_err());
    let stopped = Control::default();
    stopped.stop();
    assert!(source.read_record(&stopped, last, "Name").is_err());
    let other = dir.path().join("replacement.csv");
    fs::write(&other, "Id,Name\r\n0001,Alpha\r\n0002,Second").unwrap();
    fs::rename(&other, &path).unwrap();
    assert!(!source.same_version(&bind(&path, b',', &["Id", "Name"]).unwrap()));
    assert_eq!(
        source
            .read_record(&control, last, "Name")
            .unwrap_err()
            .to_string(),
        CHANGED
    );
}

#[cfg(unix)]
#[test]
fn original_delimited_access_seeks_past_an_unreadable_preceding_record() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("seek.csv");
    fs::write(&path, "Id,Name\n0001,Ignored\n0002,Selected\n").unwrap();
    let position = positions(&bind(&path, b',', &["Id", "Name"]).unwrap())[1];
    // Do not change the header or selected interval. A new bound snapshot
    // has an invalid first data row; seeking the known test interval still
    // works while scanning from the start detects the invalid UTF-8.
    fs::write(&path, b"Id,Name\n0001,Ignor\xffd\n0002,Selected\n").unwrap();
    let source = bind(&path, b',', &["Id", "Name"]).unwrap();
    let control = Control::default();
    assert!(source.visit(&control, |_, _| unreachable!()).is_err());
    let found = source.read_record(&control, position, "Name").unwrap();
    assert_eq!(found.witness, digest("Selected"));
    assert_eq!(found.table.rows[0][0], CellValue::String("0002".into()));
}

#[cfg(unix)]
#[test]
fn original_delimited_preview_keeps_the_witness_despite_oversized_auxiliary_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("preview.tsv");
    let payload = "x".repeat(RECORD_BYTES - b"\t  exact  ".len());
    fs::write(&path, format!("Payload\tMail\n{payload}\t  exact  ")).unwrap();
    let source = bind(&path, b'\t', &["Payload", "Mail"]).unwrap();
    let control = Control::default();
    let position = positions(&source)[0];
    assert_eq!(position.end - position.start, RECORD_BYTES as u64);
    let record = source.read_record(&control, position, "Mail").unwrap();
    assert_eq!(record.omitted, 1);
    assert_eq!(record.column, 0);
    assert_eq!(
        record.table.rows,
        [vec![CellValue::String("  exact  ".into())]]
    );
    assert_eq!(record.witness, digest("  exact  "));
    assert!(source.read_record(&control, position, "Payload").is_err());

    fs::write(&path, "Mail\tMail\n1\t2\n").unwrap();
    let source = bind(&path, b'\t', &["Mail", "Mail"]).unwrap();
    assert!(
        source
            .read_record(&control, positions(&source)[0], "Mail")
            .is_err()
    );
}

#[test]
fn spreadsheet_separator_is_strictly_first_and_keeps_physical_row_offsets() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("europe.csv");
    for (bom, ending) in [("", "\n"), ("\u{feff}", "\r\n"), ("", "\r")] {
        let input = format!("{bom}SEP=;{ending}id;company;email{ending}001;\"North; Ridge{ending}Second\";one@example.invalid{ending}002;West;two@example.invalid");
        fs::write(&path, input.as_bytes()).unwrap();
        let found = Binding::detect(&path, false, None).unwrap();
        assert_eq!(found.headers(), ["id", "company", "email"]);
        let loaded = bind(&path, b';', &["id", "company", "email"]).unwrap();
        let control = Control::default();
        let mut rows = vec![];
        found.visit_with_positions(&control, |ordinal, row, coords| {
            assert_eq!(row[0].len(), 3);
            let raw = &input.as_bytes()[coords.start as usize..coords.end as usize];
            assert!(raw.strip_prefix(b"\n").unwrap_or(raw).starts_with(row[0].as_bytes()));
            rows.push((ordinal, row[0].to_owned(), coords));
            Ok(())
        }).unwrap();
        assert_eq!(rows.iter().map(|(i, value, _)| (*i, value.as_str())).collect::<Vec<_>>(),
            [(0, "001"), (1, "002")]);
        #[cfg(unix)]
        for (_, value, position) in rows {
            assert!(found.same_version(&loaded));
            assert_eq!(found.decision_fingerprint(), loaded.decision_fingerprint());
            let record = found.read_record(&control, position, "id").unwrap();
            assert_eq!(record.witness, digest(&value));
        }
    }

    for value in [
        b"sep=; other\n".as_slice(), b"\"sep=;\"\n", b"\nsep=;\n", b"sep=^\n", b"sep=;",
    ] {
        assert!(delimited_prefix::split_prefix(value).is_none());
    }
    fs::write(&path, "sep=;\nid;company\n001;Example").unwrap();
    assert!(Binding::detect(&path, true, None).is_err());
    assert!(bind(&path, b',', &["id", "company"]).is_err());
}

#[test]
fn spreadsheet_separator_normal_repair_chunk_and_paged_reads_agree() {
    use dbmaster::formats::{
        FormatReader,
        csv_reader::{CsvReader, ChunkResume, ChunkSink, ChunkSpec, ReadOptions,
            analyze_delimited, detect_delimiter, load_csv_rows_chunk, read_delimited_opts},
        large,
    };
    use std::sync::{Arc, Mutex, atomic::AtomicBool};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lead file's.csv");
    fs::write(&path,
        "\u{feff}sep=;\r\nlead_id;company_name;amount\r\n1001;\"North; Ridge\r\nHQ\";12.05\r\n1002;West;6.10\r\n1003;East;1.25\r\n").unwrap();
    let ordinary = CsvReader.read_file(&path).unwrap();
    let repaired = read_delimited_opts(&path, b',', "CSV", &ReadOptions::default()).unwrap();
    assert_eq!(detect_delimiter(&path), Some(b';'));
    assert!(analyze_delimited(&path, b';').is_none());
    assert_eq!(ordinary.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["lead_id", "company_name", "amount"]);
    assert_eq!(ordinary.rows, repaired.rows);
    assert_eq!(ordinary.row_count(), 3);

    let resume: ChunkResume = Default::default();
    let buffer = Arc::new(Mutex::new(Vec::new()));
    for skip_rows in 0..3 {
        load_csv_rows_chunk(&path, b';', ChunkSpec { skip_rows, max_rows: 1, num_cols: 3, charset: None, as_written: Vec::new() },
            ChunkSink {
                buffer: buffer.clone(), done: Arc::new(AtomicBool::new(false)),
                exhausted: Arc::new(AtomicBool::new(false)), resume: resume.clone(),
            }).unwrap();
    }
    assert_eq!(*buffer.lock().unwrap(), ordinary.rows);
    let handle = large::open(&path).unwrap();
    assert_eq!(handle.row_count(), 3);
    let page = handle.page(1, 2, None, None).unwrap();
    assert_eq!(page.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["lead_id", "company_name", "amount"]);
    assert_eq!(page.get(0, 0).unwrap().to_string(), "1002");
    assert_eq!(page.get(0, 1).unwrap().to_string(), "West");

    // A row of another length is no defect, whatever ends the lines: it is padded.
    for ending in ["\n", "\r\n", "\r"] {
        fs::write(&path, format!("sep=;{ending}id;company{ending}1001;First{ending}{ending}just_one_column{ending}")).unwrap();
        assert!(analyze_delimited(&path, b';').is_none(), "{ending:?}");
        let table = CsvReader.read_file(&path).unwrap();
        assert_eq!((table.row_count(), table.col_count()), (2, 2), "{ending:?}");
        assert_eq!(table.get(1, 0).unwrap().to_string(), "just_one_column");
        assert_eq!(table.get(1, 1), Some(&dbmaster::data::CellValue::Null));
    }

    let mismatch = dir.path().join("not-tab.tsv");
    fs::write(&mismatch, "sep=;\nid;company\n1001;First\n").unwrap();
    assert!(dbmaster::formats::csv_reader::TsvReader.read_file(&mismatch).is_err());
    assert!(large::open(&mismatch).is_err());
    let scan = large::ScanKind::Csv.scan_expr(&mismatch);
    let conn = duckdb::Connection::open_in_memory().unwrap();
    assert!(conn.query_row(&format!("SELECT count(*) FROM {scan}"), [], |r| r.get::<_, i64>(0)).is_err());
}

#[test]
fn compressed_read_limits_refuse_one_extra_byte_but_allow_exact_eof() {
    use std::io::Cursor;
    for allowance in [0, 3, 4, 5] {
        let mut reader = Decoded { reader: Box::new(Cursor::new(b"abcd")), remaining: allowance, input_allowance: Rc::new(Cell::new(0)) };
        let mut out = Vec::new();
        let result = reader.read_to_end(&mut out);
        assert_eq!(out.len() as u64, 4.min(allowance));
        assert_eq!(result.is_ok(), allowance >= 4);
    }
}

#[test]
fn compressed_input_checks_cancellation_and_caps_decoder_reads() {
    let control = Control::default();
    let mut input = CompressedInput {
        inner: std::io::Cursor::new(b"abcd"),
        control: &control,
        allowance: Rc::new(Cell::new(2)),
    };
    let mut buffer = [0; 8];
    assert_eq!(input.read(&mut buffer).unwrap(), 2);
    assert!(input.read(&mut buffer).is_err());
    input.allowance.set(2);
    control.stop();
    assert!(input.read(&mut buffer).is_err());
    assert_eq!(input.inner.position(), 2);
}

#[test]
fn utf16_decoder_handles_one_byte_chunks_and_rejects_malformed_text() {
    struct Bytewise<T>(T);
    impl<T: Read> Read for Bytewise<T> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let count = buf.len().min(1);
            self.0.read(&mut buf[..count])
        }
    }
    let text = "Größe\t0007\r\n東京\t😀";
    let control = Control::default();
    for (encoding, bom, byte_order) in [
        (TextEncoding::Utf16Le, [0xff, 0xfe], u16::to_le_bytes as fn(u16) -> [u8; 2]),
        (TextEncoding::Utf16Be, [0xfe, 0xff], u16::to_be_bytes as fn(u16) -> [u8; 2]),
    ] {
        let bytes = bom.into_iter().chain(text.encode_utf16().flat_map(byte_order)).collect::<Vec<_>>();
        assert_eq!(TextEncoding::probe(&mut Bytewise(bytes.as_slice())).unwrap(), encoding);
        let mut reader = Utf16Reader::new(Bytewise(bytes.as_slice()), encoding, || control.stopped()).unwrap();
        let mut out = Vec::new();
        let mut byte = [0];
        while reader.read(&mut byte).unwrap() > 0 {
            out.push(byte[0]);
        }
        assert_eq!(out, text.as_bytes());

        for invalid in [vec![0x42], byte_order(0xd800).to_vec(), byte_order(0xdc00).to_vec()] {
            let bytes = bom.into_iter().chain(invalid).collect::<Vec<_>>();
            let mut reader = Utf16Reader::new(Bytewise(bytes.as_slice()), encoding, || control.stopped()).unwrap();
            let mut out = Vec::new();
            assert_eq!(reader.read_to_end(&mut out).unwrap_err().kind(), io::ErrorKind::InvalidData);
            assert!(out.is_empty());
        }
    }
    assert!(TextEncoding::probe(&mut &[0xff, 0xfe, 0, 0][..]).is_err());
    assert!(TextEncoding::probe(&mut &[0, 0, 0xfe, 0xff][..]).is_err());
    assert_eq!(TextEncoding::probe(&mut &b"\xef\xbb\xbfX"[..]).unwrap(), TextEncoding::Utf8);
}
