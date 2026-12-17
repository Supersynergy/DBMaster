use super::*;
use dbmaster::data::ColumnInfo;

fn table(names: &[&str]) -> DataTable {
    DataTable {
        columns: names
            .iter()
            .map(|name| ColumnInfo {
                name: (*name).into(),
                data_type: "Utf8".into(),
            })
            .collect(),
        ..DataTable::empty()
    }
}

#[test]
fn a_saved_template_keeps_portable_values_order_and_rule_scope() {
    let source = table(&["Due date", "Status"]);
    let cell = CondRule {
        column: None,
        value: "keep this cell rule local".into(),
        color: MarkColor::Orange,
        ..CondRule::default()
    };
    let and = CondRule {
        column: Some(1),
        value: "Open".into(),
        case_sensitive: true,
        color: MarkColor::Red,
        whole_row: true,
        additional_conditions: vec![
            RowCondition {
                column: Some(0),
                op: CondOp::NotEmpty,
                value: "old value ignored by this condition".into(),
                case_sensitive: false,
            },
            RowCondition {
                column: Some(0),
                op: CondOp::Lt,
                value: "2026-11-27".into(),
                case_sensitive: false,
            },
        ],
        ..CondRule::default()
    };
    let or = CondRule {
        column: Some(1),
        value: "Review".into(),
        whole_row: true,
        require_all: false,
        ..CondRule::default()
    };
    let rules = [cell, and, or];
    let payload = encode_row_rules(&source, &rules).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rules.json");
    write_new_rule_file(&path, &payload).unwrap();
    assert!(write_new_rule_file(&path, b"do not overwrite").is_err());
    assert_eq!(std::fs::read(&path).unwrap(), payload);

    let raw: serde_json::Value = serde_json::from_slice(&payload).unwrap();
    assert_eq!(raw.as_array().unwrap().len(), 2);
    assert_eq!(raw[0]["colour"], "red");
    assert_eq!(raw[0]["combine"], "and");
    assert_eq!(raw[0]["conditions"][0]["column"], "Status");
    assert_eq!(raw[0]["conditions"][0]["case_sensitive"], true);
    assert!(raw[0]["conditions"][1].get("value").is_none());
    assert_eq!(raw[1]["combine"], "or");

    let named = read_rule_file(&path).unwrap();
    let target = table(&["Status", "Note", "Due date"]);
    let mut expected = rules[1..].to_vec();
    expected[0].column = Some(0);
    expected[0].additional_conditions[0].column = Some(2);
    expected[0].additional_conditions[0].value.clear();
    expected[0].additional_conditions[1].column = Some(2);
    expected[1].column = Some(0);
    assert_eq!(compile_row_rules(&target, &named).unwrap(), expected);
}

#[test]
fn an_ambiguous_or_incomplete_rule_set_cannot_be_transferred() {
    let mut r = CondRule {
        column: Some(0),
        whole_row: true,
        value: "Open".into(),
        ..CondRule::new()
    };
    let source = table(&["Status"]);
    let named: Vec<RowRule> =
        serde_json::from_slice(&encode_row_rules(&source, &[r.clone()]).unwrap()).unwrap();
    let empty = compile_row_rules(&table(&["Amount"]), &named).unwrap_err();
    assert!(format!("{empty:#}").contains("Status"));
    let duplicate = table(&["Status", "Status"]);
    let err = compile_row_rules(&duplicate, &named).unwrap_err();
    assert!(format!("{err:#}").contains("ambiguous"));
    assert!(encode_row_rules(&duplicate, &[r.clone()]).is_err());

    r.additional_conditions.push(RowCondition::default());
    let error = encode_row_rules(&source, &[r]).unwrap_err();
    assert!(format!("{error:#}").contains("condition 2"));
    assert!(encode_row_rules(&source, &[CondRule::new()]).is_err());
}

#[test]
fn a_template_never_replaces_a_source_or_claims_another_file_type() {
    let dir = tempfile::tempdir().unwrap();
    let csv = dir.path().join("source.csv");
    std::fs::write(&csv, b"original data").unwrap();
    assert!(write_new_rule_file(&csv, b"[]").is_err());
    assert_eq!(std::fs::read(&csv).unwrap(), b"original data");
    #[cfg(unix)]
    {
        let link = dir.path().join("shortcut.json");
        std::os::unix::fs::symlink(&csv, &link).unwrap();
        assert!(write_new_rule_file(&link, b"[]").is_err());
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(std::fs::read(csv).unwrap(), b"original data");
    }
}
