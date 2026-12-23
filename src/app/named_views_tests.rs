use super::*;
use dbmaster::data::{MarkKey, UndoAction};
use dbmaster::formats::{FormatReader, csv_reader::CsvReader};

#[test]
fn named_views_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("cases.csv");
    let path = dir.path().join("named-views.json");
    let csv = b"priority,case,note\n1,Alpha,A\n3,Beta,B\n2,Gamma,C\n4,Delta,D\n";
    std::fs::write(&source, csv).unwrap();
    let open = || {
        let mut app = OctaApp::new(
            vec![],
            Default::default(),
            dbmaster::ui::settings::AppSettings::default().icon_variant,
        );
        let tab = &mut app.tabs[0];
        tab.table = CsvReader.read_file(&source).unwrap();
        app
    };
    {
        let mut app = open();
        let tab = &mut app.tabs[0];
        for (row, colour) in [
            MarkColor::Red,
            MarkColor::Red,
            MarkColor::Blue,
            MarkColor::Blue,
        ]
        .into_iter()
        .enumerate()
        {
            tab.table.set_mark(MarkKey::Cell(row, 1), colour);
        }
        app.sort_tab_rows(0, &[(0, false)]);
        assert!(matches!(
            app.tabs[0].table.undo_stack.last(),
            Some(UndoAction::ReorderRows { .. })
        ));
        app.record_sort(0, false);
        app.tabs[0].colour_filters.insert(1, MarkColor::Red);
        app.tabs[0].hidden_columns.insert(2);
        save_view(&path, &app.tabs[0], "Urgent", false).unwrap();
        app.sort_tab_rows(0, &[(0, true)]);
        app.record_sort(0, true);
        app.tabs[0].colour_filters.insert(1, MarkColor::Blue);
        app.tabs[0].hidden_columns = [0].into();
        save_view(&path, &app.tabs[0], "Review", false).unwrap();
        assert!(save_view(&path, &app.tabs[0], "Urgent", false).is_err());
    }
    let mut app = open();
    assert!(app.tabs[0].table.marks.is_empty());
    let before = app.tabs[0].table.rows.clone();
    let undo_len = app.tabs[0].table.undo_stack.len();
    let saved = read_views(&path).unwrap();
    assert_eq!(saved.len(), 2);
    for (name, colour, hidden, rows) in [
        ("Urgent", MarkColor::Red, 2, [1, 0]),
        ("Review", MarkColor::Blue, 0, [2, 3]),
    ] {
        let view = saved.iter().find(|v| v.name == name).unwrap();
        view.apply(&mut app.tabs[0]).unwrap();
        app.recompute_filter();
        assert_eq!(app.tabs[0].filtered_rows, rows);
        assert_eq!(app.tabs[0].colour_filters.get(&1), Some(&colour));
        assert_eq!(app.tabs[0].hidden_columns, [hidden].into());
    }
    let tab = &mut app.tabs[0];
    assert!(tab.table.marks.is_empty());
    assert_eq!(tab.table.rows, before);
    assert_eq!(tab.table.undo_stack.len(), undo_len);
    assert_eq!(std::fs::read(&source).unwrap(), csv.as_slice());
    tab.table.columns[1].name = "changed".into();
    assert!(saved[0].apply(tab).is_err());
    assert_eq!(tab.colour_filters.get(&1), Some(&MarkColor::Blue));
}
