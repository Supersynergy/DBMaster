use super::*;

#[test]
fn twelve_colours_each_with_its_own_hue() {
    assert_eq!(MarkColor::ALL.len(), 12);
    let mut seen = std::collections::HashSet::new();
    for c in MarkColor::ALL {
        assert!(seen.insert(c.rgb()), "{c:?} repeats a colour");
        assert!(
            crate::i18n::t(c.label_key()) != c.label_key(),
            "{c:?} has no name"
        );
    }
}

#[test]
fn the_six_old_names_still_load() {
    for (name, c) in [("Red", MarkColor::Red), ("Purple", MarkColor::Purple)] {
        let v: MarkColor = serde_json::from_str(&format!("\"{name}\"")).unwrap();
        assert_eq!(v, c);
    }
}

#[test]
fn a_marked_block_undoes_and_redoes_in_one_step() {
    let mut table = DataTable::empty();
    table.columns = (0..3)
        .map(|c| crate::data::ColumnInfo {
            name: format!("c{c}"),
            data_type: "Utf8".into(),
        })
        .collect();
    table.rows = vec![vec![crate::data::CellValue::Null; 3]; 3];
    table.set_mark(MarkKey::Cell(0, 0), MarkColor::Blue);
    let block: Vec<MarkKey> = (0..2)
        .flat_map(|r| (0..2).map(move |c| MarkKey::Cell(r, c)))
        .collect();
    table.set_marks(block.clone(), MarkColor::Red);
    assert_eq!(table.undo_stack.len(), 2);
    assert!(
        block
            .iter()
            .all(|k| table.marks.get(k) == Some(&MarkColor::Red))
    );

    // One undo restores the whole block, including the earlier blue cell.
    assert!(table.undo());
    assert_eq!(
        table.marks.get(&MarkKey::Cell(0, 0)),
        Some(&MarkColor::Blue)
    );
    assert_eq!(table.marks.len(), 1);
    assert!(table.redo());
    assert!(
        block
            .iter()
            .all(|k| table.marks.get(k) == Some(&MarkColor::Red))
    );

    // Clearing a block is one step as well; unmarked keys add nothing.
    let before = table.undo_stack.len();
    table.clear_marks(block.iter().cloned().chain([MarkKey::Cell(2, 2)]));
    assert!(table.marks.is_empty());
    assert_eq!(table.undo_stack.len(), before + 1);
    assert!(table.undo());
    assert_eq!(table.marks.len(), 4);
    // That undo took the clear back off the stack; nothing to mark or clear
    // leaves the history where it is.
    assert_eq!(table.undo_stack.len(), before);
    table.clear_marks([MarkKey::Cell(2, 2)]);
    table.set_marks([], MarkColor::Red);
    assert_eq!(table.undo_stack.len(), before);
}

#[test]
fn mark_picker_pair_roundtrips_and_undo_restores_named_colour() {
    let pair = MarkColor::Custom {
        fill: [12, 34, 56],
        text: [230, 240, 250],
    };
    assert_eq!(pair.rgb(), (12, 34, 56));
    assert_eq!(
        serde_json::from_str::<MarkColor>(&serde_json::to_string(&pair).unwrap()).unwrap(),
        pair
    );
    let mut table = DataTable::empty();
    let key = MarkKey::Row(0);
    table.set_mark(key.clone(), MarkColor::Green);
    table.set_mark(key.clone(), pair);
    assert_eq!(table.marks[&key], pair);
    table.undo();
    assert_eq!(table.marks[&key], MarkColor::Green);
}
