use super::*;
use dbmaster::data::{CellValue, ColumnInfo, DataTable};
use eframe::egui;

fn frame(
    app: &mut OctaApp,
    ctx: &egui::Context,
    width: f32,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let mut out = ctx.run_ui(
        egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 720.0),
            )),
            ..Default::default()
        },
        |ui| app.render_toolbar(ui),
    );
    out.textures_delta.clear();
    out
}

#[test]
fn instant_search_is_pinned_and_filters_without_enter() {
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.tabs[0].table = DataTable {
        columns: vec![ColumnInfo {
            name: "City".into(),
            data_type: "String".into(),
        }],
        rows: vec![
            vec![CellValue::String("Berlin".into())],
            vec![CellValue::String("Hamburg".into())],
        ],
        ..DataTable::empty()
    };
    let ctx = egui::Context::default();
    let hint = dbmaster::i18n::t("instant_search.placeholder");
    for width in [680.0, 1100.0, 1500.0] {
        let out = frame(&mut app, &ctx, width, vec![]);
        for name in [&hint, &"Smartchat".to_string()] {
            let shape = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == name => Some(t),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {name} at {width}"));
            assert!(
                shape.pos.x >= 0.0 && shape.pos.x + shape.galley.size().x <= width,
                "{name} offscreen at {width}"
            );
            assert!(shape.pos.y < 70.0);
        }
    }
    app.search_focus_requested = true;
    frame(&mut app, &ctx, 680.0, vec![]);
    frame(
        &mut app,
        &ctx,
        680.0,
        vec![egui::Event::Text("Berlin".into())],
    );
    assert_eq!(app.tabs[0].search_text, "Berlin");
    assert!(app.tabs[0].filter_dirty);
    app.recompute_filter();
    assert_eq!(app.tabs[0].filtered_rows, vec![0]);
    frame(
        &mut app,
        &ctx,
        680.0,
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }],
    );
    app.recompute_filter();
    assert!(app.tabs[0].search_text.is_empty());
    assert_eq!(app.tabs[0].filtered_rows, vec![0, 1]);
}

#[test]
fn instant_search_can_be_found_by_name() {
    assert!(crate::app::command_search::INSIDE.contains(&(
        "instant_search.placeholder",
        dbmaster::ui::shortcuts::ShortcutAction::FocusSearch,
    )));
}

#[test]
fn dbmaster_top_bar_centres_the_search_and_keeps_actions_at_small_widths() {
    use egui::accesskit::Role;
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.tabs[0].table = DataTable {
        columns: vec![ColumnInfo {
            name: "Kontakt".into(),
            data_type: "String".into(),
        }],
        rows: vec![vec![CellValue::String("Berlin".into())]],
        ..DataTable::empty()
    };
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    for width in [400., 700., 1200.] {
        for custom in [false, true] {
            app.settings.use_custom_title_bar = custom;
            app.settings.show_ribbon = false;
            app.search_focus_requested = true;
            let out = frame(&mut app, &ctx, width, vec![]);
            let tree = out.platform_output.accesskit_update.unwrap();
            let id = tree.focus;
            let input = tree
                .nodes
                .iter()
                .find(|(n, _)| *n == id)
                .unwrap_or_else(|| panic!("No search focus at {width}, custom {custom}"))
                .1
                .clone();
            assert_eq!(input.role(), Role::TextInput);
            let rect = input.bounds().expect("position of search field");
            let midpoint = (rect.x0 + rect.x1) * 0.5;
            assert!(
                (midpoint - f64::from(width) * 0.5).abs() < 50.,
                "Search is not near the horizontal centre: {rect:?} of {width}, custom {custom}"
            );
            assert!(rect.y1 < 52. && rect.x0 >= 0. && rect.x1 <= f64::from(width));
            let labels: Vec<_> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) if s.clip_rect.intersects(t.visual_bounding_rect()) => {
                        Some(t.galley.text())
                    }
                    _ => None,
                })
                .collect();
            assert!(
                labels.contains(&"DBMaster") && labels.contains(&"Smartchat"),
                "{labels:?}"
            );
            assert!(!labels.contains(&"DBviewy"));
        }
    }
}

#[test]
fn dbmaster_top_bar_keyboard_reaches_about_with_tools_folded() {
    use egui::accesskit::{Action, ActionRequest, Role, TreeId};
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.settings.show_ribbon = false;
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let f = |app: &mut OctaApp, events| {
        frame(app, &ctx, 700., events)
            .platform_output
            .accesskit_update
            .unwrap()
    };
    f(&mut app, vec![]);
    let tree = f(&mut app, vec![]);
    let button = |tree: &egui::accesskit::TreeUpdate, label: &str| {
        tree.nodes
            .iter()
            .find(|(_, n)| n.role() == Role::Button && n.label() == Some(label))
            .unwrap_or_else(|| panic!("missing accessible button {label}"))
            .0
    };
    let activate = |id| {
        egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target_node: id,
            target_tree: TreeId::ROOT,
            data: None,
        })
    };
    f(&mut app, vec![activate(button(&tree, "DBMaster"))]);
    let menu = f(&mut app, vec![]);
    let about = button(&menu, &dbmaster::i18n::t("help_menu.about"));
    let _settings = button(&menu, &dbmaster::i18n::t("help_menu.settings"));
    let _columns = button(&menu, &dbmaster::i18n::t("menu.columns"));
    f(&mut app, vec![activate(about)]);
    assert!(app.show_about_dialog);
    assert!(!app.settings.show_ribbon);
}

#[test]
fn dbmaster_ribbon_keyboard_fold_persists_across_processes() {
    use dbmaster::ui::settings::AppSettings;
    use egui::accesskit::{Action, ActionRequest, Role, Toggled, TreeId, TreeUpdate};
    const PHASE: &str = "DBMASTER_RIBBON_TEST_PHASE";
    let phase = std::env::var(PHASE).ok();
    if phase.is_none() {
        let dir = tempfile::tempdir().unwrap();
        let settings_dir = dir.path().join("dbmaster-ribbon");
        std::fs::create_dir(&settings_dir).unwrap();
        std::fs::write(settings_dir.join(".ribbon-fixture"), b"isolated").unwrap();
        for (phase, persisted) in [("fold", false), ("reopen", true)] {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "app::toolbar_handler::instant_search_tests::dbmaster_ribbon_keyboard_fold_persists_across_processes",
                ])
                .env(PHASE, phase)
                .env("OCTA_CONFIG_DIR", &settings_dir)
                .env("OCTA_NO_KEYRING", "1")
                .output()
                .unwrap();
            assert!(
                child.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&child.stdout),
                String::from_utf8_lossy(&child.stderr)
            );
            let raw = std::fs::read_to_string(settings_dir.join("settings.toml")).unwrap();
            let settings: AppSettings = toml::from_str(&raw).unwrap();
            assert_eq!(settings.show_ribbon, persisted, "{phase}");
        }
        return;
    }

    let cfg = AppSettings::config_dir().expect("separate config directory");
    assert_eq!(
        std::fs::read(cfg.join(".ribbon-fixture"))
            .as_deref()
            .unwrap(),
        b"isolated"
    );
    assert_eq!(
        std::env::var(PHASE).as_deref().unwrap(),
        phase.as_deref().unwrap()
    );
    let open = match phase.as_deref().unwrap() {
        "fold" => true,
        "reopen" => false,
        _ => panic!("unexpected test phase"),
    };
    let mut settings = AppSettings::load();
    assert_eq!(
        settings.show_ribbon, open,
        "fresh process reads the stored state"
    );
    settings.language = "de".into();
    let mut app = OctaApp::new(vec![], settings, dbmaster::ui::settings::IconVariant::Rose);
    app.open_new_table_tab(1, 1);
    let ctx = egui::Context::default();
    ctx.enable_accesskit();

    let frame_a11y = |app: &mut OctaApp, events| {
        frame(app, &ctx, 700., events)
            .platform_output
            .accesskit_update
            .unwrap()
    };
    let find = |tree: &TreeUpdate, key: &str, toggled: Option<Toggled>| {
        let label = dbmaster::i18n::t(key);
        tree.nodes
            .iter()
            .find(|(_, node)| {
                node.role() == Role::Button
                    && node.label() == Some(label.as_str())
                    && node.toggled() == toggled
            })
            .unwrap_or_else(|| panic!("missing button {label:?} ({toggled:?})"))
            .0
    };
    let id = |tree: &TreeUpdate, expanded: bool| {
        if expanded {
            find(tree, "ribbon.hide", Some(Toggled::True))
        } else {
            find(tree, "ribbon.show", Some(Toggled::False))
        }
    };
    frame_a11y(&mut app, vec![]);
    let before = frame_a11y(&mut app, vec![]);
    let _compact_search = find(&before, "menu.search", None);
    let button = id(&before, open);
    let focused = frame_a11y(
        &mut app,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: button,
            data: None,
        })],
    );
    assert_eq!(focused.focus, button);
    let key = |pressed| egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    frame_a11y(&mut app, vec![key(true)]);
    let after = frame_a11y(&mut app, vec![key(false)]);
    assert_eq!(app.settings.show_ribbon, !open);
    assert_eq!(
        id(&after, !open),
        button,
        "keyboard focus must not jump to a new button"
    );
    assert_eq!(after.focus, button);
}

#[test]
fn dbmaster_top_bar_tracks_active_workbook_and_sheet() {
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    let ctx = egui::Context::default();
    app.tabs[0].table.source_path = Some("/tmp/Other.csv".into());
    let Some(path) = std::env::var_os("DBMASTER_TEST_WORKBOOK") else {
        return;
    };
    let mut book =
        dbmaster::formats::excel_reader::OpenExcelWorkbook::open(std::path::Path::new(&path))
            .unwrap();
    for sheet in ["Engines", "Impulse"] {
        let mut tab = crate::app::state::TabState::new(dbmaster::data::SearchMode::Plain);
        tab.table = book.read_sheet(sheet).unwrap();
        tab.sheet_name = Some(sheet.into());
        app.tabs.push(tab);
    }
    for (index, title) in [
        (1, "Spielwerkstatt.xlsx · Engines"),
        (2, "Spielwerkstatt.xlsx · Impulse"),
        (0, "Other.csv"),
    ] {
        app.active_tab = index;
        let out = frame(&mut app, &ctx, 1500., vec![]);
        let find = |s: &str| {
            out.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == s => Some(t.visual_bounding_rect()),
                _ => None,
            })
        };
        let brand = find("DBMaster").unwrap();
        let file = find(title).unwrap_or_else(|| panic!("missing {title}"));
        assert!(file.left() > brand.right() && (file.center().y - brand.center().y).abs() < 6.0);
    }
}
