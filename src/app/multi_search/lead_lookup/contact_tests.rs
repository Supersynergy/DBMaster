use super::*;
use dbmaster::data::ColumnInfo;

const RECIPIENT: &str = "Lead+tag@example.org";

fn loaded_tab() -> TabState {
    let mut tab = TabState::new(Default::default());
    tab.table.columns = ["Email", "Other email"]
        .into_iter()
        .map(|name| ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        })
        .collect();
    let row = vec![CellValue::String(RECIPIENT.into()); 2];
    tab.table.rows = vec![row];
    tab
}

fn hit(tab: &TabState, column: &str, scan_row: usize) -> Hit {
    Hit {
        path: Default::default(),
        table: "Leads".into(),
        column: column.into(),
        value: RECIPIENT.into(),
        role: Role::Email,
        distance: 0,
        quality: 0,
        alias_match: false,
        tab: Some(tab.id.0),
        scan_row: Some(scan_row),
        origin: Some(origin::Anchor::Loaded(
            origin::LoadedAnchor::capture(&tab.table, 0).unwrap(),
        )),
        context: Default::default(),
        namespace: None,
        rule_mask: 0,
    }
}

fn snapshot(hits: Vec<Hit>) -> Snapshot {
    Snapshot {
        hits,
        finished: true,
        ..Snapshot::default()
    }
}

#[test]
fn exact_single_offer_accepts_host_case_and_two_fields_of_one_proved_row() {
    let tab = loaded_tab();
    let mail = hit(&tab, "Email", 0);
    let alternative = hit(&tab, "Other email", 0);
    let snapshot = snapshot(vec![mail, alternative.clone()]);
    let offer = Offer::single(&snapshot, "Lead+tag@EXAMPLE.ORG").unwrap();
    assert!(offer.belongs_to(&alternative));
    assert!(Offer::single(&snapshot, "lead+tag@example.org").is_none());
    let mut conflicting = alternative.clone();
    conflicting.value = "lead+tag@example.org".into();
    assert!(Offer::single(&self::snapshot(vec![alternative, conflicting]), RECIPIENT).is_none());
}

#[test]
fn exact_single_offer_refuses_ambiguity_unproved_competitors_limits_and_other_roles() {
    let tab = loaded_tab();
    let mail = hit(&tab, "Email", 0);
    let other_row = hit(&tab, "Other email", 1);
    assert!(Offer::single(&snapshot(vec![mail.clone(), other_row]), RECIPIENT).is_none());
    let mut unproved = mail.clone();
    unproved.origin = None;
    assert!(Offer::single(&snapshot(vec![unproved.clone()]), RECIPIENT).is_none());
    assert!(Offer::single(&snapshot(vec![mail.clone(), unproved]), RECIPIENT).is_none());
    assert!(Offer::single(&snapshot(vec![mail.clone(); MAX_HITS]), RECIPIENT).is_none());
    let mut ambiguous_id = hit(&tab, "Id", 1);
    ambiguous_id.role = Role::Id;
    assert!(
        Offer::single(
            &snapshot(vec![mail.clone(), ambiguous_id.clone()]),
            RECIPIENT
        )
        .is_none()
    );
    assert!(Offer::single(&snapshot(vec![ambiguous_id]), RECIPIENT).is_none());

    let mut partial = snapshot(vec![mail]);
    partial.loaded.insert(
        tab.id.0,
        loaded::Coverage {
            title: "Leads".into(),
            rows: 1,
            total: Some(10),
            partial: true,
            covered: true,
            changed: false,
            omitted: 0,
            missing_details: vec![],
        },
    );
    assert!(Offer::single(&partial, RECIPIENT).is_none());
    partial.loaded.clear();
    partial.finished = false;
    assert!(Offer::single(&partial, RECIPIENT).is_none());
}

fn batch_result(
    tab: &TabState,
    hits: Vec<Hit>,
    partial: bool,
    mode: batch::Mode,
) -> batch::ResultSet {
    let request = Arc::new(batch::Request::in_mode(RECIPIENT, mode).unwrap());
    let mut lane = batch::Lane::new(super::super::SourceKey::Loaded(tab.id.0), "Leads".into());
    lane.checked.insert(Role::Email);
    lane.partial = partial;
    for hit in hits {
        lane.add(0, hit);
    }
    batch::ResultSet {
        request,
        lanes: vec![lane],
    }
}

#[test]
fn exact_batch_offer_requires_a_complete_found_slot_with_an_origin() {
    let tab = loaded_tab();
    let mail = hit(&tab, "Email", 0);
    let exact = batch::Mode::Exact;
    let result = batch_result(&tab, vec![mail.clone()], false, exact);
    assert!(Offer::batch(&result, 0).unwrap().belongs_to(&mail));
    assert!(Offer::batch(&result, 1).is_none());
    let mut unproved = mail.clone();
    unproved.origin = None;
    let mut wrong_case = mail.clone();
    wrong_case.value = RECIPIENT.to_ascii_lowercase();
    for result in [
        batch_result(&tab, vec![unproved], false, exact),
        batch_result(&tab, vec![wrong_case], false, exact),
        batch_result(&tab, vec![mail.clone()], true, exact),
        batch_result(
            &tab,
            vec![mail.clone(), hit(&tab, "Other email", 1)],
            false,
            exact,
        ),
        batch_result(&tab, vec![mail], false, batch::Mode::Person),
    ] {
        assert!(Offer::batch(&result, 0).is_none());
    }
}

#[test]
fn mailto_is_one_ascii_mailbox_with_no_query_fragment_or_header() {
    assert_eq!(
        mailto(RECIPIENT).as_deref(),
        Some("mailto:Lead%2Btag@example.org")
    );
    for input in [
        "a@example.org,b@example.org",
        "a@example.org;b@example.org",
        "a@example.org?bcc=b@example.org",
        "a@example.org#fragment",
        "a?subject=x@example.org",
        "a%0D%0ABcc@example.org",
        "a\r\nBcc@example.org",
        "a@example.org\n",
        "a@example.org ",
        "mailto:a@example.org",
        "é@example.org",
        "a@bücher.example",
        "a..b@example.org",
        "a@-example.org",
    ] {
        assert!(mailto(input).is_none(), "{input}");
    }
}

#[test]
fn confirmed_dispatch_requires_ready_proof_visible_consent_and_the_current_exact_offer() {
    let tab = loaded_tab();
    let observed = snapshot(vec![hit(&tab, "Email", 0)]);
    let offer = Offer::single(&observed, RECIPIENT).unwrap();
    let mut tabs = [tab];
    let mut pending = Pending::start(offer.clone(), &tabs);
    assert!(pending.confirmed_uri(Some(&offer), &tabs).is_none());
    let ctx = egui::Context::default();
    for _ in 0..3 {
        pending.advance(Some(&offer), &tabs, &ctx);
    }
    assert!(pending.ready());
    assert!(pending.confirmed_uri(Some(&offer), &tabs).is_none());
    pending.consent_visible = true;
    assert!(pending.confirmed_uri(None, &tabs).is_none());
    assert_eq!(
        pending.confirmed_uri(Some(&offer), &tabs).as_deref(),
        Some("mailto:Lead%2Btag@example.org")
    );
    tabs[0].table.rows[0][0] = CellValue::String("new@example.org".into());
    assert!(pending.confirmed_uri(Some(&offer), &tabs).is_none());
}
