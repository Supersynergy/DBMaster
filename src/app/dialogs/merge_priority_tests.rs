use super::super::{merge_impl, remerge, render_merge_versions_dialog};
use super::*;

fn value(s: &str) -> CellValue {
    CellValue::String(s.into())
}

fn key() -> Vec<String> {
    vec!["id".into()]
}

fn table(rows: &[(&str, CellValue)]) -> DataTable {
    DataTable {
        columns: vec![
            ColumnInfo {
                name: "id".into(),
                data_type: "Utf8".into(),
            },
            ColumnInfo {
                name: "company".into(),
                data_type: "Utf8".into(),
            },
        ],
        rows: rows
            .iter()
            .map(|(id, v)| vec![value(id), v.clone()])
            .collect(),
        ..DataTable::empty()
    }
}

fn app() -> OctaApp {
    let mut app = OctaApp::new(
        vec![],
        dbmaster::ui::settings::AppSettings::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let sources = [
        table(&[
            ("001", value("A")),
            ("2", value("same")),
            ("3", value("unchanged")),
        ]),
        table(&[
            ("2", value("same")),
            ("001", value("B")),
            ("3", value("unchanged")),
        ]),
    ];
    let search_mode = app.settings.default_search_mode;
    app.tabs = sources
        .into_iter()
        .enumerate()
        .map(|(i, table)| {
            let mut tab = TabState::new(search_mode);
            tab.custom_tab_label = Some(format!("Book {i}"));
            tab.table = table;
            tab
        })
        .collect();
    app
}

#[test]
fn merge_priority_ties_stay_open_and_only_the_current_preview_can_be_applied() {
    let a = table(&[("001", value("A"))]);
    let b = table(&[("001", value("B"))]);
    let c = table(&[("001", value("B"))]);
    let mut merge = merge_impl::merge::<true>(None, &[&a, &b, &c], &key(), |_| false).unwrap();
    let mut review = Review::default();
    review.reset(3);
    review.set_rank(0, Some(1));
    review.set_rank(1, Some(1));
    review.set_rank(2, Some(2));
    review.preview(&merge);
    assert_eq!(review.planned(&merge), (0, 1));
    review.confirm(&merge).unwrap();
    assert!(review.apply(&mut merge).is_err());
    review.set_rank(0, Some(2));
    review.set_rank(2, Some(1));
    assert!(review.confirm(&merge).is_err());
    review.preview(&merge);
    assert_eq!(review.planned(&merge), (1, 0));
    assert!(review.apply(&mut merge).is_err());
    review.confirm(&merge).unwrap();
    let mut other = merge.clone();
    assert!(review.apply(&mut other).is_err());
    assert!(merge.conflicts[0].choice.is_none());
    review.apply(&mut merge).unwrap();
    assert_eq!(merge.finish().unwrap().get(0, 1), Some(&value("B")));
    assert_eq!(a.get(0, 1), Some(&value("A")));
}

#[test]
fn merge_priority_evidence_keeps_typed_alternatives_and_manual_decisions() {
    let a = table(&[("001", CellValue::Null)]);
    let b = table(&[("001", value(""))]);
    let c = table(&[("001", value("Other"))]);
    let mut merge = merge_impl::merge::<true>(None, &[&a, &b, &c], &key(), |_| false).unwrap();
    assert_eq!(merge.conflicts.len(), 1);
    let mut review = Review::default();
    review.reset(3);
    review.set_rank(0, Some(1));
    review.set_rank(1, Some(2));
    review.set_rank(2, Some(3));
    review.preview(&merge);
    review.confirm(&merge).unwrap();
    merge.conflicts[0].choice = Some(1); // explicit empty text overrides ranked NULL
    let report = evidence(
        &merge,
        &review,
        &["CRM".into(), "Import".into(), "Ledger".into()],
        &key(),
        None,
    )
    .unwrap();
    assert_eq!(report.row_count(), 3);
    assert_eq!(report.get(0, 3), Some(&value("CRM")));
    assert_eq!(report.get(0, 6), Some(&value("NULL")));
    assert_eq!(report.get(1, 6), Some(&value("Utf8")));
    assert_eq!(report.get(1, 7), Some(&value("")));
    assert_eq!(report.get(1, 5), Some(&value(&t("merge_priority.manual"))));
    assert_eq!(report.get(2, 7), Some(&value("Other")));
    review.apply(&mut merge).unwrap();
    assert_eq!(merge.finish().unwrap().get(0, 1), Some(&value("")));
}

#[test]
fn merge_priority_whole_row_deletion_is_never_approved_by_rank() {
    let base = table(&[("001", value("Original"))]);
    let removed = table(&[]);
    let edited = table(&[("001", value("Edited"))]);
    let mut merge =
        merge_impl::merge::<true>(Some(&base), &[&removed, &edited], &key(), |_| false).unwrap();
    let mut review = Review::default();
    review.reset(2);
    review.set_rank(0, Some(1));
    review.set_rank(1, Some(2));
    review.preview(&merge);
    review.confirm(&merge).unwrap();
    assert_eq!(review.unresolved(&merge), 1);
    assert!(review.apply(&mut merge).is_err());
    merge.conflicts[0].choice = Some(1);
    review.apply(&mut merge).unwrap();
    assert_eq!(merge.finish().unwrap().row_count(), 1);
}

#[test]
fn merge_priority_refuses_changed_partial_or_repeated_sources() {
    let mut app = app();
    let picked = [MergeSource::Tab(0), MergeSource::Tab(1)];
    let proofs = Proof::capture_all(&app, &picked).unwrap();
    assert!(Proof::current(&proofs, &app).is_ok());
    app.tabs.swap(0, 1);
    assert!(
        Proof::current(&proofs, &app).is_ok(),
        "tab identity survives reordering"
    );
    app.tabs[1].table.set(0, 1, value("updated"));
    assert_eq!(Proof::current(&proofs, &app), Err("merge_priority.changed"));
    app.tabs[0].table.total_rows = Some(5);
    assert_eq!(
        Proof::capture_all(&app, &picked).err(),
        Some("merge_priority.incomplete")
    );
    assert_eq!(
        Proof::capture_all(&app, &[MergeSource::Tab(1), MergeSource::Tab(1)]).err(),
        Some("merge_priority.duplicate_source")
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.csv");
    std::fs::write(&path, "id,company\n001,Old\n").unwrap();
    let proofs = Proof::capture_all(&app, &[MergeSource::File(Some(path.clone()))]).unwrap();
    std::fs::write(&path, "id,company\n001,New company\n").unwrap();
    assert_eq!(Proof::current(&proofs, &app), Err("merge_priority.changed"));
}

#[test]
fn merge_priority_keyboard_previews_confirms_and_opens_detached_result_and_evidence() {
    use egui::accesskit::{Action, ActionRequest, TreeId};
    use std::time::{Duration, Instant};

    fn frame(app: &mut OctaApp, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 940.0),
            )),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| render_merge_versions_dialog(app, ui.ctx()));
        out.textures_delta.clear();
        out
    }

    fn fire(app: &mut OctaApp, ctx: &egui::Context, name: &str) {
        frame(app, ctx, vec![]);
        let settled = frame(app, ctx, vec![]);
        let target = settled
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some(name) && node.supports_action(Action::Focus))
            .unwrap_or_else(|| panic!("focusable {name}"))
            .0;
        let output = frame(
            app,
            ctx,
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Focus,
                target_tree: TreeId::ROOT,
                target_node: target,
                data: None,
            })],
        );
        assert_eq!(
            output.platform_output.accesskit_update.unwrap().focus,
            target
        );
        frame(
            app,
            ctx,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        frame(
            app,
            ctx,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }

    let mut app = app();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    app.open_merge_priority_dialog();
    let mut st = app.merge_versions_dialog.take().unwrap();
    app.spawn_merge_load(&mut st, &ctx);
    app.merge_versions_dialog = Some(st);
    let until = Instant::now() + Duration::from_secs(8);
    while app.merge_versions_dialog.as_ref().unwrap().job.is_some() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
        frame(&mut app, &ctx, vec![]);
    }

    let mut st = app.merge_versions_dialog.take().unwrap();
    let keys = vec![
        st.loaded
            .as_ref()
            .unwrap()
            .common
            .iter()
            .position(|k| k == "id")
            .unwrap(),
    ];
    if st.keys != keys || (st.result.is_none() && st.verifying.is_none()) {
        st.keys = keys;
        remerge(&mut st);
    }
    app.merge_versions_dialog = Some(st);
    while app
        .merge_versions_dialog
        .as_ref()
        .unwrap()
        .verifying
        .is_some()
        && Instant::now() < until
    {
        std::thread::sleep(Duration::from_millis(5));
        frame(&mut app, &ctx, vec![]);
    }
    let st = app.merge_versions_dialog.as_mut().unwrap();
    assert_eq!(st.result.as_ref().unwrap().unresolved(), 1);
    let review = st.priority.as_mut().unwrap();
    review.set_rank(0, Some(2));
    review.set_rank(1, Some(1));
    fire(&mut app, &ctx, &t("merge_priority.preview"));
    assert_eq!(app.tabs.len(), 2);
    fire(&mut app, &ctx, &t("merge_priority.approve"));
    assert_eq!(app.tabs.len(), 2);
    fire(&mut app, &ctx, &t("mergev.open_result"));

    assert_eq!(app.tabs.len(), 4);
    assert!(app.tabs[2].table.source_path.is_none());
    assert!(app.tabs[3].table.source_path.is_none());
    assert_eq!(app.tabs[2].table.row_count(), 2);
    assert_eq!(app.tabs[3].table.get(0, 1), Some(&value("B")));
    assert_eq!(app.tabs[0].table.get(0, 1), Some(&value("A")));
    assert_eq!(app.tabs[1].table.get(1, 1), Some(&value("B")));
}

#[test]
#[ignore = "opt-in read-only benchmark; uses real IDs and constructed alternatives without printing values"]
fn benchmark_merge_priority_real_lead_keys() {
    let path = PathBuf::from(std::env::var_os("DBMASTER_PRIORITY_BENCH_DB").expect("path"));
    let stamp = Stamp::read(&path);
    let connection = duckdb::Connection::open_with_flags(
        &path,
        duckdb::Config::default()
            .access_mode(duckdb::AccessMode::ReadOnly)
            .unwrap(),
    )
    .unwrap();
    connection
        .execute_batch("SET enable_external_access = false; SET threads = 2")
        .unwrap();
    let mut stmt = connection
        .prepare("SELECT id FROM main.leads WHERE id IS NOT NULL AND trim(id) <> '' LIMIT 100000")
        .unwrap();
    let started = std::time::Instant::now();
    let ids = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let read = started.elapsed().as_millis();
    assert_eq!(ids.len(), 100_000);
    let source = |name| {
        table(
            &ids.iter()
                .map(|id| (id.as_str(), value(name)))
                .collect::<Vec<_>>(),
        )
    };
    let a = source("Reference A");
    let b = source("Reference B");
    let c = source("Reference C");
    let now = std::time::Instant::now();
    let mut merge = merge_impl::merge::<true>(None, &[&a, &b, &c], &key(), |_| false).unwrap();
    let merge_ms = now.elapsed().as_millis();
    let mut review = Review::default();
    review.reset(3);
    review.set_rank(0, Some(2));
    review.set_rank(1, Some(1));
    review.set_rank(2, Some(3));
    let now = std::time::Instant::now();
    review.preview(&merge);
    let preview_ms = now.elapsed().as_millis();
    assert_eq!(review.planned(&merge), (ids.len(), 0));
    review.confirm(&merge).unwrap();
    let started = std::time::Instant::now();
    let proof = evidence(
        &merge,
        &review,
        &["A".into(), "B".into(), "C".into()],
        &key(),
        None,
    )
    .unwrap();
    let evidence_ms = started.elapsed().as_millis();
    assert_eq!(proof.row_count(), 300_000);
    assert!(
        proof
            .rows
            .chunks_exact(3)
            .all(|item| item[1][7] == value("Reference B"))
    );
    drop(proof);
    review.apply(&mut merge).unwrap();
    let out = merge.finish().unwrap();
    assert!(out.rows.iter().all(|row| row[1] == value("Reference B")));
    assert_eq!(out.row_count(), ids.len());
    assert!(Stamp::read(&path) == stamp);
    println!(
        "rows={} sources=3 read_ms={read} merge_ms={merge_ms} preview_ms={preview_ms} evidence_ms={evidence_ms} valid=true",
        ids.len()
    );
}

#[test]
fn merge_priority_never_uses_a_suggestion_hidden_by_a_manual_choice() {
    let a = table(&[("1", value("A")), ("2", value("A")), ("3", value("A"))]);
    let b = table(&[("1", value("B")), ("2", value("B")), ("3", value("B"))]);
    let mut merge = merge_impl::merge::<true>(None, &[&a, &b], &key(), |_| false).unwrap();
    let mut review = Review::default();
    review.reset(2);
    review.set_rank(1, Some(1));
    merge.conflicts[0].choice = Some(0); // hidden at preview
    review.preview(&merge);
    merge.conflicts[1].choice = Some(0); // hidden at approval
    review.confirm(&merge).unwrap();
    merge.conflicts[0].choice = None;
    merge.conflicts[1].choice = None;
    assert_eq!(review.unresolved(&merge), 2);
    assert!(review.apply(&mut merge).is_err());
    assert!(merge.conflicts[2].choice.is_none());
}

#[cfg(unix)]
#[test]
fn merge_priority_checks_the_canonical_file_type_before_reading() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("not-a-csv.duckdb");
    let alias = dir.path().join("looks-like-a.csv");
    std::fs::write(&target, b"not CSV").unwrap();
    std::os::unix::fs::symlink(&target, &alias).unwrap();
    assert_eq!(
        Proof::capture_all(&app(), &[MergeSource::File(Some(alias))]).err(),
        Some("merge_priority.invalid_source"),
    );
}
