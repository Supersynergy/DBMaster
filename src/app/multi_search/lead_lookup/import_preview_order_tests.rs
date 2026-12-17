use super::*;

fn card(table: &str, column: &str) -> Hit {
    Hit {
        path: PathBuf::from("fixture.duckdb"),
        table: table.into(),
        column: column.into(),
        value: "Sample".into(),
        role: Role::Person,
        distance: 0,
        quality: 0,
        alias_match: false,
        tab: None,
        scan_row: None,
        origin: None,
        context: Default::default(),
        namespace: None,
        rule_mask: 0,
    }
}

#[test]
fn model_preview_reports_position_changes_with_no_evidence_added_or_removed() {
    let a = card("first", "full_name");
    let a_other_proof = card("first", "contact");
    let b = card("second", "full_name");
    let before = PreviewRows(vec![vec![&a, &a_other_proof], vec![&b]]);
    let after = PreviewRows(vec![vec![&b], vec![&a_other_proof, &a]]);
    let same_positions = PreviewRows(vec![vec![&a_other_proof, &a], vec![&b]]);
    assert_eq!(before.card_keys(), same_positions.card_keys());
    assert_ne!(before.ordered_evidence(), same_positions.ordered_evidence());
    assert_eq!(
        PreviewRows::position_changes(&PreviewRows::matched_cards(
            &before.card_keys(),
            &after.card_keys()
        )),
        [(1, 0), (0, 1)]
    );
    let lines = after.describe(Some(&before), true, |hit| hit.table.clone());
    assert!(lines[1].ends_with(": +0 / -0"), "{lines:?}");
    assert!(lines[2].ends_with(": 2"), "{lines:?}");
    assert!(lines[3].ends_with(": second / full_name"), "{lines:?}");
    assert!(lines[4].ends_with(": first / contact"), "{lines:?}");

    let incomplete = after.describe(None, true, |hit| hit.table.clone());
    assert_eq!(incomplete.len(), 3);
}

#[test]
fn model_preview_does_not_assign_moves_to_duplicate_or_changed_cards() {
    let a = card("first", "full_name");
    let b = card("second", "full_name");
    let c = card("third", "full_name");
    let replacement = card("third", "contact");
    let before = PreviewRows(vec![vec![&a], vec![&a], vec![&b], vec![&c]]);
    let after = PreviewRows(vec![vec![&b], vec![&a], vec![&replacement], vec![&a]]);
    assert_eq!(
        PreviewRows::position_changes(&PreviewRows::matched_cards(
            &before.card_keys(),
            &after.card_keys()
        )),
        [(2, 0)]
    );
    let lines = after.describe(Some(&before), false, |hit| hit.table.clone());
    assert!(lines[1].ends_with(": +1 / -1"), "{lines:?}");
    assert!(lines[2].ends_with(": 1"), "{lines:?}");
    assert!(lines[3].ends_with(": second / full_name"), "{lines:?}");
}
