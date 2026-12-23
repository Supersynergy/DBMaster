use super::*;

#[test]
fn join_calls_a_cloud_tab_what_the_tab_bar_calls_it() {
    // Opened from a bucket: the path is the temp download, the label the object.
    let mut tab = TabState::new(dbmaster::data::SearchMode::Plain);
    tab.table.source_path = Some("/tmp/octa-cloud-a8F3k2.csv".into());
    tab.custom_tab_label = Some("sales_2024.csv".into());
    assert_eq!(tab_label(&tab), tab.title_display());
    assert_eq!(tab_label(&tab), "sales_2024.csv");
}

fn fixture() -> OctaApp {
    use dbmaster::data::{CellValue, ColumnInfo, DataTable};
    use dbmaster::ui::settings::{AppSettings, IconVariant};
    let mut app = OctaApp::new(vec![], AppSettings::default(), IconVariant::Rose);
    let table = |ids: &[i64]| DataTable {
        columns: [
            ColumnInfo {
                name: "Part ID".into(),
                data_type: "Int64".into(),
            },
            ColumnInfo {
                name: "Payload".into(),
                data_type: "Utf8".into(),
            },
        ]
        .into(),
        rows: ids
            .iter()
            .map(|&id| vec![CellValue::Int(id), CellValue::String("not a key".into())])
            .collect(),
        ..DataTable::empty()
    };
    app.tabs[0].table = table(&[1, 1, 9]);
    let mut right = TabState::new(dbmaster::data::SearchMode::Plain);
    right.table = table(&[1, 1, 1, 5]);
    app.tabs.push(right);
    app.join_dialog = Some(app.default_join_state());
    app
}

fn frame(
    app: &mut OctaApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> egui::accesskit::TreeUpdate {
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(660.0, 650.0),
            )),
            events,
            ..Default::default()
        },
        |ui| render_join_dialog(app, ui.ctx()),
    );
    out.textures_delta.clear();
    out.platform_output
        .accesskit_update
        .expect("accessibility tree")
}

fn named(
    app: &mut OctaApp,
    ctx: &egui::Context,
    want: &str,
) -> (egui::accesskit::NodeId, egui::accesskit::Node) {
    let mut result = None;
    for _ in 0..6 {
        let frame = frame(app, ctx, vec![]);
        if let Some(node) = frame
            .nodes
            .into_iter()
            .find(|(_, n)| n.label().or(n.value()) == Some(want))
        {
            result = Some(node);
        }
    }
    result.unwrap_or_else(|| panic!("missing join control {want}"))
}

fn keyboard(app: &mut OctaApp, ctx: &egui::Context, id: egui::accesskit::NodeId) {
    use egui::accesskit::{Action, ActionRequest, TreeId};
    let focused = frame(
        app,
        ctx,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node: id,
            data: None,
        })],
    );
    assert_eq!(focused.focus, id);
    frame(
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

fn wait_count(app: &mut OctaApp, ctx: &egui::Context, count: u128) {
    let want = join_preview::label("join.preview_rows", count);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        let frame = frame(app, ctx, vec![]);
        if frame
            .nodes
            .iter()
            .any(|(_, n)| n.label().or(n.value()) == Some(&want))
        {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("preview never showed {want}");
}

#[test]
fn keyboard_counts_the_join_before_creating_any_result_tab() {
    use dbmaster::i18n::t;
    let mut app = fixture();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    ctx.global_style_mut(|style| style.animation_time = 0.0);
    let (check, button) = named(&mut app, &ctx, &t("join.preview"));
    assert!(!button.is_disabled());
    keyboard(&mut app, &ctx, check);
    wait_count(&mut app, &ctx, 7);
    assert_eq!(app.tabs.len(), 2);
    assert_eq!(app.tabs[0].table.row_count(), 3);
    assert!(app.tabs[0].table.edits.is_empty());
    app.tabs[1].table.rows[0][0] = dbmaster::data::CellValue::Int(8);
    let state = app.join_dialog.take().unwrap();
    assert_eq!(
        apply_join(&mut app, &state).unwrap_err(),
        t("join.preview_stale")
    );
    assert_eq!(app.tabs.len(), 2);
}

#[test]
fn preview_is_disabled_for_partial_sources_and_asof_joins() {
    let mut app = fixture();
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let name = dbmaster::i18n::t("join.preview");
    app.tabs[1].table.total_rows = Some(500);
    assert!(named(&mut app, &ctx, &name).1.is_disabled());
    app.tabs[1].table.total_rows = None;
    app.join_dialog.as_mut().unwrap().join_type = JoinType::AsOf;
    // The unavailable control stays on screen even as the reason changes.
    assert!(Plan::from_draft(&app, app.join_dialog.as_ref().unwrap()).is_err());
}
