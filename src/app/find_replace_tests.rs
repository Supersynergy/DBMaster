use super::*;
use dbmaster::data::{CellValue, ColumnInfo, DataTable};

fn tab() -> TabState {
    let mut tab = TabState::new(data::SearchMode::Plain);
    let mut t = DataTable::empty();
    t.columns = ["city", "note", "secret"]
        .iter()
        .map(|n| ColumnInfo {
            name: (*n).to_string(),
            data_type: "Utf8".into(),
        })
        .collect();
    let s = |v: &str| CellValue::String(v.into());
    t.rows = vec![
        vec![s("Aachen"), s("near aachen"), s("aachen")],
        vec![s("Bonn"), s("-"), s("aachen")],
        vec![s("aachen"), s("x"), s("x")],
    ];
    tab.table = t;
    tab.filtered_rows = vec![0, 1, 2];
    tab
}

/// The box finds in every column the user sees, whatever the toolbar
/// search's column scope says, in the rows on screen and in display order;
/// a hidden column is left alone, since its change could not be seen.
#[test]
fn the_box_finds_every_visible_column_of_the_rows_on_screen() {
    let mut tab = tab();
    tab.search_scope_col = Some(1);
    tab.hidden_columns.insert(2);
    tab.filtered_rows = vec![2, 0];
    let input = find_box::FindInput {
        query: "AACHEN".into(),
        ..Default::default()
    };
    let cells = box_cells(&tab, &find_box::matcher(&input));
    assert_eq!(cells, vec![(2, 0), (0, 0), (0, 1)]);
}

#[test]
fn related_column_changes_move_the_colour_filter_or_drop_it_when_deleted() {
    use dbmaster::data::{MarkColor, MarkKey};
    let mut tab = tab();
    tab.sync_column_keys();
    tab.table.set_mark(MarkKey::Cell(1, 0), MarkColor::Red);
    tab.colour_filters.insert(0, MarkColor::Red);
    tab.table.move_column(0, 2);
    assert!(tab.sync_column_keys());
    assert_eq!(tab.colour_filters.get(&2), Some(&MarkColor::Red));
    assert!(data::mark_filter::row_passes_colours(
        &tab.table,
        &[],
        &tab.colour_filters,
        1
    ));
    tab.table.delete_column(2);
    assert!(tab.sync_column_keys());
    assert!(tab.colour_filters.is_empty());
}

#[test]
fn incomplete_source_refuses_colour_filter_and_clears_an_existing_one() {
    use dbmaster::data::{MarkColor, MarkKey};
    let mut app = OctaApp::new(
        vec![],
        Default::default(),
        dbmaster::ui::settings::IconVariant::Rose,
    );
    app.tabs[0] = tab();
    app.tabs[0].table.set_mark(MarkKey::Row(0), MarkColor::Red);
    app.tabs[0].table_state.selected_cell = Some((0, 0));
    app.tabs[0].table.total_rows = Some(1000);
    assert_eq!(
        app.selected_cell_colour_filter(),
        Err("facet.colour_full_table")
    );
    app.filter_to_selected_cell_colour();
    assert!(app.tabs[0].colour_filters.is_empty());
    app.tabs[0].table.total_rows = None;
    app.filter_to_selected_cell_colour();
    app.recompute_filter();
    assert_eq!(app.tabs[0].filtered_rows, [0]);

    app.tabs[0].table.total_rows = Some(1000);
    app.recompute_filter();
    assert!(app.tabs[0].colour_filters.is_empty());
    assert_eq!(app.tabs[0].filtered_rows, [0, 1, 2]);
    assert_eq!(
        app.status_message.as_ref().unwrap().0,
        dbmaster::i18n::t("facet.colour_full_table")
    );
}
