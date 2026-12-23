use super::*;
use super::super::{ResultFilter, Role, RowContext, SourceKey, batch, groups, presets, review};
use egui::accesskit::{Action, ActionRequest, NodeId, TreeId};

fn hit(path: &str, tab: Option<u64>, table: &str, row: usize, role: Role) -> Hit {
    Hit {
        path: PathBuf::from(path),
        tab,
        table: table.into(),
        column: "test".into(),
        value: "shared".into(),
        role,
        distance: u32::from(!role.exact()),
        quality: 0,
        alias_match: false,
        scan_row: Some(row),
        origin: None,
        context: RowContext::default(),
        namespace: None,
        rule_mask: 0,
    }
}

fn sources() -> [Hit; 4] {
    [
        hit("/one/leads.duckdb", None, "crm", 1, Role::Id),
        hit("/two/leads.duckdb", None, "crm", 1, Role::Id),
        hit("/one/leads.duckdb", None, "branches", 1, Role::Company),
        hit("/one/leads.duckdb", Some(42), "crm", 1, Role::Company),
    ]
}

#[test]
fn result_source_filter_keeps_same_named_files_tabs_and_tables_separate() {
    let hits = sources();
    let options = collect(&hits);
    let source = Source::from_hit(&hits[0]);
    assert!(options.same_caption(&source));
    assert_eq!(source.caption(true), "/one/leads.duckdb");
    assert_eq!(options.tables[&source], BTreeSet::from(["branches", "crm"]));
    let mut filter = Filter {
        selected: Some(Selection { source, table: None }),
        ..Default::default()
    };
    assert_eq!(hits.iter().filter(|hit| filter.matches(hit)).count(), 2);
    filter.selected.as_mut().unwrap().table = Some("branches".into());
    assert_eq!(hits.iter().filter(|hit| filter.matches(hit)).map(|hit| hit.table.as_str())
        .collect::<Vec<_>>(), ["branches"]);
    filter.selected.as_mut().unwrap().table = Some("BRANCHES".into());
    assert!(!hits.iter().any(|hit| filter.matches(hit)));
}

#[test]
fn result_source_filter_preserves_rank_conflicts_and_batch_export() {
    let hits = sources();
    let filter = Filter {
        selected: Some(Selection { source: Source::from_hit(&hits[0]), table: None }),
        ..Default::default()
    };
    let view = groups::View::from_hits(&hits);
    let mut visible = view.ordered(&hits, ResultFilter::Review, None, presets::Order::Rank);
    filter.retain(&mut visible);
    assert_eq!(visible.len(), 1, "The hidden peer must still mark the exact ID as ambiguous");
    assert!(visible[0].0.unscoped_id_collision);
    let mut visible = view.ordered(&hits, ResultFilter::All, None, presets::Order::Source);
    filter.retain(&mut visible);
    assert_eq!(visible.iter().map(|(_, proofs)| proofs[0].role).collect::<Vec<_>>(), [Role::Id, Role::Company]);

    let request = std::sync::Arc::new(batch::Request::parse("shared\nmissing").unwrap());
    let lanes = hits[..2].iter().map(|hit| {
        let mut lane = batch::Lane::new(SourceKey::Native(hit.path.clone()), file_label(&hit.path));
        lane.checked.insert(Role::Id);
        lane.tables = 1;
        lane.add(0, hit.clone());
        lane
    }).collect();
    let batch = batch::ResultSet { request, lanes };
    let status = batch.summary(0).status;
    assert_eq!(status, batch::Status::Ambiguous);
    assert_eq!(batch.summary(1).status, batch::Status::Missing);
    let full = review::for_batch(&batch, review::Privacy::Redacted).unwrap();
    assert_eq!(batch.summary(0).hits.iter().filter(|hit| filter.matches(hit)).count(), 1);
    assert_eq!(batch.summary(0).status, status);
    assert_eq!(full.rows, review::for_batch(&batch, review::Privacy::Redacted).unwrap().rows);
}

#[test]
fn result_source_filter_is_keyboard_reachable_and_clears_after_evidence_disappears() {
    let hits = sources();
    let mut filter = Filter::default();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let draw = |filter: &mut Filter, hits: &[Hit], events| {
        let mut output = ctx.run_ui(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(740.0, 900.0))),
            events,
            ..Default::default()
        }, |ui| { filter.show(ui, hits, true, true); });
        output.textures_delta.clear();
        output
    };
    let node = |output: &egui::FullOutput, predicate: &dyn Fn(&egui::accesskit::Node) -> bool| {
        output.platform_output.accesskit_update.as_ref().unwrap().nodes.iter()
            .find_map(|(id, node)| (predicate)(node).then_some(*id))
    };
    let event = |id: NodeId, action| egui::Event::AccessKitActionRequest(ActionRequest {
        action, target_node: id, target_tree: TreeId::ROOT, data: None,
    });
    let enter = |pressed| egui::Event::Key {
        key: egui::Key::Enter, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE,
    };
    let title = t("lead_result_source.title");
    let combo = |output: &egui::FullOutput| node(output, &|n|
        n.role() == egui::accesskit::Role::ComboBox
            && n.value().is_some_and(|value| value.starts_with(&title))
            && n.supports_action(Action::Focus))
        .expect("focusable source combo");
    let out = draw(&mut filter, &hits, vec![]);
    let control = combo(&out);
    let focus = draw(&mut filter, &hits, vec![event(control, Action::Focus)]);
    assert_eq!(focus.platform_output.accesskit_update.as_ref().unwrap().focus, control);
    draw(&mut filter, &hits, vec![enter(true)]);
    let popup = draw(&mut filter, &hits, vec![enter(false)]);
    let branches = node(&popup, &|n| n.label() == Some("branches"))
        .expect("second table shown under the first source");
    draw(&mut filter, &hits, vec![event(branches, Action::Click)]);
    assert!(filter.active());
    assert!(filter.matches(&hits[2]) && !filter.matches(&hits[0]));

    let out = draw(&mut filter, &[], vec![]);
    let control = combo(&out);
    let all = t("lead_target.all");
    let reset = node(&out, &|n| {
        n.role() == egui::accesskit::Role::Button && n.label() == Some(all.as_str())
            && n.supports_action(Action::Focus) && !n.is_disabled()
    }).expect("the reset button remains accessible after evidence is withdrawn");
    draw(&mut filter, &[], vec![event(reset, Action::Focus)]);
    let cleared = draw(&mut filter, &[], vec![enter(true)]);
    assert!(!filter.active());
    assert_eq!(cleared.platform_output.accesskit_update.as_ref().unwrap().focus, control);
    let settled = draw(&mut filter, &[], vec![enter(false)]);
    assert_eq!(settled.platform_output.accesskit_update.as_ref().unwrap().focus, control);
}

#[test]
fn lead_source_reveal_targets_selected_local_path_and_blocks_stale_or_detached_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a").join("leads.csv");
    let b = dir.path().join("b").join("leads.csv");
    for path in [&a, &b] {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "id\n0007\n").unwrap();
    }
    let a = a.canonicalize().unwrap();
    let b = b.canonicalize().unwrap();
    let hits = [
        hit(a.to_str().unwrap(), None, "crm", 1, Role::Id),
        hit(b.to_str().unwrap(), None, "crm", 1, Role::Id),
        hit("", Some(17), "untitled", 1, Role::Company),
        hit("https://example.invalid/leads.csv", Some(18), "remote", 1, Role::Company),
    ];
    let mut filter = Filter {
        selected: Some(Selection { source: Source::from_hit(&hits[1]), table: Some("crm".into()) }),
        ..Default::default()
    };
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let draw = |filter: &mut Filter, hits: &[Hit], ready: bool, events| {
        let mut effect = Effect::default();
        let mut out = ctx.run_ui(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420.0, 340.0))),
            events,
            ..Default::default()
        }, |ui| { effect = filter.show(ui, hits, true, ready); });
        out.textures_delta.clear();
        (effect, out)
    };
    let node = |out: &egui::FullOutput| {
        let title = t("context_menu.reveal_file");
        out.platform_output.accesskit_update.as_ref().unwrap().nodes.iter()
            .find_map(|(id, n)| (n.label() == Some(title.as_str())).then_some((*id, n.is_disabled())))
            .unwrap()
    };
    let (fresh, out) = draw(&mut filter, &hits, true, vec![]);
    assert!(fresh.reveal.is_none());
    let (id, disabled) = node(&out);
    assert!(!disabled);
    let focus = egui::Event::AccessKitActionRequest(ActionRequest {
        action: Action::Focus, target_node: id, target_tree: TreeId::ROOT, data: None,
    });
    let _ = draw(&mut filter, &hits, true, vec![focus]);
    let (pressed, _) = draw(&mut filter, &hits, true, vec![egui::Event::Key {
        key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE,
    }]);
    assert_eq!(pressed.reveal.as_deref(), Some(b.as_path()));
    assert!(!pressed.changed);
    assert!(filter.matches(&hits[1]) && !filter.matches(&hits[0]));
    let expected_error = |filter: &Filter, shown: &[Hit], ready| {
        assert!(filter.reveal_candidate(&collect(shown), ready).is_err());
    };
    expected_error(&filter, &hits, false);
    expected_error(&filter, &hits[..1], true);
    for unavailable in &hits[2..] {
        filter.selected = Some(Selection { source: Source::from_hit(unavailable), table: None });
        expected_error(&filter, &hits, true);
    }
    filter.selected = Some(Selection {
        source: Source::from_hit(&hits[1]), table: Some("removed relation".into()),
    });
    expected_error(&filter, &hits, true);
    assert_eq!(std::fs::read_to_string(b).unwrap(), "id\n0007\n");
}
