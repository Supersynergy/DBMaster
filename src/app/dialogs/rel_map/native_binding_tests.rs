use super::*;

fn endpoints() -> [Endpoint; 2] {
    [
        Endpoint {
            source_id: "A1".repeat(32),
            table: r#""schema.eu"."order""left""#.into(),
            columns: vec![
                Column {
                    name: "order id".into(),
                    sql_type: "BIGINT".into(),
                },
                Column {
                    name: "é".into(),
                    sql_type: "VARCHAR".into(),
                },
            ],
        },
        Endpoint {
            source_id: "b2".repeat(32),
            table: "right.table".into(),
            columns: vec![
                Column {
                    name: "order".into(),
                    sql_type: "BIGINT".into(),
                },
                Column {
                    name: "text".into(),
                    sql_type: "VARCHAR".into(),
                },
            ],
        },
    ]
}

#[test]
fn native_binding_is_an_exact_ordered_roundtrip_without_row_or_source_path_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("binding.json");
    let binding = Binding::new(endpoints()).unwrap();
    binding.write_new(&path).unwrap();
    assert_eq!(Binding::read(&path).unwrap(), binding);
    assert_eq!(binding.endpoints()[0].source_id, "a1".repeat(32));

    let actual: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(
        actual,
        serde_json::json!({
            "version": 1,
            "endpoints": [
                {"source_id": "a1".repeat(32), "table": endpoints()[0].table, "columns": [
                    {"name":"order id", "sql_type":"BIGINT"}, {"name":"é", "sql_type":"VARCHAR"}
                ]},
                {"source_id": "b2".repeat(32), "table": "right.table", "columns": [
                    {"name":"order", "sql_type":"BIGINT"}, {"name":"text", "sql_type":"VARCHAR"}
                ]}
            ]
        })
    );
}

#[test]
fn native_binding_rejects_bad_identities_names_widths_and_types() {
    let mut cases = Vec::new();

    let mut empty = endpoints();
    empty[0].columns.clear();
    empty[1].columns.clear();
    cases.push(empty);

    let mut unequal = endpoints();
    unequal[1].columns.pop();
    cases.push(unequal);

    let mut excess = endpoints();
    for endpoint in &mut excess {
        endpoint.columns = (0..=MAX_COLUMNS)
            .map(|column| Column {
                name: format!("k{column}"),
                sql_type: "BOOLEAN".into(),
            })
            .collect();
    }
    cases.push(excess);

    let mut duplicate = endpoints();
    duplicate[0].columns[1].name = "ORDER ID".into();
    cases.push(duplicate);

    let mut rowid = endpoints();
    rowid[1].columns[1].name = "rOwId".into();
    cases.push(rowid);

    let mut blank = endpoints();
    blank[0].table = " \t".into();
    cases.push(blank);

    let mut nul = endpoints();
    nul[0].columns[1].name = "null\0name".into();
    cases.push(nul);

    let mut id = endpoints();
    id[1].source_id = "zz".repeat(32);
    cases.push(id);

    let mut shorter_id = endpoints();
    shorter_id[1].source_id.pop();
    cases.push(shorter_id);

    let mut types = endpoints();
    types[1].columns[1].sql_type = "BLOB".into();
    cases.push(types);

    let mut mismatched = endpoints();
    mismatched[1].columns.swap(0, 1);
    cases.push(mismatched);

    for pair in cases {
        assert!(Binding::new(pair).is_err());
    }
}

#[test]
fn native_binding_rejects_foreign_unknown_duplicate_or_oversize_json() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.json");
    let binding = Binding::new(endpoints()).unwrap();
    let bytes = binding.json().unwrap();
    let valid: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let mut invalid = valid.clone();
    invalid["version"] = serde_json::json!(2);
    let mut root_extra = valid.clone();
    root_extra["rowid"] = serde_json::json!(0);
    let mut endpoint_extra = valid.clone();
    endpoint_extra["endpoints"][0]["path"] = serde_json::json!("/should/not/read");
    let mut column_extra = valid.clone();
    column_extra["endpoints"][0]["columns"][0]["value"] = serde_json::json!("confidential");
    let mut extra_endpoint = valid.clone();
    extra_endpoint["endpoints"]
        .as_array_mut()
        .unwrap()
        .push(valid["endpoints"][0].clone());
    let positional = serde_json::json!([1, valid["endpoints"]]);
    let mut positional_endpoint = valid.clone();
    let endpoint = &valid["endpoints"][0];
    positional_endpoint["endpoints"][0] = serde_json::json!([
        endpoint["source_id"],
        endpoint["table"],
        endpoint["columns"]
    ]);
    let mut positional_column = valid.clone();
    positional_column["endpoints"][0]["columns"][0] = serde_json::json!(["order id", "BIGINT"]);
    for candidate in [
        invalid,
        root_extra,
        endpoint_extra,
        column_extra,
        extra_endpoint,
        positional,
        positional_endpoint,
        positional_column,
    ] {
        fs::write(&path, serde_json::to_vec(&candidate).unwrap()).unwrap();
        assert!(Binding::read(&path).is_err());
    }

    let text = std::str::from_utf8(&bytes).unwrap();
    for candidate in [
        format!("{{\"version\":1,{}", &text[1..]),
        format!("{text}null"),
    ] {
        fs::write(&path, candidate).unwrap();
        assert!(Binding::read(&path).is_err());
    }
    fs::write(&path, b"{").unwrap();
    assert!(Binding::read(&path).is_err());

    let mut at_limit = bytes;
    at_limit.resize(MAX_BYTES, b' ');
    fs::write(&path, &at_limit).unwrap();
    assert_eq!(Binding::read(&path).unwrap(), binding);
    at_limit.push(b' ');
    fs::write(&path, &at_limit).unwrap();
    assert!(Binding::read(&path).is_err());

    let mut huge = endpoints();
    // Escaping can make a short-enough catalogue label exceed the wire cap.
    huge[0].table = "\"".repeat(MAX_BYTES / 2);
    assert!(Binding::new(huge).is_err());
}

#[test]
fn native_binding_never_replaces_an_existing_entry_even_with_two_writers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("binding.json");
    let first = Binding::new(endpoints()).unwrap();
    let mut changed = endpoints();
    changed[1].table = "other".into();
    let second = Binding::new(changed).unwrap();
    let barrier = std::sync::Barrier::new(2);
    let (a, b) = std::thread::scope(|scope| {
        let contender = scope.spawn(|| {
            barrier.wait();
            first.write_new(&path).is_ok()
        });
        barrier.wait();
        let other = second.write_new(&path).is_ok();
        (contender.join().unwrap(), other)
    });
    assert_ne!(a, b);
    assert_eq!(
        Binding::read(&path).unwrap(),
        if a { first } else { second }
    );
    let bytes = fs::read(&path).unwrap();
    assert!(Binding::new(endpoints()).unwrap().write_new(&path).is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    assert!(Binding::read(dir.path()).is_err());
    assert!(
        Binding::new(endpoints())
            .unwrap()
            .write_new(dir.path())
            .is_err()
    );
}

#[cfg(unix)]
#[test]
fn native_binding_refuses_regular_and_dangling_symlinks_as_file_entries() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let binding = Binding::new(endpoints()).unwrap();
    let real = dir.path().join("real.json");
    binding.write_new(&real).unwrap();
    for target in [real, dir.path().join("missing.json")] {
        let link = dir.path().join("link.json");
        symlink(&target, &link).unwrap();
        assert!(Binding::read(&link).is_err());
        assert!(binding.write_new(&link).is_err());
        assert_eq!(fs::read_link(&link).unwrap(), target);
        fs::remove_file(link).unwrap();
    }
    assert!(!dir.path().join("missing.json").exists());
}

fn measured() -> [KeyProfile; 2] {
    [
        KeyProfile {
            rows: 9,
            blank: 2,
            distinct: 4,
            repeated: 2,
            max_repetitions: 3,
        },
        KeyProfile {
            rows: 4,
            blank: 1,
            distinct: 3,
            repeated: 0,
            max_repetitions: 1,
        },
    ]
}

#[test]
fn native_binding_keeps_legacy_v1_bytes_and_loads_it_as_unmeasured() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v1.json");
    let expected = format!(
        concat!(
            r#"{{"version":1,"endpoints":["#,
            r#"{{"source_id":"{}","table":"\"schema.eu\".\"order\"\"left\"","columns":["#,
            r#"{{"name":"order id","sql_type":"BIGINT"}},{{"name":"é","sql_type":"VARCHAR"}}]}},"#,
            r#"{{"source_id":"{}","table":"right.table","columns":["#,
            r#"{{"name":"order","sql_type":"BIGINT"}},{{"name":"text","sql_type":"VARCHAR"}}]}}]}}"#,
            "\n"
        ),
        "a1".repeat(32),
        "b2".repeat(32)
    );
    fs::write(&path, &expected).unwrap();
    let binding = Binding::read(&path).unwrap();
    assert_eq!(binding, Binding::new(endpoints()).unwrap());
    assert_eq!(binding.baseline(), None);
    let output = dir.path().join("v1-export.json");
    binding.write_new(&output).unwrap();
    assert_eq!(fs::read(output).unwrap(), expected.as_bytes());
}

#[test]
fn native_binding_v2_saves_only_two_aggregate_profiles_and_never_clobbers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("v2.json");
    let baseline = measured();
    let plain = Binding::new(endpoints()).unwrap();
    let saved = plain.clone().with_baseline(baseline).unwrap();
    assert_ne!(saved, plain);
    assert_eq!(saved.endpoints(), plain.endpoints());
    assert_eq!(saved.baseline(), Some(&baseline));
    saved.write_new(&path).unwrap();
    assert_eq!(Binding::read(&path).unwrap(), saved);

    let bytes = fs::read(&path).unwrap();
    let doc: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let mut expected: serde_json::Value = serde_json::from_slice(&plain.json().unwrap()).unwrap();
    expected["version"] = serde_json::json!(2);
    expected["baseline"] = serde_json::json!([
        {"rows": 9, "blank": 2, "distinct": 4, "repeated": 2, "max_repetitions": 3},
        {"rows": 4, "blank": 1, "distinct": 3, "repeated": 0, "max_repetitions": 1}
    ]);
    assert_eq!(doc, expected);
    assert!(plain.write_new(&path).is_err());
    assert!(saved.write_new(&path).is_err());
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn native_binding_rejects_impossible_profile_counts_without_overflow() {
    let binding = Binding::new(endpoints()).unwrap();
    let profile = |rows, blank, distinct, repeated, max_repetitions| KeyProfile {
        rows,
        blank,
        distinct,
        repeated,
        max_repetitions,
    };
    for valid in [
        profile(0, 0, 0, 0, 0),
        profile(15, 15, 0, 0, 0),
        profile(15, 14, 1, 0, 1),
        profile(15, 11, 2, 2, 2),
        profile(u64::MAX, 0, 1, 1, u64::MAX),
        profile(u64::MAX, 0, u64::MAX, 0, 1),
        profile(u64::MAX, 0, 3, 3, u64::MAX - 4),
    ] {
        assert!(
            binding.clone().with_baseline([valid; 2]).is_ok(),
            "{valid:?}"
        );
    }
    for invalid in [
        profile(1, 2, 0, 0, 0),
        profile(3, 2, 2, 0, 1),
        profile(2, 0, 0, 0, 0),
        profile(0, 0, 0, 0, 1),
        profile(1, 0, 1, 0, 0),
        profile(3, 0, 3, 0, 2),
        profile(3, 0, 2, 0, 1),
        profile(4, 0, 1, 2, 2),
        profile(4, 0, 2, 2, 1),
        profile(5, 0, 2, 2, 4), // too few rows for one group of 4 and another of 2
        profile(7, 0, 2, 2, 3), // too many rows for two groups of at most 3
        profile(u64::MAX, 0, u64::MAX, u64::MAX, u64::MAX),
    ] {
        assert!(
            binding
                .clone()
                .with_baseline([measured()[0], invalid])
                .is_err(),
            "{invalid:?}"
        );
    }
}

#[test]
fn native_binding_v2_rejects_missing_extra_positional_tampered_and_overflow_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tampered.json");
    let saved = Binding::new(endpoints())
        .unwrap()
        .with_baseline(measured())
        .unwrap();
    let bytes = saved.json().unwrap();
    let valid: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let mut missing = valid.clone();
    missing.as_object_mut().unwrap().remove("baseline");
    let mut wrong_width = valid.clone();
    wrong_width["baseline"].as_array_mut().unwrap().pop();
    let mut stale_version = valid.clone();
    stale_version["version"] = serde_json::json!(1);
    let mut extra = valid.clone();
    extra["baseline"][0]["source_version"] = serde_json::json!("untrusted");
    let mut missing_field = valid.clone();
    missing_field["baseline"][0]
        .as_object_mut()
        .unwrap()
        .remove("repeated");
    let mut positional = valid.clone();
    positional["baseline"][0] = serde_json::json!([9, 2, 4, 2, 3]);
    let mut impossible = valid.clone();
    impossible["baseline"][1]["blank"] = serde_json::json!(5);
    let mut negative = valid.clone();
    negative["baseline"][0]["rows"] = serde_json::json!(-1);
    let mut null = valid.clone();
    null["baseline"] = serde_json::Value::Null;
    for bad in [
        missing,
        wrong_width,
        stale_version,
        extra,
        missing_field,
        positional,
        impossible,
        negative,
        null,
    ] {
        fs::write(&path, serde_json::to_vec(&bad).unwrap()).unwrap();
        assert!(Binding::read(&path).is_err(), "{bad}");
    }
    let text = std::str::from_utf8(&bytes).unwrap();
    for bad in [
        text.replacen(r#""rows":9"#, r#""rows":18446744073709551616"#, 1),
        text.replacen(r#""rows":9"#, r#""rows":9,"rows":9"#, 1),
    ] {
        assert_ne!(bad, text);
        fs::write(&path, &bad).unwrap();
        assert!(Binding::read(&path).is_err(), "{bad}");
    }
}
