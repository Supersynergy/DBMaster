use super::*;
use crate::app::multi_search::lead_lookup::{ResultFilter, Role};
use egui::accesskit::{Action, ActionRequest, NodeId, Role as AxRole, TreeId};

fn hit(tab: u64, scan_row: Option<usize>, value: &str, role: Role) -> Hit {
    Hit {
        path: format!("/fixture/catalog-{tab}.db").into(),
        table: format!("leads_{tab}"),
        column: if role == Role::Id { "crm_id" } else { "firm" }.into(),
        value: value.into(),
        role,
        distance: u32::from(role == Role::Company),
        quality: 100,
        alias_match: false,
        tab: Some(tab),
        scan_row,
        origin: None,
        context: Default::default(),
        namespace: (role == Role::Id).then(|| "CRM-DE".into()),
        rule_mask: 0,
    }
}

fn candidates() -> Vec<Hit> {
    vec![
        hit(1, Some(0), "0007", Role::Id),
        hit(1, Some(0), "Mayer GmbH", Role::Company),
        hit(2, Some(0), "Meyer GmbH", Role::Company),
        hit(3, None, "Meier GmbH", Role::Company),
    ]
}

#[test]
fn candidate_ids_keep_same_row_proofs_together_and_refuse_unproven_origins() {
    let hits = candidates();
    let view = groups::View::from_hits(&hits);
    let all = view.visible(&hits, ResultFilter::All, None);
    assert_eq!(
        all.iter()
            .map(|(r, _)| r.comparison_id())
            .collect::<Vec<_>>(),
        [Some(0), Some(2), None]
    );
    let filtered = view.visible(&hits, ResultFilter::Similar, None);
    assert_eq!(filtered[0].0.comparison_id(), Some(0));
    assert_eq!(
        view.comparison_proofs(0, &hits)
            .unwrap()
            .iter()
            .map(|h| h.value.as_str())
            .collect::<Vec<_>>(),
        ["0007", "Mayer GmbH"]
    );
    assert!(view.comparison_proofs(1, &hits).is_none());
    assert!(view.comparison_proofs(3, &hits).is_none());
}

#[test]
fn identical_records_from_the_same_table_keep_separate_search_references() {
    let hits = vec![
        hit(1, Some(0), "Mayer GmbH", Role::Company),
        hit(1, Some(1), "Mayer GmbH", Role::Company),
    ];
    let view = groups::View::from_hits(&hits);
    let all = view.visible(&hits, ResultFilter::All, None);
    assert_eq!(all[0].0.comparison_id(), Some(0));
    assert_eq!(all[1].0.comparison_id(), Some(1));
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let out = render(&mut Compare::default(), &ctx, &hits, 1000.0, vec![]);
    let pick = t("lead_compare.pick");
    assert_eq!(buttons(&out, &format!("{pick} #1")).len(), 1);
    assert_eq!(buttons(&out, &format!("{pick} #2")).len(), 1);
}

#[test]
fn choice_cannot_follow_a_changed_pair_or_search() {
    let mut comp = Compare::default();
    comp.toggle(1);
    comp.toggle(4);
    comp.choice = Some(Choice::Left);
    comp.toggle(99); // A full pair does not silently lose a decision.
    assert_eq!(comp.rows, [1, 4]);
    assert_eq!(comp.choice, Some(Choice::Left));
    comp.toggle(1);
    assert_eq!(comp.rows, [4]);
    assert_eq!(comp.choice, None);
    comp.toggle(99);
    comp.choice = Some(Choice::Right);
    comp.invalidate();
    assert!(comp.rows.is_empty());
    assert_eq!(comp.choice, None);
}

fn render(
    comp: &mut Compare,
    ctx: &egui::Context,
    hits: &[Hit],
    width: f32,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let view = groups::View::from_hits(hits);
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 680.0),
            )),
            events,
            ..Default::default()
        },
        |ui| {
            let ids = view.visible(hits, ResultFilter::All, None);
            for (row, _) in ids {
                if let Some(id) = row.comparison_id() {
                    ui.push_id(id, |ui| comp.pick_button(ui, id));
                }
            }
            comp.render(&ctx, &view, hits, None, false, false, false);
        },
    );
    output.textures_delta.clear();
    output
}

fn buttons(output: &egui::FullOutput, text: &str) -> Vec<NodeId> {
    output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .filter_map(|(id, node)| {
            (node.role() == AxRole::Button && node.label() == Some(text)).then_some(*id)
        })
        .collect()
}

fn press(
    comp: &mut Compare,
    ctx: &egui::Context,
    hits: &[Hit],
    width: f32,
    node: NodeId,
) -> egui::FullOutput {
    render(
        comp,
        ctx,
        hits,
        width,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: node,
            data: None,
        })],
    );
    render(
        comp,
        ctx,
        hits,
        width,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    )
}

#[test]
fn compare_two_real_result_cards_then_reject_or_undo_by_keyboard() {
    let hits = candidates();
    for width in [360.0, 1000.0] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut comp = Compare::default();
        let start = render(&mut comp, &ctx, &hits, width, vec![]);
        let pick = t("lead_compare.pick");
        let first = buttons(&start, &format!("{pick} #1"));
        let second = buttons(&start, &format!("{pick} #3"));
        assert_eq!(first.len(), 1);
        assert_eq!(second.len(), 1);
        assert!(buttons(&start, &format!("{pick} #4")).is_empty());
        press(&mut comp, &ctx, &hits, width, first[0]);
        press(&mut comp, &ctx, &hits, width, second[0]);
        assert_eq!(comp.rows, [0, 2]);
        comp.open = true;
        render(&mut comp, &ctx, &hits, width, vec![]);
        let output = render(&mut comp, &ctx, &hits, width, vec![]);
        let texts: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        for expected in [
            "A / #1",
            "B / #3",
            "catalog-1.db",
            "catalog-2.db",
            "0007",
            "CRM-DE",
            "Mayer GmbH",
            "Meyer GmbH",
            "Similar company name",
            "Exact ID",
        ] {
            assert!(
                texts.iter().any(|text| text.contains(expected)),
                "missing {expected} at {width}: {texts:?}"
            );
        }
        let reject = buttons(&output, &t("lead_compare.neither"));
        assert_eq!(reject.len(), 1);
        let output = press(&mut comp, &ctx, &hits, width, reject[0]);
        assert_eq!(comp.choice, Some(Choice::Neither));
        let undo = buttons(&output, &t("lead_compare.undo"));
        assert_eq!(undo.len(), 1);
        press(&mut comp, &ctx, &hits, width, undo[0]);
        assert_eq!(comp.choice, None);
        assert_eq!(comp.rows, [0, 2]);
        assert_eq!(hits[0].value, "0007");
    }
}

#[cfg(unix)]
#[test]
fn native_decision_save_restart_reversed_pair_and_undo_work_by_keyboard() {
    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("records.duckdb");
    let conn = duckdb::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE inbox (email VARCHAR);
         INSERT INTO inbox VALUES ('same-test@example.org');
         CREATE TABLE crm (email VARCHAR);
         INSERT INTO crm VALUES ('same-test@example.org');",
    )
    .unwrap();
    drop(conn);
    verify_native_decision_keyboard_roundtrip(vec![path], "same-test@example.org");
}

#[cfg(unix)]
#[test]
fn mixed_sqlite_duckdb_decision_save_restart_reversed_pair_and_undo_by_keyboard() {
    let fixture = tempfile::tempdir().unwrap();
    let duck = fixture.path().join("records.duckdb");
    let conn = duckdb::Connection::open(&duck).unwrap();
    conn.execute_batch("CREATE TABLE inbox AS SELECT 'same-test@example.org' AS email")
        .unwrap();
    drop(conn);
    let sqlite = fixture.path().join("records.sqlite");
    let conn = rusqlite::Connection::open(&sqlite).unwrap();
    conn.execute_batch(
        "CREATE TABLE crm (tenant INTEGER, reference TEXT, email TEXT,
            PRIMARY KEY (tenant, reference)) WITHOUT ROWID;
         INSERT INTO crm VALUES (7, '007', 'same-test@example.org');",
    )
    .unwrap();
    drop(conn);
    verify_native_decision_keyboard_roundtrip(vec![duck, sqlite], "same-test@example.org");
}

#[cfg(unix)]
#[test]
fn parquet_and_excel_decisions_keep_physical_rows_and_undo_by_keyboard() {
    use super::super::{decisions::projected_decision_workbook, tests::parquet_lead_fixture};
    let (_d, parquet) = parquet_lead_fixture();
    verify_native_decision_keyboard_roundtrip(vec![parquet], "same@example.org");
    let (_d, excel) = projected_decision_workbook();
    verify_native_decision_keyboard_roundtrip(vec![excel], "same@example.org");
}

#[cfg(unix)]
fn verify_native_decision_keyboard_roundtrip(paths: Vec<std::path::PathBuf>, query: &str) {
    use crate::app::multi_search::lead_lookup::{Control, run_search};
    let original = paths
        .iter()
        .map(|path| std::fs::read(path).unwrap())
        .collect();
    let results = run_search(paths.clone(), query, &Control::default(), |_| {}).unwrap();
    verify_decision_keyboard_roundtrip(paths, original, &results);
}

#[cfg(unix)]
#[test]
fn mixed_csv_duckdb_decision_save_restart_and_undo_by_keyboard() {
    use super::super::tests::{park_delimited_fixture, submit_from_panel, wait_lead};
    let d = tempfile::tempdir().unwrap();
    let csv = d.path().join("export.csv");
    let duck = d.path().join("records.duckdb");
    std::fs::write(
        &csv,
        "email,notes
same-test@example.org,one
other@example.org,two
",
    )
    .unwrap();
    let conn = duckdb::Connection::open(&duck).unwrap();
    conn.execute_batch("CREATE TABLE inbox AS SELECT 'same-test@example.org' AS email")
        .unwrap();
    drop(conn);
    let paths = vec![csv.clone(), duck.clone()];
    let original = paths
        .iter()
        .map(|path| std::fs::read(path).unwrap())
        .collect();
    let mut app = crate::app::state::OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    park_delimited_fixture(&mut app, &csv, 2);
    app.load_table(duck, "inbox".into(), Some("DuckDB"));
    let ctx = egui::Context::default();
    app.multi_search.query = "same-test@example.org".into();
    submit_from_panel(&mut app, &ctx);
    wait_lead(&mut app, &ctx);
    verify_decision_keyboard_roundtrip(paths, original, &app.multi_search.lead.snapshot);
}

#[cfg(unix)]
fn verify_decision_keyboard_roundtrip(
    paths: Vec<std::path::PathBuf>,
    original: Vec<Vec<u8>>,
    results: &super::super::Snapshot,
) {
    assert!(results.finished && results.errors.is_empty());
    let hits = &results.hits;
    let group = groups::View::from_hits(hits);
    let rows = group.visible(hits, ResultFilter::All, None);
    assert_eq!(rows.len(), 2);
    let ids = [
        rows[0].0.comparison_id().unwrap(),
        rows[1].0.comparison_id().unwrap(),
    ];
    let profile = tempfile::tempdir().unwrap();
    let new_store = || Some(Store::at(Some(profile.path().into())));
    let context = results.decision_context.as_ref();
    assert!(context.is_some());

    let mut compare = Compare {
        open: true,
        rows: ids.to_vec(),
        store: new_store(),
        ..Default::default()
    };
    compare.bind(&group, hits, context);
    let bound = compare.pair.as_ref().unwrap().id.clone();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    render(&mut compare, &ctx, hits, 950.0, vec![]);
    let out = render(&mut compare, &ctx, hits, 950.0, vec![]);
    let left = buttons(&out, &t("lead_compare.left"))[0];
    let out = press(&mut compare, &ctx, hits, 950.0, left);
    assert_eq!(compare.choice, Some(Choice::Left));
    assert!(compare.saved_choice().is_none());
    let save = buttons(&out, &t("lead_decisions.save"))[0];
    press(&mut compare, &ctx, hits, 950.0, save);
    assert_eq!(compare.saved_choice(), Some(Choice::Left));
    drop(compare);

    let mut reopened = Compare {
        open: true,
        rows: ids.into_iter().rev().collect(),
        store: new_store(),
        ..Default::default()
    };
    reopened.bind(&group, hits, context);
    assert_eq!(reopened.choice, Some(Choice::Right));
    assert_eq!(reopened.saved_choice(), Some(Choice::Right));
    assert_eq!(reopened.pair.as_ref().unwrap().id, bound);

    let restarted = egui::Context::default();
    restarted.enable_accesskit();
    render(&mut reopened, &restarted, hits, 950.0, vec![]);
    let out = render(&mut reopened, &restarted, hits, 950.0, vec![]);
    let draft = buttons(&out, &t("lead_compare.left"))[0];
    let out = press(&mut reopened, &restarted, hits, 950.0, draft);
    assert_eq!(reopened.choice, Some(Choice::Left));
    assert_eq!(reopened.saved_choice(), Some(Choice::Right));
    let undo = buttons(&out, &t("lead_compare.undo"))[0];
    let out = press(&mut reopened, &restarted, hits, 950.0, undo);
    assert_eq!(reopened.choice, Some(Choice::Right));
    assert!(new_store().unwrap().get(&bound).is_some());
    let undo = buttons(&out, &t("lead_compare.undo"))[0];
    press(&mut reopened, &restarted, hits, 950.0, undo);
    assert_eq!(reopened.choice, None);
    assert_eq!(new_store().unwrap().get(&bound), None);
    for (path, prior) in paths.iter().zip(original) {
        assert_eq!(std::fs::read(path).unwrap(), prior);
    }
}
