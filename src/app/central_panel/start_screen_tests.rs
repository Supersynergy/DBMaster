use super::*;
use egui::accesskit::{Action, ActionRequest, Role, TreeId};

fn frame(
    app: &mut OctaApp,
    ctx: &egui::Context,
    width: f32,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 720.0),
            )),
            events,
            ..Default::default()
        },
        |ui| {
            app.render_multi_search_panel(ui);
            app.render_start_screen(ui);
        },
    );
    out.textures_delta.clear();
    out
}

fn named_button(output: &egui::FullOutput, label: &str) -> egui::accesskit::NodeId {
    let (id, _) = output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| node.role() == Role::Button && node.label() == Some(label))
        .unwrap_or_else(|| panic!("missing button {label}"));
    *id
}

fn focus(node: egui::accesskit::NodeId) -> egui::Event {
    egui::Event::AccessKitActionRequest(ActionRequest {
        action: Action::Focus,
        target_tree: TreeId::ROOT,
        target_node: node,
        data: None,
    })
}

fn key(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

#[test]
fn start_screen_keeps_primary_actions_accessible_and_opens_recents_with_keyboard() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Quarterly Leads.csv");
    std::fs::write(
        &path,
        "company
Acme
",
    )
    .unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.recent_files = vec![
        path.display().to_string(),
        dir.path().join("gone.csv").display().to_string(),
    ];

    for width in [340.0, 900.0] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let out = frame(&mut app, &ctx, width, vec![]);
        let open = named_button(&out, &t("start.file"));
        named_button(&out, &t("start.browse"));
        let external = named_button(&out, &t("start.open_folder_external"));
        assert_ne!(external, named_button(&out, &t("start.browse")));
        named_button(&out, &t("file_menu.new_table"));
        named_button(&out, &t("start.unavailable").replace("{count}", "1"));
        let reveal = named_button(&out, &t("context_menu.reveal_file"));
        let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
        let bounds = |id| {
            nodes
                .iter()
                .find(|(node_id, _)| *node_id == id)
                .unwrap()
                .1
                .bounds()
                .unwrap()
        };
        let folder_rect = bounds(external);
        assert!(folder_rect.y0 >= bounds(open).y1);
        assert!(folder_rect.x0 >= 0.0 && folder_rect.x1 <= f64::from(width));
        let rect = bounds(reveal);
        assert!(rect.x0 >= 0.0 && rect.x1 <= f64::from(width));
        let file_rect = bounds(named_button(&out, "Quarterly Leads.csv"));
        if width == 340.0 {
            assert!(rect.y0 >= file_rect.y1);
        } else {
            assert!(rect.x0 >= file_rect.x1);
        }
        let file = named_button(&out, "Quarterly Leads.csv");
        let text: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        assert!(text.contains(&t("menu.recent_files").as_str()));
        assert!(text.iter().any(|text| text.contains("SQLite / DuckDB")));
        assert!(
            !text.iter().any(
                |line| line.contains(dir.path().to_str().unwrap()) || line.contains("gone.csv")
            )
        );
        frame(&mut app, &ctx, width, vec![focus(file)]);
        frame(&mut app, &ctx, width, vec![key(egui::Key::Enter)]);
        assert_eq!(
            app.pending_open_queue.pop_front().as_deref(),
            Some(path.as_path())
        );
    }
}

#[test]
fn start_screen_lead_entry_focuses_search_and_offers_files_without_opening_a_tab() {
    for width in [340.0, 900.0] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = OctaApp::new(
            vec![],
            Default::default(),
            dbmaster::ui::settings::IconVariant::Rose,
        );
        let label = t("start.lead_lookup");
        let out = frame(&mut app, &ctx, width, vec![]);
        let button = named_button(&out, &label);
        frame(&mut app, &ctx, width, vec![focus(button)]);
        frame(&mut app, &ctx, width, vec![key(egui::Key::Enter)]);
        assert!(app.multi_search.visible);
        assert!(app.multi_search.focus_query);
        let after = frame(&mut app, &ctx, width, vec![]);
        let tree = after.platform_output.accesskit_update.as_ref().unwrap();
        let add = named_button(&after, &t("lead_delimited.add_sources"));
        assert_ne!(tree.focus, add);
        assert!(tree.nodes.iter().any(|(id, node)| {
            *id == tree.focus && node.role() == Role::TextInput
        }));
        assert!(!app.multi_search.focus_query);
        assert!(app.multi_search.query.is_empty());
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.tabs[0].table.col_count(), 0);
        assert!(app.pending_open_queue.is_empty());
    }
}

#[test]
fn start_screen_filter_escape_restores_results_and_keeps_keyboard_focus() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Leads.csv");
    std::fs::write(
        &path,
        "company
Acme
",
    )
    .unwrap();
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.recent_files.push(path.display().to_string());
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let out = frame(&mut app, &ctx, 340.0, vec![]);
    let (filter, _) = out
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| node.role() == Role::TextInput)
        .unwrap();
    frame(&mut app, &ctx, 340.0, vec![focus(*filter)]);
    let out = frame(
        &mut app,
        &ctx,
        340.0,
        vec![egui::Event::Text("absent".into())],
    );
    assert!(
        out.shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Text(s)
        if s.galley.text() == t("start.no_matches")))
    );
    let out = frame(&mut app, &ctx, 340.0, vec![key(egui::Key::Escape)]);
    named_button(&out, "Leads.csv");
    assert_eq!(
        out.platform_output.accesskit_update.as_ref().unwrap().focus,
        *filter
    );
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "company
Acme
"
    );
}

#[test]
fn start_screen_filter_uses_names_and_parents_and_missing_cleanup_preserves_files() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join("München");
    std::fs::create_dir(&parent).unwrap();
    assert_eq!(recent_status(&parent), RecentStatus::Unavailable);
    let existing = parent.join("Quarterly Leads.csv");
    let missing = parent.join("Gone.csv");
    std::fs::write(&existing, b"immutable").unwrap();

    let mut history = vec![
        existing.display().to_string(),
        missing.display().to_string(),
    ];
    let rank = |query| RecentQuery::new(query).rank(&history[0]);
    for query in ["münchen quarterly", "munchen quarterly", ""] {
        assert_eq!(rank(query), Some(RecentMatch::Direct));
    }
    assert_eq!(rank("quarterly-leads"), Some(RecentMatch::Filename));
    for query in [
        "munchne quaterly",
        "munchen laeds",
        "munchen leadds",
        "munchen leods",
    ] {
        assert_eq!(rank(query), Some(RecentMatch::Similar));
    }
    for query in ["???", "münchen paris", "csb", "leadsyx", "münchen 2026"] {
        assert_eq!(rank(query), None);
    }
    assert_eq!(recent_status(&missing), RecentStatus::Missing);
    assert_eq!(recent_status(&existing), RecentStatus::Ready(9));
    assert!(remove_missing(&mut history));
    assert_eq!(history, [existing.display().to_string()]);
    assert!(!remove_missing(&mut history));
    assert_eq!(std::fs::read(&existing).unwrap(), b"immutable");
}

#[test]
fn start_screen_typo_filter_ranks_direct_first_and_opens_selected_file() {
    let dir = tempfile::tempdir().unwrap();
    let direct = dir.path().join("Leads west.csv");
    let similar = dir.path().join("Laeds east.csv");
    let unrelated = dir.path().join("Invoices.csv");
    let folder_only = dir.path().join("Leads").join("Pipeline.csv");
    std::fs::create_dir(folder_only.parent().unwrap()).unwrap();
    for path in [&direct, &similar, &unrelated, &folder_only] {
        std::fs::write(path, "company\nAcme\n").unwrap();
    }
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    // Newer typo candidates must not outrank a direct query match.
    app.recent_files = [&similar, &folder_only, &unrelated, &direct]
        .into_iter()
        .map(|path| path.display().to_string())
        .collect();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let start = frame(&mut app, &ctx, 900.0, vec![]);
    let (filter, _) = start
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, n)| n.role() == Role::TextInput)
        .unwrap();
    frame(&mut app, &ctx, 900.0, vec![focus(*filter)]);
    let filtered = frame(
        &mut app,
        &ctx,
        900.0,
        vec![egui::Event::Text("leads".into())],
    );
    let first = named_button(&filtered, "Leads west.csv");
    let second = named_button(&filtered, "Laeds east.csv");
    let rows = &filtered
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes;
    let y = |id| {
        rows.iter()
            .find(|(node_id, _)| *node_id == id)
            .unwrap()
            .1
            .bounds()
            .unwrap()
            .y0
    };
    let path_only = named_button(&filtered, "Pipeline.csv");
    assert!(y(first) < y(path_only) && y(path_only) < y(second));
    assert!(
        !filtered
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Text(t)
        if t.galley.text() == "Invoices.csv"))
    );
    frame(&mut app, &ctx, 900.0, vec![focus(second)]);
    frame(&mut app, &ctx, 900.0, vec![key(egui::Key::Enter)]);
    assert_eq!(
        app.pending_open_queue.pop_front().as_deref(),
        Some(similar.as_path())
    );
    assert_eq!(std::fs::read_to_string(similar).unwrap(), "company\nAcme\n");
}

#[cfg(unix)]
#[test]
fn missing_cleanup_preserves_disconnected_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let link = dir.path().join("offline.csv");
    std::os::unix::fs::symlink(dir.path().join("destination.csv"), &link).unwrap();
    assert_eq!(recent_status(&link), RecentStatus::Unavailable);
    assert!(!remove_missing(&mut vec![link.display().to_string()]));
    assert!(std::fs::symlink_metadata(link).unwrap().is_symlink());
}

#[test]
fn expanded_tools_are_below_the_centred_search_and_precede_the_ribbon() {
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.settings.show_ribbon = true;
    for width in [680.0, 1100.0, 1500.0, 2056.0] {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 720.0),
                )),
                ..Default::default()
            },
            |ui| app.render_toolbar(ui),
        );
        let pos = |name: &str| {
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == name => Some(t.pos),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {name} at {width}"))
        };
        let search = pos(&t("instant_search.placeholder"));
        let brand = pos("DBMaster");
        let file = pos(&t("menu.file"));
        let smartchat = pos("Smartchat");
        let help = (width >= 1100.0).then(|| pos(&t("menu.help")));
        out.textures_delta.clear();
        assert!(brand.x < search.x && search.x < smartchat.x);
        assert!(
            file.y > search.y,
            "Tools must be on their own row at {width}"
        );
        if let Some(help) = help {
            assert!(help.y > search.y && help.x > file.x);
        }
    }
}
