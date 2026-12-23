use super::*;
use egui::accesskit::{Action, ActionRequest, NodeId, Role as UiRole, TreeId};
use dbmaster::data::CellValue;

fn fixture() -> Panel {
    use super::super::{Role, RowContext};
    let request = Arc::new(batch::Request::parse("001\nmissing\n\n001\nheaped\n").unwrap());
    let mut lane = batch::Lane::new(SourceKey::Loaded(42), "Fixture".into());
    lane.checked.insert(Role::Id);
    lane.tables = 1;
    let hit = |value: &str, row| Hit {
        path: PathBuf::new(),
        table: "Fixture".into(),
        column: "lead_id".into(),
        value: value.into(),
        role: Role::Id,
        distance: 0,
        quality: 10_000,
        alias_match: false,
        tab: Some(42),
        scan_row: Some(row),
        origin: None,
        context: RowContext::default(),
        namespace: None,
        rule_mask: 0,
    };
    lane.add(0, hit("001", 0));
    lane.add(2, hit("heaped", 1));
    lane.add(2, hit("heaped", 2));
    Panel {
        draft: "001\nmissing\n\n001\nheaped\n".into(),
        result: Some(batch::ResultSet {
            request,
            lanes: vec![lane],
        }),
        ..Default::default()
    }
}

#[test]
fn batch_status_filter_keeps_lines_duplicates_and_incomplete_checks_separate() {
    let mut panel = fixture();
    let result = panel.result.as_mut().unwrap();
    assert_eq!(
        &*StatusFilter::All.lines(result),
        &[(1, 0), (2, 1), (4, 0), (5, 2)]
    );
    assert_eq!(&*StatusFilter::One.lines(result), &[(1, 0), (4, 0)]);
    assert_eq!(&*StatusFilter::Missing.lines(result), &[(2, 1)]);
    assert_eq!(&*StatusFilter::Review.lines(result), &[(5, 2)]);
    assert!(StatusFilter::Incomplete.lines(result).is_empty());

    result.lanes[0].partial = true;
    assert!(StatusFilter::Missing.lines(result).is_empty());
    assert!(StatusFilter::One.lines(result).is_empty());
    assert!(StatusFilter::Review.lines(result).is_empty());
    assert_eq!(
        &*StatusFilter::Incomplete.lines(result),
        &*StatusFilter::All.lines(result)
    );
}

fn frame(panel: &mut Panel, ctx: &egui::Context, events: Vec<egui::Event>) -> egui::FullOutput {
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(740.0, 900.0),
            )),
            events,
            ..Default::default()
        },
        |ui| {
            let action = panel.render(ui, false, false, None, false, &[]);
            assert!(!action.submit && action.origin.is_none());
        },
    );
    out.textures_delta.clear();
    out
}

fn find(
    out: &egui::FullOutput,
    predicate: impl Fn(&egui::accesskit::Node) -> bool,
) -> Option<NodeId> {
    out.platform_output
        .accesskit_update
        .as_ref()?
        .nodes
        .iter()
        .find_map(|(id, node)| predicate(node).then_some(*id))
}

fn action(node: NodeId, action: Action) -> egui::Event {
    egui::Event::AccessKitActionRequest(ActionRequest {
        action,
        target_node: node,
        target_tree: TreeId::ROOT,
        data: None,
    })
}

fn enter(pressed: bool) -> egui::Event {
    egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

#[test]
fn batch_status_filter_is_accessible_and_does_not_narrow_the_review_report() {
    let mut panel = fixture();
    panel.selected = Some(0);
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    frame(&mut panel, &ctx, vec![]);
    let form = frame(&mut panel, &ctx, vec![]);
    let choose = |panel: &mut Panel, choice: StatusFilter, form| {
        let caption = t(choice.key());
        let control = find(form, |node| {
            node.role() == UiRole::Button
                && node.label() == Some(&caption)
                && node.supports_action(Action::Focus)
        })
        .expect("focusable status filter");
        let focused = frame(panel, &ctx, vec![action(control, Action::Focus)]);
        assert_eq!(
            focused
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .focus,
            control
        );
        frame(panel, &ctx, vec![enter(true)]);
        frame(panel, &ctx, vec![enter(false)])
    };
    let filtered = choose(&mut panel, StatusFilter::Missing, &form);
    assert_eq!(panel.status_filter, StatusFilter::Missing);
    assert!(panel.selected.is_none());
    assert!(
        find(&filtered, |node| node
            .label()
            .is_some_and(|s| s.starts_with("2: missing")))
        .is_some()
    );
    assert!(
        find(&filtered, |node| node
            .label()
            .is_some_and(|s| s.starts_with("1: 001")))
        .is_none()
    );
    let report = super::super::review::for_batch(
        panel.result.as_ref().unwrap(),
        super::super::review::Privacy::Redacted,
    )
    .unwrap();
    let kind = report
        .columns
        .iter()
        .position(|column| column.name == "kind")
        .unwrap();
    let line = report
        .columns
        .iter()
        .position(|column| column.name == "input_line")
        .unwrap();
    let exported: Vec<_> = report
        .rows
        .iter()
        .filter(|row| row[kind] == CellValue::String("input".into()))
        .map(|row| row[line].clone())
        .collect();
    assert_eq!(exported, [1, 2, 4, 5].map(CellValue::Int));
    let restored = choose(&mut panel, StatusFilter::All, &filtered);
    assert_eq!(panel.status_filter, StatusFilter::All);
    assert!(
        find(&restored, |node| node
            .label()
            .is_some_and(|s| s.starts_with("4: 001")))
        .is_some()
    );
}

#[test]
fn filtered_batch_review_keeps_original_lines_witnesses_and_search_coverage() {
    use super::super::review::{Privacy, for_batch, for_batch_filtered};
    let mut panel = fixture();
    let default = for_batch(panel.result.as_ref().unwrap(), Privacy::Redacted).unwrap();
    panel.status_filter = StatusFilter::One;
    let scope = panel.filtered_scope().unwrap();
    assert_eq!(scope.shown, 2);
    let result = panel.result.as_ref().unwrap();
    let redacted = for_batch_filtered(result, Privacy::Redacted, scope).unwrap();
    let full = for_batch_filtered(result, Privacy::Full, scope).unwrap();
    assert_eq!(redacted.columns.len(), default.columns.len());

    let index = |name| {
        default
            .columns
            .iter()
            .position(|column| column.name == name)
            .unwrap()
    };
    let kind = index("kind");
    let line = index("input_line");
    let group = index("input_group");
    let input = index("input");
    let value = index("match_value");
    assert_eq!(full.rows.len(), 5);
    assert_eq!(redacted.rows.len(), full.rows.len());
    for (row, line_number, row_kind) in [
        (0, 1, "input"),
        (1, 1, "witness"),
        (2, 4, "input"),
        (3, 4, "witness"),
    ] {
        let cells = &full.rows[row];
        assert_eq!(cells[kind], CellValue::String(row_kind.into()));
        assert_eq!(cells[line], CellValue::Int(line_number));
        assert_eq!(cells[group], CellValue::Int(1));
        assert_eq!(cells[input], CellValue::String("001".into()));
        assert_eq!(redacted.rows[row][input], CellValue::Null);
        assert_eq!(redacted.rows[row][value], CellValue::Null);
    }
    assert_eq!(full.rows[1][value], CellValue::String("001".into()));
    assert_eq!(full.rows[3][value], CellValue::String("001".into()));
    assert_eq!(redacted.rows.last(), default.rows.last());
    assert_eq!(
        full.rows[4][kind],
        CellValue::String("source_coverage".into())
    );
    assert!(!format!("{full:?}").contains("heaped"));

    panel.status_filter = StatusFilter::Incomplete;
    let empty = panel.filtered_scope().unwrap();
    assert_eq!(empty.shown, 0);
    assert!(for_batch_filtered(panel.result.as_ref().unwrap(), Privacy::Redacted, empty).is_err());
}

#[test]
fn live_batch_preview_is_visible_only_for_the_current_running_draft() {
    let mut panel = fixture();
    let batch = panel.result.take().unwrap();
    let rows = batch::preview(&batch.request, &batch.lanes, None);
    assert_eq!(rows.len(), 2);
    panel.preview = Some(Arc::new(Mutex::new(rows)));

    let render = |panel: &mut Panel, running, stale| {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        // Warm the layout and AccessKit tree on the same sized viewport as
        // the existing keyboard tests. The preview is absent in this frame.
        frame(panel, &ctx, vec![]);
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(740.0, 900.0),
                )),
                ..Default::default()
            },
            |ui| {
                let action = panel.render(ui, false, running, None, stale, &[]);
                assert!(action.origin.is_none() && action.followup.is_none());
            },
        );
        out.textures_delta.clear();
        let tree = out.platform_output.accesskit_update.as_ref().unwrap();
        let heading = |text: &str| text == "Preliminary batch matches";
        let evidence = |text: &str| text.contains("Fixture - lead_id");
        let painted = |predicate: &dyn Fn(&str) -> bool| {
            out.shapes.iter().any(|s| {
                matches!(&s.shape, egui::Shape::Text(t) if predicate(t.galley.text()))
            })
        };
        let exposed = |predicate: &dyn Fn(&str) -> bool| {
            // egui sets the readable text as AccessKit's Value for labels.
            tree.nodes.iter().any(|(_, node)| {
                node.role() == UiRole::Label && node.value().is_some_and(predicate)
            })
        };
        let has_preview = painted(&heading);
        let has_proof = painted(&evidence);
        assert_eq!(exposed(&heading), has_preview);
        assert_eq!(exposed(&evidence), has_proof);
        (has_preview, has_proof)
    };
    assert_eq!(render(&mut panel, true, false), (true, true));
    assert!(panel.result.is_none() && panel.filtered_scope().is_none() && panel.contact_offer().is_none());
    assert_eq!(render(&mut panel, true, true), (false, false));
    assert_eq!(render(&mut panel, false, false), (false, false));
}

#[test]
fn stale_alias_cannot_open_an_original_or_source_tab() {
    use super::super::{Role, RowContext, origin};
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("evidence.csv");
    std::fs::write(&path, "company_name\nOld Port\n").unwrap();
    let request = Arc::new(batch::Request::in_mode("Beacon Ventures", batch::Mode::Company).unwrap());
    let mut lane = batch::Lane::new(SourceKey::Loaded(42), "Aliases".into());
    lane.checked.insert(Role::Company);
    lane.tables = 1;
    let plan = super::super::fuzzy_batch::Plan::build(&request.entries).unwrap();
    let search = batch::ColumnSearch { request: &request, fuzzy: Some(&plan) };
    search.add_to(
        &mut lane, 0, false, false, Some("Old Port".into()),
        Hit {
            path: path.clone(),
            table: "Companies".into(),
            column: "company_name".into(),
            value: "Old Port".into(),
            role: Role::Company,
            distance: 1,
            quality: 9900,
            alias_match: true,
            tab: Some(42),
            scan_row: Some(0),
            origin: Some(origin::Anchor::Native {
                rowid: 0,
                version: origin::SourceVersion::read(&path).unwrap(),
                digest: String::new(),
            }),
            context: RowContext::default(),
            namespace: None,
            rule_mask: 0,
        },
    ).unwrap();
    let mut panel = Panel {
        draft: "Beacon Ventures".into(),
        mode: batch::Mode::Company,
        selected: Some(0),
        result: Some(batch::ResultSet { request, lanes: vec![lane] }),
        ..Default::default()
    };
    for stale in [false, true] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let render = |panel: &mut Panel, events| {
            let mut action_out = None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(740.0, 900.0))),
                    events,
                    ..Default::default()
                },
                |ui| action_out = Some(panel.render(ui, false, false, None, stale, &[])),
            );
            out.textures_delta.clear();
            (out, action_out.unwrap())
        };
        render(&mut panel, vec![]);
        let (form, _) = render(&mut panel, vec![]);
        for name in ["Original row", "Source tab"] {
            let target = find(&form, |node| {
                node.role() == UiRole::Button
                    && node.label() == Some(name)
                    && node.is_disabled() == stale
            }).expect("alias evidence controls expose their disabled state");
            let (_, result) = render(&mut panel, vec![action(target, Action::Click)]);
            assert_eq!(result.origin.is_some() || result.tab.is_some(), !stale);
        }
    }
}

#[test]
fn rendered_batch_rule_reason_distinguishes_the_matched_branch_and_hides_stale_proof() {
    use super::super::{Role, RowContext, details, rules};
    let rule = rules::Rule::Group { op: rules::Logic::Any, rules: vec![
        rules::Rule::Match { facet: details::Facet::City, term: "Berlin".into() },
        rules::Rule::Match { facet: details::Facet::City, term: "Paris".into() },
    ] };
    let request = Arc::new(batch::Request::parse("001").unwrap().with_criteria(details::Criteria {
        rule: Some(rule), ..Default::default()
    }).unwrap());
    let mut lane = batch::Lane::new(SourceKey::Loaded(42), "Branches".into());
    lane.checked.insert(Role::Id);
    lane.tables = 1;
    lane.add(0, Hit {
        path: PathBuf::new(), table: "Fixture".into(), column: "lead_id".into(), value: "001".into(),
        role: Role::Id, distance: 0, quality: 10_000, alias_match: false, tab: Some(42), scan_row: Some(0),
        origin: None, context: RowContext::default(), namespace: None, rule_mask: 2,
    });
    let mut panel = Panel {
        draft: "001".into(), selected: Some(0), result: Some(batch::ResultSet { request, lanes: vec![lane] }),
        ..Default::default()
    };
    for stale in [false, true] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let render = |panel: &mut Panel| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(740.0, 900.0))),
                    ..Default::default()
                },
                |ui| { panel.render(ui, false, false, None, stale, &[]); },
            );
            out.textures_delta.clear();
            out
        };
        render(&mut panel);
        let form = render(&mut panel);
        let proof = find(&form, |node| node.role() == UiRole::Label
            && node.value().is_some_and(|text| text.starts_with("Satisfied rules:") && text.contains("Paris") && !text.contains("Berlin")));
        assert_eq!(proof.is_some(), !stale);
    }
}
