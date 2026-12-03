use super::*;

#[test]
fn accent_and_separator_folding_keeps_unicode_and_sorted_distinct_targets() {
    let book = Book::test_groups(&[("Élan & Fils", &["東京商事", " Zoe—42 "])]);
    assert_eq!(
        book.resolve("   e\u{301}LAN---FILS!!!"),
        Decision::Unique(Expansion {
            canonical: "Élan & Fils".into(),
            keys: vec!["zoe 42".into(), "東京商事".into()],
            blocked: 0,
        })
    );
    assert_eq!(
        book.resolve("ZOE + 42"),
        Decision::Unique(Expansion {
            canonical: "Élan & Fils".into(),
            keys: vec!["elan fils".into(), "東京商事".into()],
            blocked: 0,
        })
    );
    assert_eq!(book.resolve("not configured"), Decision::None);
}

#[test]
fn canonical_crossings_and_alias_overlaps_never_expand() {
    let book = Book::test_groups(&[
        ("Polaris", &["North Star", "Shared", "Office Group"]),
        ("Office Group", &["Shared", "Station"]),
    ]);
    assert_eq!(book.resolve("shared"), Decision::Conflict);
    assert_eq!(book.resolve("office-group"), Decision::Conflict);
    assert_eq!(
        book.resolve("Station"),
        Decision::Unique(Expansion {
            canonical: "Office Group".into(),
            keys: vec![],
            blocked: 2,
        })
    );
    assert_eq!(
        book.resolve("Polaris"),
        Decision::Unique(Expansion {
            canonical: "Polaris".into(),
            keys: vec!["north star".into()],
            blocked: 2,
        })
    );
}

#[test]
fn restart_and_stale_preimage_preserve_bytes_and_permissions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILE_NAME);
    let initial = read(&path).unwrap();
    assert!(initial.preimage.is_none());
    let first = Book::test_groups(&[("Evergreen", &["Pine Works"])]);
    write(&path, initial.preimage.as_deref(), first.clone()).unwrap();
    let restart = read(&path).unwrap();
    assert_eq!(restart.book, first);
    let second = Book::test_groups(&[("Evergreen", &["Cedar Works"])]);
    let stored = write(&path, restart.preimage.as_deref(), second.clone()).unwrap();
    assert_eq!(
        write(&path, restart.preimage.as_deref(), first.clone()).err(),
        Some(Failure::Stale)
    );
    assert_eq!(write(&path, None, first).err(), Some(Failure::Stale));
    assert_eq!(fs::read(&path).unwrap(), stored.preimage.unwrap());
    assert_eq!(read(&path).unwrap().book, second);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for file in [&path, &path.with_extension("lock")] {
            assert_eq!(fs::metadata(file).unwrap().permissions().mode() & 0o077, 0);
        }
    }
}

#[test]
fn strict_book_rejects_bad_names_versions_and_oversize_without_overwriting() {
    let make = |name: &str, aliases: Vec<String>| Group {
        canonical: name.into(),
        aliases,
    };
    for name in ["", " —— ", "bad\tname", "a@b.test", "https://example.test"] {
        assert_eq!(
            Book::validated(vec![make(name, vec![])]),
            Err(Failure::Invalid)
        );
    }
    assert_eq!(
        Book::validated(vec![make("Café", vec![]), make("CAFE!", vec![])]),
        Err(Failure::Invalid)
    );
    assert_eq!(
        Book::validated(vec![make(
            "Parent",
            (0..13).map(|i| format!("Branch {i}")).collect()
        )]),
        Err(Failure::Limit)
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILE_NAME);
    let bad = br#"{"version":1,"groups":[],"extra":false}"#;
    fs::write(&path, bad).unwrap();
    let book = Book::test_groups(&[("Evergreen", &["Pine Works"])]);
    assert_eq!(write(&path, None, book).err(), Some(Failure::Invalid));
    assert_eq!(fs::read(&path).unwrap(), bad);
    fs::write(&path, vec![b' '; MAX_BOOK_BYTES + 1]).unwrap();
    assert_eq!(read(&path).err(), Some(Failure::Limit));
}

#[test]
fn editor_delete_requires_explicit_save_and_can_restore_group() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILE_NAME);
    let mut editor = Editor {
        path: Some(path.clone()),
        attempted: true,
        ..Editor::default()
    };
    editor.reload();
    let group = Group {
        canonical: "North".into(),
        aliases: vec!["Polaris".into()],
    };
    editor.save(None, Some(group.clone())).unwrap();
    editor.confirm_delete = true;
    assert_eq!(read(&path).unwrap().book.groups["north"], group);
    editor.save(Some("north"), None).unwrap();
    assert_eq!(read(&path).unwrap().book.resolve("Polaris"), Decision::None);
    assert_eq!(editor.undo_delete, Some(group.clone()));
    editor.save(None, editor.undo_delete.clone()).unwrap();
    assert_eq!(read(&path).unwrap().book.groups["north"], group);
}

#[test]
fn alias_editor_keyboard_saves_group_and_reopens_a_persisted_name() {
    use egui::accesskit::{Action, ActionRequest, TreeId};

    fn frame(
        editor: &mut Editor,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 900.0),
                )),
                events,
                ..Default::default()
            },
            |ui| editor.show(ui.ctx(), false),
        );
        out.textures_delta.clear();
        out
    }

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("aliases.json");
    let mut editor = Editor {
        path: Some(path.clone()),
        attempted: true,
        open: true,
        ..Default::default()
    };
    editor.reload();
    editor.canonical = "Werk Nord".into();
    editor.aliases = "Alter Betrieb".into();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    frame(&mut editor, &ctx, vec![]);
    let active = frame(&mut editor, &ctx, vec![]);
    let tree = active.platform_output.accesskit_update.unwrap();
    let caption = t("lead_alias.save");
    let id = tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(caption.as_str()) && n.supports_action(Action::Focus))
        .expect("focusable save button")
        .0;
    let focused = frame(
        &mut editor,
        &ctx,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
        })],
    );
    assert_eq!(focused.platform_output.accesskit_update.unwrap().focus, id);
    for pressed in [true, false] {
        frame(
            &mut editor,
            &ctx,
            vec![egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }
    let disk = read(&path).expect("saved group");
    let Decision::Unique(expansion) = disk.book.resolve("Alter Betrieb") else {
        panic!("saved alias could not be resolved");
    };
    assert_eq!(expansion.canonical, "Werk Nord");
}
