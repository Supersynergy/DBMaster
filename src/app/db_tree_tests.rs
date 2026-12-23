use super::*;

fn cached_words(
    listings: &HashMap<ConnSchema, DbListState>,
    conn: &str,
    path: &str,
    words: &[&str],
) -> bool {
    let terms = Term::parse(&words.join(" "));
    subtree_matches(listings, conn, path, &terms.iter().collect::<Vec<_>>())
}

#[test]
fn a_table_match_is_found_through_catalog_and_schema() {
    let mut listings = HashMap::new();
    let conn = "c".to_string();
    listings.insert(
        (conn.clone(), String::new()),
        DbListState::Catalogs(vec!["main".into()]),
    );
    listings.insert(
        (conn.clone(), "main".into()),
        DbListState::Schemas(vec!["public".into(), "stage".into()]),
    );
    listings.insert(
        (conn.clone(), join_path(&["main", "public"])),
        DbListState::Tables(vec!["orders".into(), "fact_sales".into()]),
    );
    // "stage" was never opened: nothing is known below it.
    assert!(cached_words(&listings, &conn, "", &["sales"]));
    assert!(cached_words(&listings, &conn, "main", &["sales"]));
    assert!(!cached_words(
        &listings,
        &conn,
        &join_path(&["main", "stage"]),
        &["sales"]
    ));
    assert!(!cached_words(&listings, &conn, "", &["invoices"]));
}

#[test]
fn catalogue_typo_cached_does_not_borrow_a_sibling_match() {
    let conn = "c".to_owned();
    let listings = [
        (
            String::new(),
            DbListState::Schemas(vec!["Finance".into(), "Archiv".into()]),
        ),
        (
            "Finance".into(),
            DbListState::Tables(vec!["Rechnungen".into()]),
        ),
        (
            "Archiv".into(),
            DbListState::Tables(vec!["Zahlungen".into()]),
        ),
    ]
    .into_iter()
    .map(|(p, v)| ((conn.clone(), p), v))
    .collect();
    assert!(cached_words(&listings, &conn, "", &["finacne", "rechunng"]));
    assert!(!cached_words(
        &listings,
        &conn,
        "",
        &["finacne", "zahlugnen"]
    ));
}

#[test]
fn catalogue_context_never_borrows_words_from_another_schema_or_table() {
    let conn = "c".to_owned();
    let listings = [
        (
            String::new(),
            DbListState::Catalogs(vec!["production".into()]),
        ),
        (
            "production".into(),
            DbListState::Schemas(vec!["finance".into(), "archive".into()]),
        ),
        (
            join_path(&["production", "finance"]),
            DbListState::Tables(vec!["open_orders".into(), "receipt".into()]),
        ),
        (
            join_path(&["production", "archive"]),
            DbListState::Tables(vec!["invoice".into()]),
        ),
    ]
    .into_iter()
    .map(|(path, value)| ((conn.clone(), path), value))
    .collect();
    assert!(cached_words(
        &listings,
        &conn,
        "",
        &["orders", "prod", "fin", "open"]
    ));
    assert!(!cached_words(&listings, &conn, "", &["invoice", "fin"]));
    assert!(!cached_words(&listings, &conn, "", &["receipt", "orders"]));
    assert!(cached_words(&listings, &conn, "", &["archive", "prod"]));
}

#[test]
fn catalogue_context_keyboard_focus_filters_cached_paths_and_opens_the_right_hit() {
    keyboard_query("WEST main orders");
}

#[test]
fn catalogue_typo_keyboard_keeps_the_typed_query_and_opens_original_table() {
    keyboard_query("Wset main ordres");
}

fn keyboard_query(typed: &str) {
    use egui::accesskit::{Action, ActionRequest, NodeId, Role, TreeId};
    fn focus(id: NodeId) -> egui::Event {
        egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
        })
    }
    fn enter() -> egui::Event {
        egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let conns = [
        DbConnection::file("w".into(), "West", DbEngine::Sqlite, "w.sqlite", false),
        DbConnection::file("e".into(), "East", DbEngine::Sqlite, "e.sqlite", false),
    ];
    let listings: HashMap<_, _> = ["w", "e"]
        .into_iter()
        .flat_map(|id| {
            [
                (
                    (id.to_owned(), String::new()),
                    DbListState::Schemas(vec!["main".into()]),
                ),
                (
                    (id.to_owned(), "main".into()),
                    DbListState::Tables(vec!["orders".into(), format!("only_{id}")]),
                ),
            ]
        })
        .collect();
    let expanded: HashSet<_> = ["w", "e"]
        .into_iter()
        .flat_map(|id| {
            [
                (id.to_owned(), String::new()),
                (id.to_owned(), "main".into()),
            ]
        })
        .collect();
    let sign_in = HashMap::new();
    let mut query = String::new();
    let mut frame = |events, results: &TreeSearch<DbHit>| {
        let mut action = DbTreeAction::default();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(680., 720.),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                action = render_db_tree(
                    ui,
                    &conns,
                    &[],
                    &listings,
                    &expanded,
                    &sign_in,
                    DbTreeSearch {
                        query: &mut query,
                        results,
                        warning: None,
                    },
                );
            },
        );
        output.textures_delta.clear();
        let text: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) if s.clip_rect.intersects(t.visual_bounding_rect()) => {
                    Some(t.galley.text().to_owned())
                }
                _ => None,
            })
            .collect();
        (
            action,
            output.platform_output.accesskit_update.unwrap(),
            text,
        )
    };
    let idle = TreeSearch::Idle;
    frame(vec![], &idle);
    let (_, tree, _) = frame(vec![], &idle);
    let input = tree
        .nodes
        .iter()
        .find(|(_, node)| node.role() == Role::TextInput)
        .unwrap()
        .0;
    let (_, tree, _) = frame(vec![focus(input)], &idle);
    assert_eq!(tree.focus, input);
    let (_, _, paint) = frame(vec![egui::Event::Text(typed.into())], &idle);
    assert_eq!(
        paint.iter().filter(|s| s.as_str() == "orders").count(),
        1,
        "{paint:?}"
    );
    assert!(!paint.iter().any(|s| s.starts_with("only_")));
    assert!(frame(vec![enter()], &idle).0.search_all);
    let results = TreeSearch::Done {
        hits: vec![DbHit {
            conn_id: "w".into(),
            conn_name: "West".into(),
            catalog: None,
            schema: "main".into(),
            table: "orders".into(),
        }],
        stopped_at: None,
    };
    let (_, tree, _) = frame(vec![], &results);
    let hit = tree
        .nodes
        .iter()
        .find(|(_, n)| {
            n.role() == Role::Button
                && n.label() == Some("orders")
                && n.supports_action(Action::Focus)
        })
        .unwrap()
        .0;
    assert_eq!(frame(vec![focus(hit)], &results).1.focus, hit);
    assert_eq!(
        frame(vec![enter()], &results).0.open,
        Some(("w".into(), None, "main".into(), "orders".into()))
    );
    assert_eq!(query, typed);
}

/// One frame of the Databases tree with `shown` listed and `hidden` in its
/// Hidden section; returns the action and the texts drawn.
fn tree_frame(
    ctx: &egui::Context,
    shown: &[DbConnection],
    hidden: &[(String, String)],
    events: Vec<egui::Event>,
) -> (DbTreeAction, Vec<(String, egui::Rect)>) {
    let raw = egui::RawInput {
        events,
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(500.0, 400.0),
        )),
        ..Default::default()
    };
    let (listings, expanded, sign_in) = (HashMap::new(), HashSet::new(), HashMap::new());
    let results = TreeSearch::default();
    let mut query = String::new();
    let mut action = DbTreeAction::default();
    let mut full = ctx.run_ui(raw, |ui| {
        action = render_db_tree(
            ui,
            shown,
            hidden,
            &listings,
            &expanded,
            &sign_in,
            DbTreeSearch {
                query: &mut query,
                results: &results,
                warning: None,
            },
        );
    });
    full.textures_delta.clear();
    let texts = full
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.visual_bounding_rect())),
            _ => None,
        })
        .collect();
    (action, texts)
}

fn press(pos: egui::Pos2, button: egui::PointerButton) -> Vec<egui::Event> {
    let event = |pressed| egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    vec![egui::Event::PointerMoved(pos), event(true), event(false)]
}

fn drawn_at(texts: &[(String, egui::Rect)], wanted: impl Fn(&str) -> bool) -> Option<egui::Pos2> {
    texts
        .iter()
        .find(|(t, _)| wanted(t))
        .map(|(_, r)| r.center())
}

/// A hidden connection is not listed, the Hidden line counts it, and a
/// right-click on a listed one offers Hide, which names that connection.
#[test]
fn a_hidden_connection_leaves_the_list_and_hide_is_a_right_click() {
    let ctx = egui::Context::default();
    let shown = [DbConnection::file(
        "c1".into(),
        "Warehouse",
        DbEngine::Sqlite,
        "/tmp/w.sqlite",
        false,
    )];
    let hidden = [("db:c2".to_string(), "Old reports".to_string())];
    let (_, texts) = tree_frame(&ctx, &shown, &hidden, Vec::new());
    assert!(
        drawn_at(&texts, |t| t.contains("Old reports")).is_none(),
        "hidden connection listed: {texts:?}"
    );
    let count = dbmaster::i18n::t("sidebar.hidden_count").replace("{n}", "1");
    assert!(drawn_at(&texts, |t| t == count).is_some(), "{texts:?}");

    let row = drawn_at(&texts, |t| t.contains("Warehouse")).expect("listed connection");
    tree_frame(
        &ctx,
        &shown,
        &hidden,
        press(row, egui::PointerButton::Secondary),
    );
    let (_, texts) = tree_frame(&ctx, &shown, &hidden, Vec::new());
    let hide_label = dbmaster::i18n::t("sidebar.hide");
    let hide = drawn_at(&texts, |t| t == hide_label).expect("Hide in the right-click menu");
    let (action, _) = tree_frame(
        &ctx,
        &shown,
        &hidden,
        press(hide, egui::PointerButton::Primary),
    );
    assert_eq!(action.hide.as_deref(), Some("db:c1"));
}
