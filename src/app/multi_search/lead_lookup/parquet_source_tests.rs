use super::*;
use arrow::record_batch::RecordBatch;
use parquet::arrow::ArrowWriter;
use parquet::file::properties::{WriterProperties, WriterVersion};
use std::fs;

fn fixture(path: &Path) {
    let labels: DictionaryArray<Int16Type> = [Some("001"), Some("002"), None, Some("001")]
        .into_iter()
        .collect();
    let arrays: Vec<(&str, ArrayRef)> = vec![
        ("named_index", Arc::new(Int32Array::from(vec![1, 2, 3, 4]))),
        ("signed", Arc::new(Int16Array::from(vec![-1, -2, 3, 4]))),
        ("id", Arc::new(labels)),
        (
            "unsupported",
            Arc::new(Float64Array::from(vec![4., 5., 6., 7.])),
        ),
        (
            "large",
            Arc::new(UInt64Array::from(vec![
                Some(u64::MAX),
                None,
                Some(0),
                Some(1),
            ])),
        ),
        (
            "__index_level_0__",
            Arc::new(Int32Array::from(vec![5, 6, 7, 8])),
        ),
    ];
    let schema = Schema::new_with_metadata(
        arrays
            .iter()
            .map(|(name, array)| Field::new(*name, array.data_type().clone(), true))
            .collect::<Vec<_>>(),
        [(
            "pandas".to_owned(),
            r#"{"index_columns":["named_index",{"kind":"range"}]}"#.to_owned(),
        )],
    );
    let batch = RecordBatch::try_new(
        Arc::new(schema),
        arrays.into_iter().map(|(_, array)| array).collect(),
    )
    .unwrap();
    let props = WriterProperties::builder()
        .set_max_row_group_row_count(Some(2))
        .set_writer_version(WriterVersion::PARQUET_2_0)
        .build();
    let mut writer =
        ArrowWriter::try_new(File::create(path).unwrap(), batch.schema(), Some(props)).unwrap();
    writer.write(&batch).unwrap();
    writer.close().unwrap();
}

#[test]
fn projected_cells_and_physical_ordinals_cross_row_groups() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("own-test.PaRq");
    assert!(candidate(&path));
    assert!(candidate(Path::new("x.pQ")));
    assert!(!candidate(Path::new("x.parquet.gz")));
    fixture(&path);
    let bind = Binding::capture(&path).unwrap();
    let control = Control::default();
    let count = bind
        .read(&control, |reader| {
            assert_eq!(
                reader
                    .columns()
                    .iter()
                    .map(|c| (c.name.as_str(), c.mapping_type))
                    .collect::<Vec<_>>(),
                [
                    ("signed", "BIGINT"),
                    ("id", "VARCHAR"),
                    ("unsupported", "OTHER"),
                    ("large", "UBIGINT")
                ]
            );
            assert_eq!(
                reader.visit(&[3, 2, 1, 0, 3], &control, |i, cells| {
                    let expected = [
                        [
                            Cell::Unsigned(u64::MAX),
                            Cell::Unavailable,
                            Cell::Text("001"),
                            Cell::Signed(-1),
                            Cell::Unsigned(u64::MAX),
                        ],
                        [
                            Cell::Other,
                            Cell::Unavailable,
                            Cell::Text("002"),
                            Cell::Signed(-2),
                            Cell::Other,
                        ],
                        [
                            Cell::Unsigned(0),
                            Cell::Unavailable,
                            Cell::Other,
                            Cell::Signed(3),
                            Cell::Unsigned(0),
                        ],
                        [
                            Cell::Unsigned(1),
                            Cell::Unavailable,
                            Cell::Text("001"),
                            Cell::Signed(4),
                            Cell::Unsigned(1),
                        ],
                    ];
                    assert_eq!(cells, &expected[i]);
                    Ok(())
                })?,
                4
            );
            let mut positions = Vec::new();
            let count = reader.visit(&[2], &control, |row, cells| {
                positions.push(row);
                assert_eq!(cells, &[Cell::Unavailable]);
                Ok(())
            })?;
            assert_eq!(positions, [0, 1, 2, 3]);
            Ok(count)
        })
        .unwrap();
    assert_eq!(count, 4);
}

#[test]
fn cancellation_and_replacement_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.pq");
    fixture(&path);
    let bind = Binding::capture(&path).unwrap();
    let control = Control::default();
    let mut calls = 0;
    let err = bind
        .read(&control, |reader| {
            reader.visit(&[1], &control, |_, _| {
                calls += 1;
                control.stop();
                Ok(())
            })
        })
        .unwrap_err();
    assert_eq!(err.to_string(), CANCELLED);
    assert_eq!(calls, 1);

    let replacement = dir.path().join("replacement.pq");
    fixture(&replacement);
    fs::rename(&replacement, &path).unwrap();
    assert!(!bind.unchanged());
    assert_eq!(
        bind.read(&Control::default(), |_| Ok(()))
            .unwrap_err()
            .to_string(),
        CHANGED
    );
}

#[cfg(unix)]
#[test]
fn alias_is_pinned_and_retargeting_while_visiting_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.pq");
    let other = dir.path().join("other.pq");
    let alias = dir.path().join("alias.pq");
    fixture(&path);
    fixture(&other);
    std::os::unix::fs::symlink(&path, &alias).unwrap();
    let bind = Binding::capture(&alias).unwrap();
    assert_eq!(bind.canonical(), path.canonicalize().unwrap());
    assert!(bind.unchanged());
    let control = Control::default();
    let err = bind
        .read(&control, |reader| {
            reader.visit(&[1], &control, |row, _| {
                if row == 0 {
                    fs::remove_file(&alias).unwrap();
                    std::os::unix::fs::symlink(&other, &alias).unwrap();
                }
                Ok(())
            })
        })
        .unwrap_err();
    assert_eq!(err.to_string(), CHANGED);
}

#[test]
fn invalid_footer_and_page_sizes_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.parquet");
    fs::write(&path, b"PAR1x\xff\xff\xff\x7fPAR1").unwrap();
    assert_eq!(
        Binding::capture(&path)
            .unwrap()
            .read(&Control::default(), |_| Ok(()))
            .unwrap_err()
            .to_string(),
        LIMIT
    );
    fs::write(&path, b"PAR1x\x05\x00\x00\x00PAR1").unwrap();
    assert_eq!(
        Binding::capture(&path)
            .unwrap()
            .read(&Control::default(), |_| Ok(()))
            .unwrap_err()
            .to_string(),
        INVALID
    );
    let mut input = Compact(&[
        0x15, 0x00, 0x15, 0xfe, 0xff, 0xff, 0xff, 0x0f, 0x15, 0x02, 0x2c, 0x15, 0x02, 0x15, 0x00,
        0, 0,
    ]);
    assert!(page_header(&mut input).unwrap().expanded > MAX_PAGE);
}

#[test]
fn parquet_dictionary_text_is_decoded_as_shared_views() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dictionary.parquet");
    let value = "ABCDEFGH".repeat(8192);
    let schema = Arc::new(Schema::new(vec![Field::new(
        "id",
        DataType::LargeUtf8,
        false,
    )]));
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![Arc::new(LargeStringArray::from(vec![value.as_str(); 64]))],
    )
    .unwrap();
    let props = WriterProperties::builder()
        .set_dictionary_enabled(true)
        .build();
    let mut writer =
        ArrowWriter::try_new(File::create(&path).unwrap(), schema, Some(props)).unwrap();
    writer.write(&batch).unwrap();
    writer.close().unwrap();
    let control = Control::default();
    Binding::capture(&path)
        .unwrap()
        .read(&control, |reader| {
            assert_eq!(
                reader.arrow.schema().field(0).data_type(),
                &DataType::Utf8View
            );
            let count = reader.visit(&[0], &control, |index, row| {
                assert!(index < 64);
                assert_eq!(row[0], Cell::Text(&value));
                Ok(())
            })?;
            assert_eq!(count, 64);
            Ok(())
        })
        .unwrap();
}

#[test]
fn delta_preflight_rejects_oversized_first_or_second_stream_and_truncated_blocks() {
    // All four-byte headers are valid 128/4/default DeltaBitPack settings.
    let one = [128, 1, 4, 1, 0];
    let many = [128, 1, 4, 255, 255, 255, 255, 7, 0];
    let two = [128, 1, 4, 2, 0, 0, 0, 255, 255, 255];

    assert!(check_delta_streams(&many, Encoding::DELTA_LENGTH_BYTE_ARRAY, 1, false).is_err());
    assert!(check_delta_streams(&many, Encoding::DELTA_BYTE_ARRAY, 1, false).is_err());
    assert!(
        check_delta_streams(
            &[one.as_slice(), many.as_slice()].concat(),
            Encoding::DELTA_BYTE_ARRAY,
            1,
            true,
        )
        .is_err()
    );
    assert!(
        check_delta_streams(
            &[two.as_slice(), one.as_slice()].concat(),
            Encoding::DELTA_BYTE_ARRAY,
            2,
            true,
        )
        .is_err()
    );
    assert!(
        check_delta_streams(
            &two[..two.len() - 1],
            Encoding::DELTA_LENGTH_BYTE_ARRAY,
            2,
            true
        )
        .is_err()
    );
    assert!(
        check_delta_streams(
            &[two.as_slice(), two.as_slice()].concat(),
            Encoding::DELTA_BYTE_ARRAY,
            2,
            true,
        )
        .is_ok()
    );
}

#[test]
fn projected_delta_text_survives_v1_v2_optional_and_compressed_pages() {
    let dir = tempfile::tempdir().unwrap();
    let choices = [
        (
            WriterVersion::PARQUET_1_0,
            Encoding::DELTA_BYTE_ARRAY,
            false,
        ),
        (
            WriterVersion::PARQUET_1_0,
            Encoding::DELTA_LENGTH_BYTE_ARRAY,
            true,
        ),
        (WriterVersion::PARQUET_2_0, Encoding::DELTA_BYTE_ARRAY, true),
        (
            WriterVersion::PARQUET_2_0,
            Encoding::DELTA_LENGTH_BYTE_ARRAY,
            false,
        ),
    ];
    for (i, (version, encoding, nullable)) in choices.into_iter().enumerate() {
        let path = dir.path().join(format!("delta-{i}.parquet"));
        let vals = (0..160)
            .map(|r| {
                (!nullable || r % 11 != 0).then(|| format!("alpha/{r:03}/{}", "x".repeat(r % 13)))
            })
            .collect::<Vec<_>>();
        let schema = Arc::new(Schema::new(vec![Field::new(
            "id",
            DataType::Utf8,
            nullable,
        )]));
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![Arc::new(StringArray::from_iter(
                vals.iter().map(Option::as_deref),
            ))],
        )
        .unwrap();
        let props = WriterProperties::builder()
            .set_writer_version(version)
            .set_dictionary_enabled(false)
            .set_encoding(encoding)
            .set_compression(parquet::basic::Compression::SNAPPY)
            .build();
        let mut writer =
            ArrowWriter::try_new(File::create(&path).unwrap(), schema, Some(props)).unwrap();
        writer.write(&batch).unwrap();
        let metadata = writer.close().unwrap();
        assert!(
            metadata
                .row_group(0)
                .column(0)
                .encodings()
                .any(|actual| actual == encoding)
        );
        let control = Control::default();
        let rows = Binding::capture(&path)
            .unwrap()
            .read(&control, |reader| {
                reader.visit(&[0], &control, |r, row| {
                    let expected = vals[r].as_deref().map_or(Cell::Other, Cell::Text);
                    assert_eq!(row[0], expected);
                    Ok(())
                })
            })
            .unwrap();
        assert_eq!(rows, vals.len());
    }
}

#[test]
fn parquet_witness_distinguishes_untrimmed_text_and_both_integer_types() {
    let a = digest(Cell::Text("1")).unwrap();
    let b = digest(Cell::Signed(1)).unwrap();
    let c = digest(Cell::Unsigned(1)).unwrap();
    assert_ne!(a, b);
    assert_ne!(b, c);
    assert_ne!(a, c);
    assert_ne!(a, digest(Cell::Text(" 1 ")).unwrap());
    assert_ne!(c, digest(Cell::Unsigned(u64::MAX)).unwrap());
    assert_eq!(digest(Cell::Other), None);
    assert_eq!(digest(Cell::Unavailable), None);
}

#[cfg(unix)]
fn corrupt_page_header(path: &Path, group: usize, column: usize) {
    let control = Control::default();
    let range = Binding::capture(path)
        .unwrap()
        .read(&control, |reader| {
            let group = reader.arrow.metadata().row_group(group);
            chunk_range(group.column(column), reader.footer)
        })
        .unwrap();
    let mut edit = OpenOptions::new().write(true).open(path).unwrap();
    edit.seek(SeekFrom::Start(range.start)).unwrap();
    std::io::Write::write_all(&mut edit, &[0]).unwrap();
}

#[cfg(unix)]
#[test]
fn parquet_original_uses_exact_group_and_row_offset_even_when_an_earlier_page_is_bad() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("groups.parquet");
    fixture(&path);
    let bind = Binding::capture(&path).unwrap();
    let control = Control::default();
    let mut visited = Vec::new();
    bind.read(&control, |reader| {
        assert_eq!(
            reader.visit_with_positions(&[1], &control, |ordinal, cells, position| {
                visited.push((ordinal, position, digest(cells[0])));
                Ok(())
            })?,
            4
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(
        visited,
        [
            (
                0,
                Position {
                    group: 0,
                    offset: 0
                },
                digest(Cell::Text("001"))
            ),
            (
                1,
                Position {
                    group: 0,
                    offset: 1
                },
                digest(Cell::Text("002"))
            ),
            (
                2,
                Position {
                    group: 1,
                    offset: 0
                },
                None
            ),
            (
                3,
                Position {
                    group: 1,
                    offset: 1
                },
                digest(Cell::Text("001"))
            ),
        ]
    );
    let position = visited[3].1;

    // Damage only group 0's physical "id" page; the next group is intact.
    corrupt_page_header(&path, 0, 2);
    assert!(!bind.unchanged());
    assert!(bind.read_record(&control, position, "id").is_err());
    let bound = Binding::capture(&path).unwrap();
    assert!(!bind.same_version(&bound));
    assert!(
        bound
            .read(&control, |reader| reader
                .visit(&[1], &control, |_, _| Ok(())))
            .is_err()
    );
    let bytes = fs::read(&path).unwrap();
    let record = bound.read_record(&control, position, "id").unwrap();
    assert_eq!(record.witness, visited[3].2.unwrap());
    assert_eq!(record.column, 1);
    assert_eq!(record.omitted, 1);
    assert_eq!(
        record.table.rows,
        [vec![
            CellValue::Int(4),
            CellValue::String("001".into()),
            CellValue::Int(1)
        ]]
    );
    assert!(record.table.source_path.is_none() && record.table.db_meta.is_none());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    for position in [
        Position {
            group: 1,
            offset: 2,
        },
        Position {
            group: 2,
            offset: 0,
        },
    ] {
        assert!(bound.read_record(&control, position, "id").is_err());
    }
    assert!(
        bound
            .read_record(
                &control,
                Position {
                    group: 1,
                    offset: 0
                },
                "id"
            )
            .is_err()
    );
    control.stop();
    assert_eq!(
        bound
            .read_record(&control, position, "id")
            .unwrap_err()
            .to_string(),
        CANCELLED
    );
}

#[cfg(unix)]
#[test]
fn parquet_original_keeps_unsigned_values_exact_and_rejects_replaced_sources() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("original.pq");
    fixture(&path);
    let binding = Binding::capture(&path).unwrap();
    let control = Control::default();
    let position = Position {
        group: 0,
        offset: 0,
    };
    let record = binding.read_record(&control, position, "large").unwrap();
    assert_eq!(record.witness, digest(Cell::Unsigned(u64::MAX)).unwrap());
    assert_eq!(
        record.table.rows[0][record.column],
        CellValue::String(u64::MAX.to_string())
    );
    assert_eq!(record.table.columns[record.column].data_type, "UInt64");

    let equivalent = Binding::capture(&path).unwrap();
    assert!(binding.same_version(&equivalent));
    let replacement = dir.path().join("replacement.pq");
    fixture(&replacement);
    fs::rename(&replacement, &path).unwrap();
    assert!(!binding.same_version(&Binding::capture(&path).unwrap()));
    assert_eq!(
        binding
            .read_record(&control, position, "large")
            .unwrap_err()
            .to_string(),
        CHANGED
    );
}

#[cfg(unix)]
#[test]
fn parquet_original_omits_large_preview_fields_and_falls_back_to_the_witness_on_corruption() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("preview.parquet");
    let big = "a".repeat(MAX_PREVIEW_CELL_BYTES + 1);
    let schema = Arc::new(Schema::new(vec![
        Field::new("source", DataType::Utf8, false),
        Field::new("large", DataType::Utf8, false),
        Field::new("aux", DataType::Int32, false),
    ]));
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![
            Arc::new(StringArray::from(vec!["exact"])),
            Arc::new(StringArray::from(vec![big.as_str()])),
            Arc::new(Int32Array::from(vec![17])),
        ],
    )
    .unwrap();
    let props = WriterProperties::builder()
        .set_dictionary_enabled(false)
        .build();
    let mut writer =
        ArrowWriter::try_new(File::create(&path).unwrap(), schema, Some(props)).unwrap();
    writer.write(&batch).unwrap();
    writer.close().unwrap();

    let pos = Position {
        group: 0,
        offset: 0,
    };
    let control = Control::default();
    let binding = Binding::capture(&path).unwrap();
    let preview = binding.read_record(&control, pos, "source").unwrap();
    assert_eq!(preview.omitted, 1);
    assert_eq!(
        preview.table.rows,
        [vec![CellValue::String("exact".into()), CellValue::Int(17)]]
    );
    assert!(binding.read_record(&control, pos, "large").is_err());

    corrupt_page_header(&path, 0, 2);
    let fallback = Binding::capture(&path)
        .unwrap()
        .read_record(&control, pos, "source")
        .unwrap();
    assert_eq!(fallback.omitted, 2);
    assert_eq!(fallback.column, 0);
    assert_eq!(
        fallback.table.rows,
        [vec![CellValue::String("exact".into())]]
    );
    assert_eq!(fallback.witness, digest(Cell::Text("exact")).unwrap());
}
