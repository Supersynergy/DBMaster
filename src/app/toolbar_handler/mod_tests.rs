use dbmaster::data::{CellValue, ColumnInfo, DataTable, ViewMode};
use dbmaster::i18n::t;

use crate::app::state::OctaApp;

fn table(format: &str, columns: &[(&str, &str)], rows: Vec<Vec<CellValue>>) -> DataTable {
    DataTable {
        format_name: Some(format.to_string()),
        columns: columns
            .iter()
            .map(|(name, data_type)| ColumnInfo {
                name: (*name).into(),
                data_type: (*data_type).into(),
            })
            .collect(),
        rows,
        ..DataTable::empty()
    }
}

/// One frame of the toolbar: every text painted, with where it is.
fn step(
    app: &mut OctaApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> Vec<(String, egui::Rect)> {
    fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Text(t) => {
                out.push((t.galley.text().to_owned(), t.visual_bounding_rect()))
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1400.0, 900.0),
        )),
        events,
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| app.render_toolbar(ui));
    output.textures_delta.clear();
    let mut texts = Vec::new();
    output
        .shapes
        .iter()
        .for_each(|c| walk(&c.shape, &mut texts));
    texts
}

fn click_on(app: &mut OctaApp, ctx: &egui::Context, text: &str, texts: &[(String, egui::Rect)]) {
    let at = texts
        .iter()
        .find(|(t, _)| t == text)
        .map(|(_, r)| r.center())
        .unwrap_or_else(|| panic!("{text:?} not drawn in {texts:?}"));
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    step(app, ctx, vec![egui::Event::PointerMoved(at)]);
    step(app, ctx, vec![button(true)]);
    step(app, ctx, vec![button(false)]);
}

/// Open the View menu and click Map, as a person does, then say whether the
/// tab went there. A greyed entry takes no click.
fn view_map_reaches_the_map(table: DataTable) -> bool {
    let mut app = OctaApp::new(
        vec![],
        dbmaster::ui::settings::AppSettings::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.tabs[0].table = table;
    let ctx = egui::Context::default();
    let mut texts = Vec::new();
    for _ in 0..3 {
        texts = step(&mut app, &ctx, vec![]);
    }
    click_on(&mut app, &ctx, &t("menu.view"), &texts);
    for _ in 0..2 {
        texts = step(&mut app, &ctx, vec![]);
    }
    click_on(&mut app, &ctx, &t("view_menu.map"), &texts);
    app.tabs[0].view_mode == ViewMode::Map
}

fn text(s: &str) -> CellValue {
    CellValue::String(s.into())
}

#[test]
fn ribbon_uses_displayed_row_numbers_and_saves_a_formula_at_the_selected_cell() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("ribbon.csv");
    std::fs::write(&file, "qty,price\n2,10\n3,20\n").unwrap();
    let mut app = OctaApp::new(
        vec![],
        dbmaster::ui::settings::AppSettings::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.settings.show_ribbon = true;
    app.load_file(file.clone());
    let tab = &mut app.tabs[app.active_tab];
    tab.table.row_offset = 100;
    tab.filtered_rows = vec![0, 1];
    tab.table_state.selected_cell = Some((0, 0));
    let ctx = egui::Context::default();
    let key = |key, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };

    let texts = step(&mut app, &ctx, vec![]);
    click_on(&mut app, &ctx, "A101", &texts);
    step(
        &mut app,
        &ctx,
        vec![
            key(egui::Key::A, egui::Modifiers::COMMAND),
            egui::Event::Paste("B102".into()),
        ],
    );
    let texts = step(
        &mut app,
        &ctx,
        vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
    );
    assert_eq!(
        app.tabs[app.active_tab].table_state.selected_cell,
        Some((1, 1))
    );

    let texts = if texts.iter().any(|(s, _)| s == "20") {
        texts
    } else {
        step(&mut app, &ctx, vec![])
    };
    click_on(&mut app, &ctx, "20", &texts);
    step(
        &mut app,
        &ctx,
        vec![
            key(egui::Key::A, egui::Modifiers::COMMAND),
            egui::Event::Paste("=B2*2".into()),
        ],
    );
    step(
        &mut app,
        &ctx,
        vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
    );
    assert_eq!(
        app.tabs[app.active_tab].table.get(1, 1),
        Some(&CellValue::Int(40))
    );
    assert_eq!(
        app.tabs[app.active_tab].table.get(0, 1),
        Some(&CellValue::Int(10))
    );
    // Row offset models a loaded page. The fixture itself is a complete file.
    app.tabs[app.active_tab].table.row_offset = 0;
    app.save_tab(app.active_tab);
    let mut reopened = OctaApp::new(
        vec![],
        dbmaster::ui::settings::AppSettings::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    reopened.load_file(file);
    assert_eq!(
        reopened.tabs[reopened.active_tab].table.get(1, 1),
        Some(&CellValue::Int(40))
    );
}

/// The user's report: a file naming countries left View > Map greyed, while F4
/// reached the map. The menu asked "is this GeoJSON?" and the tab knew better.
#[test]
fn view_map_opens_for_a_table_of_countries() {
    let rows = ["Germany", "France", "Spain", "Japan"]
        .map(|c| vec![text(c), CellValue::Int(1)])
        .to_vec();
    let countries = table("CSV", &[("country", "Utf8"), ("n", "Int64")], rows);
    assert!(view_map_reaches_the_map(countries));
}

#[test]
fn view_map_opens_for_a_table_of_coordinates() {
    let rows = vec![
        vec![CellValue::Float(52.5), CellValue::Float(13.4)],
        vec![CellValue::Float(48.8), CellValue::Float(2.3)],
    ];
    let points = table("CSV", &[("lat", "Float64"), ("lon", "Float64")], rows);
    assert!(view_map_reaches_the_map(points));
}

#[test]
fn view_map_opens_for_a_shapefile_and_a_geojson_file() {
    let rows = vec![vec![text("POINT(1 2)")]];
    let columns = [("__geometry", "Utf8")];
    assert!(view_map_reaches_the_map(table(
        "Shapefile",
        &columns,
        rows.clone()
    )));
    assert!(view_map_reaches_the_map(table("GeoJSON", &columns, rows)));
}

#[test]
fn view_map_stays_greyed_for_a_table_with_nothing_to_plot() {
    let rows = vec![vec![text("apple")], vec![text("pear")], vec![text("plum")]];
    let fruit = table("CSV", &[("fruit", "Utf8")], rows);
    assert!(!view_map_reaches_the_map(fruit));
}

#[test]
fn search_menu_selects_blanks_without_changing_a_readonly_source() {
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.readonly_mode = true;
    app.tabs[0].table = table(
        "CSV",
        &[("ID", "Utf8"), ("Note", "Utf8")],
        vec![
            vec![text("001"), CellValue::Null],
            vec![text("002"), text("ok")],
            vec![text("003"), text("")],
        ],
    );
    app.recompute_filter();
    let ctx = egui::Context::default();
    let mut texts = vec![];
    for _ in 0..3 {
        texts = step(&mut app, &ctx, vec![]);
    }
    click_on(&mut app, &ctx, &t("menu.search"), &texts);
    for _ in 0..2 {
        texts = step(&mut app, &ctx, vec![]);
    }
    click_on(&mut app, &ctx, &t("search_menu.select_blanks"), &texts);
    assert_eq!(
        app.tabs[0].table_state.selected_cells,
        [(0, 1), (2, 1)].into()
    );
    assert!(app.tabs[0].table.edits.is_empty());
    assert_eq!(
        app.status_message.as_ref().unwrap().0,
        t("search_menu.select_blanks_done").replace("{count}", "2")
    );
}
