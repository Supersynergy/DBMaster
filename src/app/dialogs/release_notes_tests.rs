use super::should_show;

#[test]
fn a_fresh_install_sees_its_notes() {
    assert!(should_show(true, "", "0.17.1"));
}

#[test]
fn an_acknowledged_version_stays_silent() {
    assert!(!should_show(true, "0.17.1", "0.17.1"));
}

#[test]
fn the_next_release_opens_the_window_again() {
    assert!(should_show(true, "0.17.1", "0.17.2"));
}

#[test]
fn the_setting_wins_over_everything() {
    assert!(!should_show(false, "", "0.17.1"));
}

#[test]
fn a_dev_build_stays_silent() {
    assert!(!should_show(true, "", "0.0.0-dev"));
}

#[test]
fn release_notes_show_the_current_build_and_no_inherited_branding() {
    use crate::product::{notes_revision, version_label};
    assert!(super::notes_for("de").contains("Startseite"));
    assert!(super::notes_for("en").contains("start screen"));
    for notes in [super::notes_for("de"), super::notes_for("en")] {
        assert!(!notes.to_lowercase().contains("dbviewy"));
        assert!(!notes.to_lowercase().contains("octa"));
        assert!(!notes.contains("0.22.1"));
    }
    assert!(should_show(true, "0.22.2-dbviewy.1", notes_revision()));
    assert!(!should_show(true, notes_revision(), notes_revision()));
    let mut app = crate::app::state::OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.pending_release_notes = true;
    let ctx = eframe::egui::Context::default();
    dbmaster::ui::theme::apply_theme(
        &ctx,
        app.settings.default_theme,
        dbmaster::ui::theme::FontSettings {
            size: app.settings.font_size,
            body: app.settings.body_font,
            custom_path: Some(app.settings.custom_font_path.as_str()),
        },
    );

    let mut texts = Vec::new();
    for _ in 0..3 {
        let mut out = ctx.run_ui(
            eframe::egui::RawInput {
                screen_rect: Some(eframe::egui::Rect::from_min_size(
                    eframe::egui::Pos2::ZERO,
                    eframe::egui::vec2(1000.0, 800.0),
                )),
                ..Default::default()
            },
            |_ui| super::render_release_notes_dialog(&mut app, &ctx),
        );
        texts = out
            .shapes
            .iter()
            .filter_map(|s| {
                if let eframe::egui::Shape::Text(t) = &s.shape {
                    Some(t.galley.text().to_owned())
                } else {
                    None
                }
            })
            .collect();
        out.textures_delta.clear();
    }
    assert!(
        texts
            .iter()
            .any(|t| t.contains("DBMaster") && t.contains(&version_label())),
        "painted: {texts:?}"
    );
}

#[test]
fn queued_database_and_its_table_picker_take_precedence_over_release_notes() {
    use eframe::egui;
    use dbmaster::ui::settings::IconVariant;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("two-tables.sqlite");
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TABLE contacts (email TEXT); CREATE TABLE firms (name TEXT);")
        .unwrap();
    let before = std::fs::read(&path).unwrap();
    let mut app = crate::app::state::OctaApp::new(vec![], Default::default(), IconVariant::Rose);
    app.pending_release_notes = true;
    let last_seen = app.settings.last_release_notes_version.clone();
    app.pending_open_queue.push_back(path.clone());

    let ctx = egui::Context::default();
    dbmaster::ui::theme::apply_theme(
        &ctx,
        app.settings.default_theme,
        dbmaster::ui::theme::FontSettings {
            size: app.settings.font_size,
            body: app.settings.body_font,
            custom_path: Some(app.settings.custom_font_path.as_str()),
        },
    );
    let front_frame = |app: &mut crate::app::state::OctaApp, events: Vec<egui::Event>| {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 800.0),
                )),
                events,
                ..Default::default()
            },
            |_ui| {
                super::super::table_picker::render_table_picker(app, &ctx);
                super::render_release_notes_dialog(app, &ctx);
            },
        );
        out.textures_delta.clear();
        out.shapes.iter().any(|s| {
            matches!(&s.shape, egui::Shape::Text(t)
                if t.galley.text().contains(&crate::product::version_label()))
        })
    };
    for _ in 0..3 {
        assert!(
            !front_frame(&mut app, vec![]),
            "notes covered the opening queue"
        );
    }
    app.drain_pending_open_queue();
    assert_eq!(app.pending_table_picker.as_ref().unwrap().tables.len(), 2);
    for _ in 0..3 {
        assert!(
            !front_frame(&mut app, vec![]),
            "notes covered the table picker"
        );
    }
    assert!(app.pending_release_notes);
    assert_eq!(app.settings.last_release_notes_version, last_seen);
    front_frame(
        &mut app,
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(app.pending_table_picker.is_none());
    assert!((0..3).any(|_| front_frame(&mut app, vec![])));
    assert_eq!(app.settings.last_release_notes_version, last_seen);
    assert_eq!(std::fs::read(path).unwrap(), before);
}

/// The button in the footer closes the window, as the `x` does.
#[test]
fn the_close_button_closes_the_notes() {
    use eframe::egui;
    let ctx = egui::Context::default();
    let mut app = crate::app::state::OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    dbmaster::ui::theme::apply_theme(
        &ctx,
        app.settings.default_theme,
        dbmaster::ui::theme::FontSettings {
            size: app.settings.font_size,
            body: app.settings.body_font,
            custom_path: Some(app.settings.custom_font_path.as_str()),
        },
    );
    let mut time = 0.0;
    let mut frame = |app: &mut crate::app::state::OctaApp, events: Vec<egui::Event>| {
        time += 0.1;
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1400.0, 875.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            },
            |_ui| super::render_release_notes_dialog(app, &ctx),
        );
        out.textures_delta.clear();
        let close = dbmaster::i18n::t("common.close");
        out.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text() == close => {
                Some(egui::Rect::from_min_size(t.pos, t.galley.size()).center())
            }
            _ => None,
        })
    };
    app.pending_release_notes = true;
    for _ in 0..3 {
        frame(&mut app, vec![]);
    }
    let at = frame(&mut app, vec![]).expect("a close button");
    frame(&mut app, vec![egui::Event::PointerMoved(at)]);
    for pressed in [true, false] {
        frame(
            &mut app,
            vec![egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }
    assert!(!app.pending_release_notes, "Close at {at:?} did nothing");
}
