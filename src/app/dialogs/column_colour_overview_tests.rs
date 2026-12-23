use super::*;
use dbmaster::data::{CellValue, ColumnInfo, MarkKey};
use dbmaster::ui::settings::{AppSettings, IconVariant};
use egui::accesskit::{Action, ActionRequest, Node, NodeId, TreeId, TreeUpdate};

fn rows(values: &[(&str, &str)]) -> DataTable {
    DataTable {
        columns: ["Status", "Note"]
            .map(|name| ColumnInfo {
                name: name.into(),
                data_type: "Utf8".into(),
            })
            .into(),
        rows: values
            .iter()
            .map(|(a, b)| {
                vec![
                    CellValue::String((*a).into()),
                    CellValue::String((*b).into()),
                ]
            })
            .collect(),
        ..DataTable::empty()
    }
}

fn rule(colour: MarkColor) -> CondRule {
    CondRule {
        column: Some(0),
        whole_row: true,
        value: "Open".into(),
        color: colour,
        ..CondRule::default()
    }
}

#[test]
fn effective_fill_counts_partition_the_view_and_keep_manual_priority() {
    let mut table = rows(&[
        ("Open", "first"),
        ("Open", "second"),
        ("Paid", "row mark"),
        ("Paid", "plain"),
        ("Open", "filtered out"),
    ]);
    table.marks.insert(MarkKey::Cell(0, 0), MarkColor::Blue);
    table.marks.insert(MarkKey::Row(0), MarkColor::Yellow);
    table.marks.insert(MarkKey::Row(2), MarkColor::Green);
    table.marks.insert(MarkKey::Column(1), MarkColor::Indigo);
    table.marks.insert(MarkKey::Cell(4, 0), MarkColor::Pink);
    let rules = [rule(MarkColor::Red), rule(MarkColor::Orange)];

    let view = [3, 2, 0, 1];
    let a = Scan::default().advance(&table, &rules, &view, 0).unwrap();
    let b = Scan::default().advance(&table, &rules, &view, 1).unwrap();
    for (idx, &c) in MarkColor::ALL.iter().enumerate() {
        assert_eq!(
            idx,
            MarkColor::ALL.iter().filter(|&&other| other < c).count(),
            "bucket order"
        );
        assert_eq!(
            a.fills.get(&c).copied().unwrap_or_default(),
            usize::from(matches!(
                c,
                MarkColor::Green | MarkColor::Blue | MarkColor::Red
            ))
        );
        assert_eq!(
            b.fills.get(&c).copied().unwrap_or_default(),
            match c {
                MarkColor::Yellow | MarkColor::Green => 1,
                MarkColor::Indigo => 2,
                _ => 0,
            }
        );
    }
    assert_eq!(a.uncoloured, 1);
    assert_eq!(b.uncoloured, 0);
}

#[test]
fn a_large_formatted_view_is_bounded_and_counts_each_row_once() {
    let n = ROWS_PER_FRAME * 9 + 3;
    let table = rows(
        &(0..n)
            .map(|i| (if i % 2 == 0 { "Open" } else { "Paid" }, ""))
            .collect::<Vec<_>>(),
    );
    let view = (0..n).collect::<Vec<_>>();
    let rules = [rule(MarkColor::Red)];
    let mut scan = Scan::default();
    let mut frames = 0;
    let counted = loop {
        let before = scan.scanned;
        let result = scan.advance(&table, &rules, &view, 0);
        assert!((1..=ROWS_PER_FRAME).contains(&(scan.scanned - before)));
        frames += 1;
        if let Some(result) = result {
            assert_eq!(scan.scanned, n);
            break result;
        }
        assert!(scan.scanned < n);
    };
    assert!(frames >= n.div_ceil(ROWS_PER_FRAME));
    assert_eq!(counted.fills[&MarkColor::Red], n.div_ceil(2));
    assert_eq!(counted.uncoloured, n / 2);
    assert_eq!(scan.advance(&table, &rules, &view, 0), Some(counted));
    assert_eq!(scan.scanned, n);
    let no_fill = Scan::default().advance(&table, &[], &view, 0).unwrap();
    assert_eq!(no_fill.uncoloured, n);
}

fn fixture() -> OctaApp {
    let mut app = OctaApp::new(vec![], AppSettings::default(), IconVariant::Rose);
    let tab = &mut app.tabs[0];
    tab.table = rows(&[
        ("Open", "keep"),
        ("Open", "keep"),
        ("Paid", "keep"),
        ("Open", "skip"),
        ("Open", "keep"),
    ]);
    tab.table
        .marks
        .insert(MarkKey::Cell(1, 0), MarkColor::Green);
    tab.table.hide_rows([4]);
    tab.conditional_format_rules = vec![rule(MarkColor::Red)];
    tab.search_text = "keep".into();
    tab.search_scope_col = Some(1);
    tab.column_filters.insert(1, ["keep".into()].into());
    app.recompute_filter();
    assert_eq!(app.tabs[0].filtered_rows, [0, 1, 2]);
    app.open_column_filter_dialog(Some(0));
    app
}

fn step(app: &mut OctaApp, ctx: &egui::Context, events: Vec<egui::Event>) -> TreeUpdate {
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(540.0, 620.0),
            )),
            events,
            ..Default::default()
        },
        |ui| super::super::render_column_filter_dialog(app, ui.ctx()),
    );
    out.textures_delta.clear();
    // The main loop processes the updated filters in the grid after dialogs.
    if app.tabs[0].filter_dirty {
        app.recompute_filter();
    }
    out.platform_output
        .accesskit_update
        .expect("accessibility tree")
}

fn named(app: &mut OctaApp, ctx: &egui::Context, name: &str) -> (NodeId, Node) {
    let mut last = None;
    for _ in 0..5 {
        let update = step(app, ctx, vec![]);
        if let Some(node) = update
            .nodes
            .into_iter()
            .find(|(_, n)| n.label().or(n.value()) == Some(name))
        {
            last = Some(node);
        }
    }
    last.unwrap_or_else(|| panic!("missing named control {name}"))
}

fn activate(app: &mut OctaApp, ctx: &egui::Context, id: NodeId) {
    let out = step(
        app,
        ctx,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
        })],
    );
    assert_eq!(out.focus, id);
    step(
        app,
        ctx,
        vec![egui::Event::Key {
            key: egui::Key::Space,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
}

#[test]
fn keyboard_counts_filters_and_clears_without_touching_the_value_draft() {
    let mut app = fixture();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    ctx.global_style_mut(|style| style.animation_time = 0.0);
    let (open, control) = named(&mut app, &ctx, &t("facet.colour_overview"));
    assert!(!control.is_disabled());
    let initial_value_filters = app.tabs[0].column_filters.clone();
    app.tabs[0].column_filter_draft_allowed = ["Paid".into()].into();
    let draft = app.tabs[0].column_filter_draft_allowed.clone();
    activate(&mut app, &ctx, open);
    assert_eq!(app.tabs[0].column_colour_overview.column, Some(0));

    // AccessKit sends a delta; the first completed frame contains all buckets.
    let out = step(&mut app, &ctx, vec![]);
    let (back, _) = out
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(&t("facet.colours_back")))
        .unwrap();
    assert_eq!(out.focus, *back);
    let red = bucket_label(&MarkColor::Red.label_t(), 1);
    let green = bucket_label(&MarkColor::Green.label_t(), 1);
    for name in [&red, &green, &bucket_label(&t("facet.uncoloured"), 1)] {
        assert!(
            out.nodes
                .iter()
                .any(|(_, n)| n.label().or(n.value()) == Some(name)),
            "{name}"
        );
    }
    let (red, _) = out
        .nodes
        .into_iter()
        .find(|(_, n)| n.label() == Some(&red))
        .unwrap();
    activate(&mut app, &ctx, red);
    assert_eq!(app.tabs[0].filtered_rows, [0]);
    let (clear, control) = named(&mut app, &ctx, &t("facet.clear"));
    assert!(!control.is_disabled());
    activate(&mut app, &ctx, clear);
    assert_eq!(app.tabs[0].filtered_rows, [0, 1, 2]);
    assert_eq!(app.tabs[0].column_filters, initial_value_filters);
    assert!(app.tabs[0].colour_filters.is_empty());

    // An edit is live even when no colour filter is currently active.
    step(&mut app, &ctx, vec![]);
    app.tabs[0].table_state.selected_cell = Some((0, 0));
    app.mark_selection_default(MarkColor::Blue);
    let blue = bucket_label(&MarkColor::Blue.label_t(), 1);
    let _ = named(&mut app, &ctx, &blue);

    let (back, _) = named(&mut app, &ctx, &t("facet.colours_back"));
    activate(&mut app, &ctx, back);
    assert_eq!(step(&mut app, &ctx, vec![]).focus, open);
    assert_eq!(app.tabs[0].column_filter_draft_allowed, draft);
    assert_eq!(app.tabs[0].search_text, "keep");
    assert!(app.tabs[0].table.edits.is_empty());
}

#[test]
fn a_partial_source_keeps_the_colour_overview_control_visible_but_disabled() {
    let mut app = fixture();
    app.tabs[0].table.total_rows = Some(50);
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let (_, control) = named(&mut app, &ctx, &t("facet.colour_overview"));
    assert!(control.is_disabled());
    assert!(app.tabs[0].column_colour_overview.scan.is_none());
}
