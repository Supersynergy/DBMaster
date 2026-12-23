//! Unit tests for [`mod`](mod). Split out of the source file; included
//! back via `#[path]` so it stays an inner `tests` module with access to the
//! parent module's private items.

use super::*;

/// The original (pre-freeze) drag-target arithmetic, kept verbatim as the
/// no-regression oracle for `drag_target_at_x` with `frozen_cols == 0`.
fn original_drag_target(rel_x: f32, col_widths: &[f32], scroll_x: f32) -> usize {
    let pointer_x = rel_x + scroll_x;
    let mut acc = 0.0f32;
    let mut target = col_widths.len().saturating_sub(1);
    for (i, &cw) in col_widths.iter().enumerate() {
        if pointer_x < acc + cw / 2.0 {
            target = i;
            break;
        }
        acc += cw;
        target = i;
    }
    target
}

#[test]
fn drag_target_matches_original_when_nothing_is_frozen() {
    let widths = [100.0, 80.0, 120.0, 60.0];
    for scroll_x in [0.0, 50.0, 173.0] {
        for rel_x in [-20.0, 0.0, 10.0, 99.0, 150.0, 250.0, 400.0, 1000.0] {
            assert_eq!(
                drag_target_at_x(rel_x, &widths, &HashSet::new(), 0, 0.0, scroll_x),
                original_drag_target(rel_x, &widths, scroll_x),
                "rel_x={rel_x} scroll_x={scroll_x}"
            );
        }
    }
}

#[test]
fn drag_target_resolves_frozen_band_positions_ignoring_scroll() {
    // Two frozen columns of 100 + 80 px; scrolled hard to the right.
    let widths = [100.0, 80.0, 120.0, 60.0];
    let frozen_width = 180.0;
    let scroll = 500.0;
    // Inside the frozen band the scroll offset is irrelevant.
    assert_eq!(
        drag_target_at_x(10.0, &widths, &HashSet::new(), 2, frozen_width, scroll),
        0
    );
    assert_eq!(
        drag_target_at_x(120.0, &widths, &HashSet::new(), 2, frozen_width, scroll),
        1
    );
    // Just right of the band: content coordinate = rel - band + scroll.
    // rel_x 190 -> content 510 -> past both scrolled columns' midpoints.
    assert_eq!(
        drag_target_at_x(190.0, &widths, &HashSet::new(), 2, frozen_width, scroll),
        3
    );
    // With no scroll, just right of the band is the first scrolled column.
    assert_eq!(
        drag_target_at_x(190.0, &widths, &HashSet::new(), 2, frozen_width, 0.0),
        2
    );
}

#[test]
fn frozen_band_width_keeps_individual_restore_controls() {
    let widths = vec![100.0, 80.0, 120.0];
    let mut hidden = HashSet::new();
    assert_eq!(frozen_band_width(&widths, &hidden, 0), 0.0);
    assert_eq!(frozen_band_width(&widths, &hidden, 2), 180.0);
    assert_eq!(frozen_band_width(&widths, &hidden, 99), 300.0);
    hidden.insert(1);
    assert_eq!(
        frozen_band_width(&widths, &hidden, 2),
        100.0 + FOLDED_COL_WIDTH
    );
}

#[test]
fn scroll_col_into_view_is_unchanged_with_no_frozen_band() {
    let mut state = TableViewState {
        col_widths: vec![100.0, 100.0, 100.0, 100.0],
        row_number_width: 60.0,
        ..Default::default()
    };
    // Viewport fits two columns beside the gutter; bring column 3 in.
    scroll_col_into_view(&mut state, 3, 260.0, 1000.0, 0, 0.0, &HashSet::new());
    // col 3 right edge = 400; window = 260 - 60 = 200 -> scroll_x = 200.
    assert_eq!(state.scroll_x, 200.0);
    // Scrolling back to column 0 returns to the origin.
    scroll_col_into_view(&mut state, 0, 260.0, 1000.0, 0, 0.0, &HashSet::new());
    assert_eq!(state.scroll_x, 0.0);
}

#[test]
fn scroll_col_into_view_accounts_for_the_frozen_band() {
    let mut state = TableViewState {
        col_widths: vec![100.0, 100.0, 100.0, 100.0],
        row_number_width: 60.0,
        ..Default::default()
    };
    // One frozen column: the scrollable window shrinks by its width and
    // offsets are measured from the first scrolled column.
    scroll_col_into_view(&mut state, 3, 360.0, 1000.0, 1, 100.0, &HashSet::new());
    // cols 1..3 left = 200, right = 300; window = 360 - 60 - 100 = 200
    // -> scroll_x = 300 - 200 = 100.
    assert_eq!(state.scroll_x, 100.0);
    // A frozen column never changes the scroll.
    scroll_col_into_view(&mut state, 0, 360.0, 1000.0, 1, 100.0, &HashSet::new());
    assert_eq!(state.scroll_x, 100.0);
}

/// The virtual scrollbar has to address the whole file, not the loaded page:
/// the thumb reaches both ends, and a drag across the full travel spans every
/// row. Without that, a 2,000-row window over 100M rows can only be walked.
#[test]
fn virtual_thumb_spans_the_whole_file() {
    let track = 600.0;
    let rows = 100_000_000usize;
    let visible = 40.0;

    let top = virtual_thumb(0.0, rows, visible, track);
    assert_eq!(top.offset, 0.0, "row 0 parks the thumb at the top");
    assert!(top.height >= 24.0, "thumb stays grabbable: {}", top.height);
    assert!(top.travel > 0.0);

    // The drag handler inverts this geometry with `max_row / travel` rows per
    // pixel. Dragging the thumb its full travel must therefore land on the last
    // reachable row - that is what "the bar addresses the file" means.
    let rows_per_pixel = top.max_row / top.travel;
    let landed = (0.0 + top.travel * rows_per_pixel).min(top.max_row);
    assert!(
        landed as usize >= rows - visible as usize - 1,
        "a full drag reached only row {landed} of {rows}"
    );

    // And the inversion round-trips: a thumb painted for row R, read back
    // through the same rows-per-pixel, is row R again.
    for row in [1_000.0f32, 25_000_000.0, 99_000_000.0] {
        let g = virtual_thumb(row, rows, visible, track);
        let back = g.offset * (g.max_row / g.travel);
        assert!(
            (back - row).abs() < row * 0.001 + 1.0,
            "row {row} painted at {} reads back as {back}",
            g.offset
        );
    }

    let bottom = virtual_thumb(top.max_row, rows, visible, track);
    assert!(
        (bottom.offset - bottom.travel).abs() < 0.5,
        "the last row parks the thumb at the bottom: {} vs {}",
        bottom.offset,
        bottom.travel
    );

    // Halfway down the file is halfway down the track.
    let mid = virtual_thumb(rows as f32 / 2.0, rows, visible, track);
    assert!((mid.offset - mid.travel / 2.0).abs() < 1.0);
}

/// A table shorter than the viewport must not produce a thumb taller than the
/// track or a negative travel, which would invert the drag.
#[test]
fn virtual_thumb_survives_a_tiny_file() {
    let t = virtual_thumb(0.0, 3, 40.0, 600.0);
    assert!(t.height <= 600.0);
    assert!(t.travel >= 0.0);
    assert!(t.max_row >= 1.0, "never divide by zero");
}

#[test]
fn split_sizes_keep_every_band_usable() {
    use super::split::split_sizes;

    // Half and half, minus the divider.
    assert_eq!(split_sizes(606.0, 2, &[]), vec![300.0, 300.0]);

    // A divider dragged to the very top still leaves a usable band there.
    assert_eq!(split_sizes(606.0, 2, &[0.0]), vec![80.0, 520.0]);
    // And to the very bottom.
    assert_eq!(split_sizes(606.0, 2, &[1.0]), vec![520.0, 80.0]);

    // A panel too short for two bands splits evenly rather than reporting a
    // negative height (400x300 window, deep zoom, both side panels open).
    assert_eq!(split_sizes(106.0, 2, &[0.9]), vec![50.0, 50.0]);

    // Six even bands, dividers included.
    let six = split_sizes(1000.0, 6, &[]);
    assert_eq!(six.len(), 6);
    assert!(
        six.iter().all(|s| (s - 970.0 / 6.0).abs() < 0.001),
        "{six:?}"
    );
    assert!((six.iter().sum::<f32>() - 970.0).abs() < 0.01, "{six:?}");

    // One divider shoved past its neighbours cannot squeeze the bands behind
    // it, nor the ones still ahead of it.
    let squeezed = split_sizes(1000.0, 4, &[0.0, 0.0, 0.0]);
    assert!(
        squeezed.iter().all(|s| *s >= 80.0),
        "no band collapses: {squeezed:?}"
    );
    assert!(
        (squeezed.iter().sum::<f32>() - 982.0).abs() < 0.01,
        "{squeezed:?}"
    );

    // Six bands in a short panel: even shares, never negative.
    let tight = split_sizes(300.0, 6, &[]);
    assert!(tight.iter().all(|s| *s > 0.0), "{tight:?}");
    assert_eq!(tight.len(), 6);
}

/// The count moves inside 2..=MAX and nowhere else, and turning the split off
/// and on again keeps the count the user chose.
#[test]
fn the_pane_count_stays_inside_its_range() {
    let mut state = TableViewState::default();
    assert!(!state.is_split());
    assert_eq!(state.split_panes(), 1);
    // Nothing to add to while the view is whole.
    assert!(!state.add_split_pane());

    state.set_split(true, false);
    assert!(state.is_split());
    assert_eq!(state.split_panes(), 2);
    // Two is the floor: below it the split is simply off, which is a
    // different action.
    assert!(!state.remove_split_pane());

    while state.add_split_pane() {}
    assert_eq!(state.split_panes(), super::MAX_SPLIT_PANES);
    assert!(!state.add_split_pane(), "the cap holds");

    // Flipping orientation keeps the bands: four stacked becomes four beside.
    state.set_split(true, true);
    assert_eq!(state.split_panes(), super::MAX_SPLIT_PANES);
    assert!(state.split_side_by_side);

    state.set_split(false, true);
    assert!(!state.is_split());
}

/// The regression this replaces: two bands that shared an axis showed the same
/// cells along it, so half the split was wasted. Every pane owns both offsets.
#[test]
fn every_pane_keeps_its_own_two_offsets() {
    let mut state = TableViewState::default();
    state.set_split(true, false);
    state.add_split_pane();
    assert_eq!(
        state.pane_scroll.len(),
        2,
        "one slot per pane after the first"
    );

    // Pane 0 reads the plain fields; the others are swapped in around their
    // own draw call, which is what `split::draw_table_split` does.
    state.scroll_x = 11.0;
    state.scroll_y = 22.0;
    state.pane_scroll[0] = (33.0, 44.0);
    state.pane_scroll[1] = (55.0, 66.0);

    for pane in 1..3 {
        super::split::swap_pane_scroll(&mut state, pane);
        let seen = (state.scroll_x, state.scroll_y);
        super::split::swap_pane_scroll(&mut state, pane);
        assert_eq!(
            seen,
            (11.0 + pane as f32 * 22.0, 22.0 + pane as f32 * 22.0),
            "pane {pane} draws with its own offsets, both axes"
        );
    }
    assert_eq!(
        (state.scroll_x, state.scroll_y),
        (11.0, 22.0),
        "and hands them back"
    );
    assert_eq!(state.pane_scroll, vec![(33.0, 44.0), (55.0, 66.0)]);
}

/// Dropping a pane must not leave a stale offset behind for a band that is no
/// longer drawn, nor a divider position the new count cannot use.
#[test]
fn changing_the_count_resizes_the_per_pane_state() {
    let mut state = TableViewState::default();
    state.set_split(true, false);
    state.add_split_pane();
    state.add_split_pane();
    assert_eq!(state.split_panes(), 4);
    assert_eq!(state.pane_scroll.len(), 3);

    state.remove_split_pane();
    assert_eq!(state.split_panes(), 3);
    assert_eq!(state.pane_scroll.len(), 2);
    assert!(
        state.split_fractions.is_empty(),
        "a changed count re-spaces the dividers evenly"
    );
}

/// A table tall and wide enough that every pane has somewhere to scroll.
fn scrollable_table() -> DataTable {
    let mut t = DataTable::empty();
    t.columns = (0..12)
        .map(|c| crate::data::ColumnInfo {
            name: format!("col{c}"),
            data_type: "Utf8".into(),
        })
        .collect();
    t.rows = (0..400)
        .map(|r| {
            (0..12)
                .map(|c| crate::data::CellValue::String(format!("r{r}c{c}")))
                .collect()
        })
        .collect();
    t
}

/// A text field holds the keyboard, so a key press leaves the table alone. A
/// command picked in Find a command was asked for by name and still moves it.
#[test]
fn a_focused_text_field_holds_back_a_key_but_not_a_picked_command() {
    use crate::ui::shortcuts::{ShortcutAction, begin_frame, queue_command};
    let ctx = egui::Context::default();
    let mut table = scrollable_table();
    let last = table.rows.len() - 1;
    let mut state = TableViewState::default();
    run_frame(&ctx, &mut table, &mut state, vec![])
        .textures_delta
        .clear();
    state.selected_cell = Some((0, 0));

    let field = egui::Id::new("a_text_field");
    egui::text_edit::TextEditState::default().store(&ctx, field);

    ctx.memory_mut(|m| m.request_focus(field));
    let key = egui::Event::Key {
        key: egui::Key::ArrowDown,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
    };
    run_frame(&ctx, &mut table, &mut state, vec![key])
        .textures_delta
        .clear();
    assert_eq!(state.selected_cell, Some((0, 0)), "the key is the field's");

    ctx.memory_mut(|m| m.request_focus(field));
    queue_command(ShortcutAction::JumpLastRow);
    begin_frame();
    run_frame(&ctx, &mut table, &mut state, vec![])
        .textures_delta
        .clear();
    begin_frame();
    assert_eq!(state.selected_cell, Some((last, 0)));
}

/// One headless frame of the split view with the given events. Returns the
/// per-pane vertical offsets afterwards, pane 0 first.
fn split_frame(
    ctx: &egui::Context,
    table: &mut DataTable,
    state: &mut TableViewState,
    events: Vec<egui::Event>,
) -> Vec<f32> {
    run_frame(ctx, table, state, events);
    std::iter::once(state.scroll_y)
        .chain(state.pane_scroll.iter().map(|(_, y)| *y))
        .collect()
}

/// One headless frame of the table with the given events, returning egui's
/// output so a test can read the cursor it asked the platform for.
fn run_frame(
    ctx: &egui::Context,
    table: &mut DataTable,
    state: &mut TableViewState,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    run_frame_searching(ctx, table, state, events, None)
}

/// The cells a highlight search found, the current one and what found them.
type Search<'a> = (
    &'a HashSet<(usize, usize)>,
    Option<(usize, usize)>,
    &'a crate::data::search::RowMatcher,
);

/// [`run_frame`] with a highlight search's matches.
fn run_frame_searching(
    ctx: &egui::Context,
    table: &mut DataTable,
    state: &mut TableViewState,
    events: Vec<egui::Event>,
    search: Option<Search<'_>>,
) -> egui::FullOutput {
    run_frame_at(ctx, table, state, events, search, 13.0)
}

fn run_frame_at(
    ctx: &egui::Context,
    table: &mut DataTable,
    state: &mut TableViewState,
    events: Vec<egui::Event>,
    search: Option<Search<'_>>,
    font_size: f32,
) -> egui::FullOutput {
    frame_with_font(
        ctx,
        table,
        state,
        events,
        search,
        font_size,
        |ui, table, state, cx| {
            super::split::draw_table_split(ui, table, state, cx);
        },
    )
}

fn frame_with(
    ctx: &egui::Context,
    table: &mut DataTable,
    state: &mut TableViewState,
    events: Vec<egui::Event>,
    search: Option<Search<'_>>,
    render: impl FnMut(&mut egui::Ui, &mut DataTable, &mut TableViewState, TableCtx<'_>),
) -> egui::FullOutput {
    frame_with_font(ctx, table, state, events, search, 13.0, render)
}

fn frame_with_font(
    ctx: &egui::Context,
    table: &mut DataTable,
    state: &mut TableViewState,
    events: Vec<egui::Event>,
    search: Option<Search<'_>>,
    font_size: f32,
    mut render: impl FnMut(&mut egui::Ui, &mut DataTable, &mut TableViewState, TableCtx<'_>),
) -> egui::FullOutput {
    let filtered: Vec<usize> = (0..table.rows.len()).collect();
    let shortcuts = crate::ui::shortcuts::Shortcuts::default();
    let empty_cols: HashSet<usize> = HashSet::new();
    let empty_filters: std::collections::HashMap<usize, HashSet<String>> =
        std::collections::HashMap::new();
    let empty_cells: HashSet<(usize, usize)> = HashSet::new();
    let formats = std::collections::HashMap::new();
    let input = egui::RawInput {
        events,
        screen_rect: Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(900.0, 900.0),
        )),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        let cx = TableCtx {
            source_sort: None,
            theme_mode: ThemeMode::Dark,
            filtered_rows: &filtered,
            show_row_numbers: true,
            show_sequential_numbers: false,
            alternating_row_colors: false,
            negative_numbers_red: false,
            highlight_edits: false,
            font_size,
            cell_line_breaks: false,
            show_invisibles: false,
            shape_detail: Default::default(),
            clickable_links: false,
            image_thumbs: None,
            binary_display_mode: crate::data::BinaryDisplayMode::default(),
            welcome_logo_texture: None,
            shortcuts: &shortcuts,
            readonly: false,
            cell_history_unavailable: None,
            folder_compare_labels: None,
            header_row_unavailable: None,
            hide_rows_unavailable: None,
            rows_behind_unavailable: &|_, _, _| None,
            column_filters: &empty_filters,
            hidden_columns: &empty_cols,
            thousands_separators: false,
            separator_style: crate::data::num_format::SeparatorStyle::default(),
            column_number_formats: &formats,
            search_matches: search.map_or(&empty_cells, |s| s.0),
            current_match: search.and_then(|s| s.1),
            search_matcher: search.map(|s| s.2),
            conditional_format_rules: &[],
            validation_violations: &empty_cells,
            outlier_cells: &empty_cells,
            handles_input: true,
            takes_wheel: true,
        };
        render(ui, table, state, cx);
    });
    out.textures_delta.clear();
    out
}

fn painted_row(output: &egui::FullOutput, row: usize) -> bool {
    let prefix = format!("r{row}");
    output.shapes.iter().any(|item| match &item.shape {
        egui::Shape::Text(text) => text.galley.text().starts_with(&prefix),
        _ => false,
    })
}

#[test]
fn zoom_keeps_the_same_visible_row_and_fraction() {
    let mut table = scrollable_table();
    let ctx = egui::Context::default();
    let mut state = TableViewState::default();
    run_frame_at(&ctx, &mut table, &mut state, vec![], None, 13.0);
    state.set_scroll_y(137.0 * 26.0 + 8.0);
    state.set_scroll_x(117.0);
    for font in [13.0, 26.0, 16.25, 13.0] {
        let output = run_frame_at(&ctx, &mut table, &mut state, vec![], None, font);
        let row_height = 2.0 * font;
        let expected = row_height * (137.0 + 8.0 / 26.0);
        assert!((state.scroll_y - expected).abs() < 0.002);
        assert_eq!(state.scroll_x, 117.0);
        assert!(painted_row(&output, 137), "row 137 missing at {font}");
    }
}

#[test]
fn zoom_keeps_both_split_panes_when_the_later_pane_measures_earlier_rows() {
    let mut table = scrollable_table();
    for (row, cells) in table.rows.iter_mut().enumerate() {
        if row % 3 == 0 {
            cells[0] =
                crate::data::CellValue::String(format!("r{row}c0\nReceipt checked\nLooks good"));
        }
    }
    let ctx = egui::Context::default();
    let mut state = TableViewState::default();
    state.set_split(true, false);
    let render = |state: &mut TableViewState, table: &mut DataTable, font| {
        frame_with_font(
            &ctx,
            table,
            state,
            vec![],
            None,
            font,
            |ui, table, state, mut cx| {
                cx.cell_line_breaks = true;
                draw_table_split(ui, table, state, cx);
            },
        );
    };
    render(&mut state, &mut table, 13.0);
    state.scroll_y = state.row_y_offsets[177] + 7.0;
    state.pane_scroll[0].1 = state.row_y_offsets[42] + 7.0;
    render(&mut state, &mut table, 13.0);
    let positions = |state: &TableViewState| {
        let y = [state.scroll_y, state.pane_scroll[0].1];
        y.map(|y| {
            let row = state.row_y_offsets.partition_point(|p| *p <= y) - 1;
            let top = state.row_y_offsets[row];
            let height = state.row_y_offsets[row + 1] - top;
            (row, (y - top) / height)
        })
    };
    let before = positions(&state);
    assert_eq!(before.map(|(row, _)| row), [177, 42]);
    for font in [19.5, 26.0, 13.0] {
        state.invalidate_row_heights(); // the app does this before drawing
        for _ in 0..2 {
            render(&mut state, &mut table, font);
            for ((row, fraction), (old_row, old_fraction)) in
                positions(&state).into_iter().zip(before)
            {
                assert_eq!(row, old_row, "font {font}");
                assert!(
                    (fraction - old_fraction).abs() < 0.002,
                    "row {row} at font {font}"
                );
            }
        }
    }
}

#[test]
fn explicit_navigation_still_wins_when_the_grid_zooms() {
    let mut table = scrollable_table();
    let ctx = egui::Context::default();
    let mut state = TableViewState::default();
    run_frame_at(&ctx, &mut table, &mut state, vec![], None, 13.0);
    state.set_scroll_y(100.0 * 26.0);
    state.scroll_to_row(300);
    let output = run_frame_at(&ctx, &mut table, &mut state, vec![], None, 26.0);
    assert!(painted_row(&output, 300));
    assert!(!painted_row(&output, 100));
}

#[test]
fn passive_grid_keeps_the_bottom_edge_in_view_when_zooming_out() {
    let mut table = scrollable_table();
    let ctx = egui::Context::default();
    let mut state = TableViewState::default();
    run_frame_at(&ctx, &mut table, &mut state, vec![], None, 26.0);
    state.scroll_y = f32::MAX;
    run_frame_at(&ctx, &mut table, &mut state, vec![], None, 26.0);
    let out = frame_with_font(
        &ctx,
        &mut table,
        &mut state,
        vec![],
        None,
        13.0,
        |ui, table, state, mut cx| {
            cx.takes_wheel = false;
            cx.handles_input = false;
            draw_table(ui, table, state, cx);
        },
    );
    assert!(painted_row(&out, 399));
    assert!(
        state.scroll_y <= 400.0 * 26.0 - 750.0,
        "bottom has empty space below it"
    );
}

/// One wheel notch downwards, optionally with Alt held.
///
/// Two events, because that is what a real backend sends: egui tracks the held
/// modifiers across frames from `ModifiersChanged` (a wheel event's own
/// `modifiers` field does not update them), and the split view reads the held
/// ones so the smoothed tail of a scroll stays in step with its start.
fn wheel(alt: bool) -> Vec<egui::Event> {
    let modifiers = egui::Modifiers {
        alt,
        ..Default::default()
    };
    vec![
        egui::Event::ModifiersChanged(modifiers),
        egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -120.0),
            phase: egui::TouchPhase::Move,
            modifiers,
        },
    ]
}

/// The wheel belongs to the band the pointer is over, and to that band alone.
#[test]
fn the_wheel_scrolls_only_the_band_under_the_pointer() {
    let ctx = egui::Context::default();
    let mut table = scrollable_table();
    let mut state = TableViewState::default();
    state.set_split(true, false);
    state.add_split_pane();

    // Lay the panes out once, then park the pointer in the middle band. With
    // 900 pixels and three bands, band 1 spans roughly y=300..600.
    split_frame(&ctx, &mut table, &mut state, vec![]);
    split_frame(
        &ctx,
        &mut table,
        &mut state,
        vec![egui::Event::PointerMoved(egui::pos2(400.0, 450.0))],
    );
    let before = split_frame(&ctx, &mut table, &mut state, vec![]);
    let after = split_frame(&ctx, &mut table, &mut state, wheel(false));

    assert!(
        after[1] > before[1],
        "the band under the pointer scrolls: {before:?} -> {after:?}"
    );
    assert_eq!(after[0], before[0], "the band above stays put: {after:?}");
    assert_eq!(after[2], before[2], "the band below stays put: {after:?}");
}

/// Alt is the "move them together" modifier: every band takes the same notch.
#[test]
fn alt_and_the_wheel_scroll_every_band() {
    let ctx = egui::Context::default();
    let mut table = scrollable_table();
    let mut state = TableViewState::default();
    state.set_split(true, false);
    state.add_split_pane();

    split_frame(&ctx, &mut table, &mut state, vec![]);
    split_frame(
        &ctx,
        &mut table,
        &mut state,
        vec![egui::Event::PointerMoved(egui::pos2(400.0, 450.0))],
    );
    let before = split_frame(&ctx, &mut table, &mut state, vec![]);
    let after = split_frame(&ctx, &mut table, &mut state, wheel(true));

    for pane in 0..3 {
        assert!(
            after[pane] > before[pane],
            "band {pane} moves with Alt held: {before:?} -> {after:?}"
        );
    }
}

/// The reported bug: every pane's scrollbar was one widget, because egui gives
/// each `allocate_ui` child the same id. Grabbing any thumb dragged every band
/// at once and only the last one drawn could be aimed. Each pane is now salted
/// by index, so a thumb belongs to its own band.
#[test]
fn dragging_one_bands_scrollbar_leaves_the_others_alone() {
    let ctx = egui::Context::default();
    let mut table = scrollable_table();
    let mut state = TableViewState::default();
    state.set_split(true, false);
    state.add_split_pane();

    // 900 pixels, three bands, two 6-pixel dividers: band 1 starts at 302.
    // Its scrollbar sits at the right edge, thumb at the top while unscrolled.
    let thumb = egui::pos2(894.0, 320.0);
    let press = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };

    split_frame(&ctx, &mut table, &mut state, vec![]);
    let before = split_frame(
        &ctx,
        &mut table,
        &mut state,
        vec![egui::Event::PointerMoved(thumb), press(thumb, true)],
    );
    let dragged = egui::pos2(894.0, 400.0);
    let after = split_frame(
        &ctx,
        &mut table,
        &mut state,
        vec![egui::Event::PointerMoved(dragged)],
    );
    split_frame(&ctx, &mut table, &mut state, vec![press(dragged, false)]);

    assert!(
        after[1] > before[1],
        "the grabbed band scrolls: {before:?} -> {after:?}"
    );
    assert_eq!(after[0], before[0], "the band above stays put: {after:?}");
    assert_eq!(after[2], before[2], "the band below stays put: {after:?}");
}

/// A cell legend explains one value in one column. Both halves of the lookup
/// matter: a column with no legend explains nothing, and a value that happens
/// to match a *different* column's legend must not pick it up. The quality
/// report has a `column_name` column, so a table whose column is literally
/// named `gaps` is not a contrived case.
#[test]
fn a_cell_legend_only_answers_for_its_own_column() {
    let state = TableViewState {
        cell_tooltips: vec![
            std::collections::HashMap::new(),
            [(
                "gaps".to_string(),
                "Time that should have rows.".to_string(),
            )]
            .into_iter()
            .collect(),
        ],
        ..Default::default()
    };

    let mut table = DataTable::empty();
    table.columns = vec![
        crate::data::ColumnInfo {
            name: "column_name".into(),
            data_type: "Utf8".into(),
        },
        crate::data::ColumnInfo {
            name: "calendar_verdict".into(),
            data_type: "Utf8".into(),
        },
    ];
    table.rows = vec![vec![
        crate::data::CellValue::String("gaps".into()),
        crate::data::CellValue::String("gaps".into()),
    ]];

    // Same text, two columns: only the one carrying the legend answers.
    assert_eq!(rows::cell_tooltip(&state, &table, 0, 0), None);
    assert_eq!(
        rows::cell_tooltip(&state, &table, 0, 1).as_deref(),
        Some("Time that should have rows.")
    );
}

/// An ordinary table carries no legend at all, and the lookup has to stay out
/// of the way rather than panic on the missing column entry.
#[test]
fn a_table_without_a_legend_has_no_cell_tooltips() {
    let state = TableViewState::default();
    let mut table = DataTable::empty();
    table.columns = vec![crate::data::ColumnInfo {
        name: "city".into(),
        data_type: "Utf8".into(),
    }];
    table.rows = vec![vec![crate::data::CellValue::String("gaps".into())]];

    assert_eq!(rows::cell_tooltip(&state, &table, 0, 0), None);
    // Out of range on both axes, which is what a stale index looks like.
    assert_eq!(rows::cell_tooltip(&state, &table, 9, 9), None);
}

/// Build the prefix sums headlessly with wrapping off, which is the mode the
/// row-resize feature has to work in: nothing is measured, so every row is
/// exactly the base height unless the user dragged one.
fn offsets_with(overrides: &[(usize, f32)], rows: usize, base: f32) -> Vec<f32> {
    let ctx = egui::Context::default();
    let mut table = DataTable::empty();
    table.columns = vec![crate::data::ColumnInfo {
        name: "c".into(),
        data_type: "Utf8".into(),
    }];
    table.rows = (0..rows)
        .map(|r| vec![crate::data::CellValue::String(format!("r{r}"))])
        .collect();
    let mut state = TableViewState {
        col_widths: vec![100.0],
        ..Default::default()
    };
    for &(row, h) in overrides {
        state.row_heights.insert(row, h);
    }
    state.invalidate_row_heights();
    let filtered: Vec<usize> = (0..rows).collect();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(400.0, 400.0),
        )),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        ensure_row_y_offsets(
            ui,
            &mut state,
            &table,
            &filtered,
            RowHeightOpts {
                font_size: 13.0,
                base_row_height: base,
                binary_display_mode: BinaryDisplayMode::Hex,
                wrap: false,
                image_thumb_px: 0,
            },
            400.0,
        );
    });
    out.textures_delta.clear();
    state.row_y_offsets
}

/// A height the user dragged wins; every other row keeps the base height, and
/// the last entry is the height of the whole table.
#[test]
fn dragged_row_heights_feed_the_offsets_table() {
    let offsets = offsets_with(&[(1, 60.0), (3, 10.0)], 5, 20.0);

    assert_eq!(offsets.len(), 6, "one entry per row plus the closing total");
    // 20, 60, 20, 10, 20
    assert_eq!(offsets, vec![0.0, 20.0, 80.0, 100.0, 110.0, 130.0]);
}

/// With no overrides and wrapping off the table is uniform, so the prefix sums
/// have to agree with the plain `rows * height` the fast path uses.
#[test]
fn unresized_rows_all_get_the_base_height() {
    let offsets = offsets_with(&[], 4, 22.0);

    assert_eq!(offsets, vec![0.0, 22.0, 44.0, 66.0, 88.0]);
}

/// The scroll position is turned back into a row by binary search, and it has
/// to land on the row that actually covers the offset even when the rows in
/// front of it are all different heights.
#[test]
fn row_at_offset_handles_mixed_heights() {
    // Rows of 20, 60, 20, 10, 20 -> boundaries at 0, 20, 80, 100, 110, 130.
    let offsets = offsets_with(&[(1, 60.0), (3, 10.0)], 5, 20.0);

    assert_eq!(row_at_offset(&offsets, 0.0), 0);
    assert_eq!(row_at_offset(&offsets, 19.9), 0);
    assert_eq!(
        row_at_offset(&offsets, 20.0),
        1,
        "exactly on a seam is the row below"
    );
    assert_eq!(
        row_at_offset(&offsets, 79.0),
        1,
        "the tall row spans 20..80"
    );
    assert_eq!(row_at_offset(&offsets, 80.0), 2);
    assert_eq!(
        row_at_offset(&offsets, 105.0),
        3,
        "the short row spans 100..110"
    );
    assert_eq!(row_at_offset(&offsets, 129.0), 4);
}

/// Press on a row's bottom seam in the gutter, drag down, release. The seam
/// is a thin strip that the row-number cell (registered after it) overlaps on
/// both halves, so the test drives real pointer events through egui's hit
/// test rather than calling the height code directly.
fn drag_row_seam(
    rows_below_header: usize,
    dy: f32,
    batched: bool,
) -> (TableViewState, egui::CursorIcon) {
    let ctx = egui::Context::default();
    let mut table = scrollable_table();
    let mut state = TableViewState::default();
    let base = base_row_height(13.0);
    let seam_y = HEADER_HEIGHT + 1.0 + base * (rows_below_header as f32 + 1.0);
    let seam = egui::pos2(10.0, seam_y);
    let press = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    run_frame(&ctx, &mut table, &mut state, vec![]);
    let hover = run_frame(
        &ctx,
        &mut table,
        &mut state,
        vec![egui::Event::PointerMoved(seam)],
    );
    let cursor = hover.platform_output.cursor_icon;
    let target = egui::pos2(seam.x, seam.y + dy);
    // A fast mouse delivers the press and the first move inside one frame,
    // with the pointer already past the seam band when egui looks.
    let mut press_frame = vec![press(seam, true)];
    if batched {
        press_frame.push(egui::Event::PointerMoved(egui::pos2(seam.x, seam.y + 8.0)));
    }
    run_frame(&ctx, &mut table, &mut state, press_frame);
    run_frame(
        &ctx,
        &mut table,
        &mut state,
        vec![egui::Event::PointerMoved(target)],
    );
    run_frame(
        &ctx,
        &mut table,
        &mut state,
        vec![egui::Event::PointerMoved(target)],
    );
    run_frame(&ctx, &mut table, &mut state, vec![press(target, false)]);
    (state, cursor)
}

#[test]
fn dragging_a_row_seam_resizes_that_row_only() {
    let base = base_row_height(13.0);
    for row in [0usize, 1, 2, 5] {
        let (state, cursor) = drag_row_seam(row, 30.0, false);
        let got = state.row_heights.get(&row).copied();
        assert!(
            got.is_some_and(|h| (h - (base + 30.0)).abs() < 1.0),
            "row {row}: height {got:?}, expected ~{}; all heights {:?}",
            base + 30.0,
            state.row_heights
        );
        assert_eq!(
            state.row_heights.len(),
            1,
            "row {row}: only that row changed"
        );
        assert_eq!(
            cursor,
            egui::CursorIcon::ResizeVertical,
            "row {row}: hovering the seam shows the resize cursor"
        );
    }
}

#[test]
fn a_press_and_move_batched_into_one_frame_still_starts_the_drag() {
    let base = base_row_height(13.0);
    let (state, _) = drag_row_seam(2, 30.0, true);
    let got = state.row_heights.get(&2).copied();
    assert!(
        got.is_some_and(|h| (h - (base + 30.0)).abs() < 1.0),
        "height {got:?}, expected ~{}",
        base + 30.0
    );
}

/// The seam adopts a drag on the press frame, which must not eat the click
/// side of its own double-click, nor the row-number click beside it.
#[test]
fn seam_double_click_and_row_number_click_survive_the_drag_adoption() {
    let ctx = egui::Context::default();
    let mut table = scrollable_table();
    let mut state = TableViewState::default();
    let base = base_row_height(13.0);
    state.row_heights.insert(2, base + 40.0);
    let seam = egui::pos2(10.0, HEADER_HEIGHT + 1.0 + base * 3.0 + 40.0);
    let press = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    run_frame(
        &ctx,
        &mut table,
        &mut state,
        vec![egui::Event::PointerMoved(seam)],
    );
    for _ in 0..2 {
        run_frame(&ctx, &mut table, &mut state, vec![press(seam, true)]);
        run_frame(&ctx, &mut table, &mut state, vec![press(seam, false)]);
    }
    assert!(
        !state.row_heights.contains_key(&2),
        "double-click drops the hand-set height: {:?}",
        state.row_heights
    );

    let row_number = egui::pos2(10.0, HEADER_HEIGHT + 1.0 + base * 1.5);
    run_frame(
        &ctx,
        &mut table,
        &mut state,
        vec![egui::Event::PointerMoved(row_number)],
    );
    run_frame(&ctx, &mut table, &mut state, vec![press(row_number, true)]);
    run_frame(&ctx, &mut table, &mut state, vec![press(row_number, false)]);
    assert!(
        state.selected_rows.contains(&1),
        "row 1 selected: {:?}",
        state.selected_rows
    );
}

// --- facet popup -----------------------------------------------------

/// The popup lists the most common values and says how many it left out.
/// It computes nothing itself: the rows come from `value_frequency`, the
/// same engine behind the Value frequency tab, so the two can never report
/// different counts for the same column.
#[test]
fn facet_rows_come_from_value_frequency_capped_at_the_top_n() {
    use crate::data::value_frequency::{BinningMode, compute_value_frequency};
    use crate::data::{CellValue, ColumnInfo, DataTable};

    let mut t = DataTable::empty();
    t.columns = vec![ColumnInfo {
        name: "city".into(),
        data_type: "Utf8".into(),
    }];
    t.rows = (0..120)
        .map(|i| vec![CellValue::String(format!("city{}", i % 60))])
        .collect();

    let vf = compute_value_frequency(&t, 0, Some(FACET_POPUP_TOP_N), BinningMode::None)
        .expect("column exists");
    assert_eq!(vf.rows.len(), FACET_POPUP_TOP_N, "popup shows the top N");
    assert_eq!(vf.unique_count, 60, "but reports the true distinct count");
    assert_eq!(
        facet_hidden_count(&vf),
        10,
        "and says how many are not shown"
    );
}

/// A column with fewer distinct values than the cap hides nothing, so the
/// popup must not offer a search box for values that are all on screen.
#[test]
fn a_short_column_hides_nothing() {
    use crate::data::value_frequency::{BinningMode, compute_value_frequency};
    use crate::data::{CellValue, ColumnInfo, DataTable};

    let mut t = DataTable::empty();
    t.columns = vec![ColumnInfo {
        name: "flag".into(),
        data_type: "Utf8".into(),
    }];
    t.rows = (0..40)
        .map(|i| {
            vec![CellValue::String(
                if i % 2 == 0 { "yes" } else { "no" }.into(),
            )]
        })
        .collect();

    let vf = compute_value_frequency(&t, 0, Some(FACET_POPUP_TOP_N), BinningMode::None)
        .expect("column exists");
    assert_eq!(vf.rows.len(), 2);
    assert_eq!(facet_hidden_count(&vf), 0, "nothing was left out");
}

/// Applying every value is the same as no filter at all. Writing an
/// all-inclusive allow-set instead would leave the column looking filtered
/// (chip, header dot) while hiding nothing, so the popup reports it as a
/// clear.
#[test]
fn selecting_every_value_is_a_clear_not_a_filter() {
    let all: std::collections::HashSet<String> =
        ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
    let result = facet_result(1, all, 3);
    assert!(result.cleared, "every value ticked means no filter");

    let some: std::collections::HashSet<String> =
        ["a", "b"].iter().map(|s| s.to_string()).collect();
    let result = facet_result(1, some.clone(), 3);
    assert!(!result.cleared);
    assert_eq!(result.allowed, some);
}

/// The popup lists only the top N, so on a high-cardinality column ticking
/// every row on screen is a real filter, not a clear. Measuring against the
/// listed rows instead of the column's distinct count silently threw the
/// filter away in exactly the case the popup exists for.
#[test]
fn ticking_every_listed_value_still_filters_a_wider_column() {
    let ticked: std::collections::HashSet<String> =
        (0..FACET_POPUP_TOP_N).map(|i| format!("v{i}")).collect();
    let result = facet_result(1, ticked.clone(), 900);
    assert!(!result.cleared, "50 of 900 values is a filter");
    assert_eq!(result.allowed, ticked);
}

/// Ticking nothing is also a clear rather than a filter that hides every
/// row: an empty allow-set would leave the user staring at an empty table
/// with no obvious way back.
#[test]
fn selecting_nothing_is_a_clear_too() {
    let result = facet_result(1, std::collections::HashSet::new(), 3);
    assert!(
        result.cleared,
        "an empty selection clears instead of hiding everything"
    );
}

#[test]
fn an_external_popup_asks_until_the_app_answers() {
    let mut state = TableViewState {
        facet_search: " ap".into(),
        ..Default::default()
    };
    assert_eq!(
        facet_values_needed(&state, 2),
        None,
        "the popup counts by itself"
    );
    state.facet_external = true;
    // Trimmed: "ap" and " ap" are one query.
    assert_eq!(facet_values_needed(&state, 2), Some((2, "ap".to_string())));
    state.facet_cache_key = Some((2, "ap".to_string()));
    assert_eq!(facet_values_needed(&state, 2), None, "answered");
    assert_eq!(
        facet_values_needed(&state, 3),
        Some((3, "ap".to_string())),
        "another column"
    );
    // Shapes come from the loaded rows: only the unsearched list is wanted.
    state.facet_shapes_mode = true;
    assert_eq!(facet_values_needed(&state, 2), Some((2, String::new())));
}

#[test]
fn a_read_only_tab_keeps_every_way_of_reading_and_no_edit() {
    let edits = TableInteraction {
        col_drag_move: Some((0, 1)),
        ctx_insert_row: true,
        ctx_delete_row: true,
        ctx_insert_column: true,
        ctx_delete_columns: vec![0, 2],
        ctx_move_row_up: true,
        ctx_move_row_down: true,
        ctx_move_col_left: true,
        ctx_move_col_right: true,
        ctx_cut: true,
        ctx_paste: true,
        paste_text: Some("x".into()),
        rename_column: Some((0, "x".into())),
        change_col_type: Some((vec![0], crate::data::retype::TargetType::ALL[0])),
        ctx_use_header_rows: Some((0, 0)),
        sort_rows_asc_by: Some(1),
        ctx_copy: true,
        ctx_hide_column: Some(2),
        set_mark: Some((vec![MarkKey::Column(0)], MarkColor::Red)),
        ..Default::default()
    }
    .without_edits();
    assert!(edits.col_drag_move.is_none());
    assert!(!edits.ctx_insert_row && !edits.ctx_delete_row && !edits.ctx_insert_column);
    assert!(edits.ctx_delete_columns.is_empty());
    assert!(!edits.ctx_move_row_up && !edits.ctx_move_row_down);
    assert!(!edits.ctx_move_col_left && !edits.ctx_move_col_right);
    assert!(!edits.ctx_cut && !edits.ctx_paste && edits.paste_text.is_none());
    assert!(edits.rename_column.is_none() && edits.change_col_type.is_none());
    assert!(edits.ctx_use_header_rows.is_none());
    // Reading stays: sorting, copying, hiding, marking.
    assert_eq!(edits.sort_rows_asc_by, Some(1));
    assert!(edits.ctx_copy);
    assert_eq!(edits.ctx_hide_column, Some(2));
    assert!(edits.set_mark.is_some());
}

/// With line breaks on, only the rows in view are laid out: measuring every
/// row at once is what ran a five-million-row table out of memory. Rows
/// further down count as the base height until they come into view.
#[test]
fn line_breaks_measure_only_the_rows_in_view() {
    let ctx = egui::Context::default();
    let rows = 100_000;
    let mut table = DataTable::empty();
    table.columns = vec![crate::data::ColumnInfo {
        name: "c".into(),
        data_type: "Utf8".into(),
    }];
    table.rows = (0..rows)
        .map(|r| {
            vec![crate::data::CellValue::String(format!(
                "{r}\nsecond\nthird"
            ))]
        })
        .collect();
    let mut state = TableViewState {
        col_widths: vec![100.0],
        ..Default::default()
    };
    state.invalidate_row_heights();
    let filtered: Vec<usize> = (0..rows).collect();
    let base = 20.0;
    let frame = |state: &mut TableViewState| {
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ensure_row_y_offsets(
                ui,
                state,
                &table,
                &filtered,
                RowHeightOpts {
                    font_size: 13.0,
                    base_row_height: base,
                    binary_display_mode: BinaryDisplayMode::Hex,
                    wrap: true,
                    image_thumb_px: 0,
                },
                400.0,
            );
        });
        out.textures_delta.clear();
    };
    frame(&mut state);

    let measured = state.measured_heights.iter().filter(|h| **h > 0.0).count();
    assert!(
        (1..=25).contains(&measured),
        "a 400 px view holds about 20 base rows, not {measured}"
    );
    let tall = state.row_y_offsets[1];
    assert!(tall > base, "the first row is three lines tall");
    let total = state.row_y_offsets[rows];
    let unseen = (rows - measured) as f32 * base;
    assert!(
        (total - unseen - measured as f32 * tall).abs() < 1.0,
        "unseen rows count as the base height"
    );

    // Scrolling down measures the rows that come into view, and only those.
    state.scroll_y = state.row_y_offsets[50_000];
    frame(&mut state);
    assert!(state.measured_heights[50_000] > 0.0);
    assert_eq!(state.measured_heights[30_000], 0.0);
    // Scrolling up into rows not seen yet: they grow as they are measured,
    // and the row being looked at must move by the scroll alone, not jump
    // down by what the rows above it grew.
    let before = state.row_y_offsets[50_000] - state.scroll_y;
    state.scroll_y -= 3.0 * base;
    frame(&mut state);
    let after = state.row_y_offsets[50_000] - state.scroll_y;
    assert!(
        state.measured_heights[49_998] > 0.0,
        "the rows above were measured"
    );
    assert!(
        (after - before - 3.0 * base).abs() < 0.5,
        "moved {} for a {} scroll",
        after - before,
        3.0 * base
    );
    // Shifting the offsets below each grown row must agree with adding the
    // heights up from scratch.
    let mut sum = 0.0;
    for (i, h) in state.measured_heights.iter().enumerate() {
        assert!((state.row_y_offsets[i] - sum).abs() < 0.5, "offset {i}");
        sum += if *h > 0.0 { *h } else { base };
    }
}

/// A search marks the text it matched inside a cell, not the whole cell:
/// "aach" in "Aachen city" paints behind "Aach" and nowhere else.
#[test]
fn a_search_marks_the_matched_text_not_the_whole_cell() {
    let ctx = egui::Context::default();
    let mut table = DataTable::empty();
    table.columns = vec![crate::data::ColumnInfo {
        name: "city".into(),
        data_type: "Utf8".into(),
    }];
    table.rows = vec![vec![crate::data::CellValue::String("Aachen city".into())]];
    let mut state = TableViewState::default();
    let matches: HashSet<(usize, usize)> = [(0, 0)].into_iter().collect();
    let matcher = crate::data::search::RowMatcher::with_options(
        "aach",
        crate::data::SearchMode::Plain,
        false,
        false,
    );
    let (tint, _) = crate::ui::search_highlight::highlight_colors(
        &crate::ui::theme::ThemeColors::for_mode(ThemeMode::Dark),
    );
    let mut out = None;
    for _ in 0..2 {
        out = Some(run_frame_searching(
            &ctx,
            &mut table,
            &mut state,
            Vec::new(),
            Some((&matches, None, &matcher)),
        ));
    }
    let shapes = out.unwrap().shapes;
    let galley = shapes
        .iter()
        .find_map(|c| match &c.shape {
            egui::Shape::Text(t) if t.galley.text() == "Aachen city" => Some(t.galley.clone()),
            _ => None,
        })
        .expect("the cell is drawn");
    let marked: Vec<&str> = galley
        .job
        .sections
        .iter()
        .filter(|s| s.format.background != egui::Color32::TRANSPARENT)
        .map(|s| &galley.job.text[s.byte_range.start.0..s.byte_range.end.0])
        .collect();
    assert_eq!(marked, vec!["Aach"]);
    let whole_cell = shapes
        .iter()
        .any(|c| matches!(&c.shape, egui::Shape::Rect(r) if r.fill == tint));
    assert!(!whole_cell, "the whole cell is still tinted");
}

#[test]
fn dropping_a_row_resolves_both_edges_after_source_removal() {
    for (source, target, after, expected) in [
        (1, 4, false, 3),
        (1, 4, true, 4),
        (4, 1, false, 1),
        (4, 1, true, 2),
        (3, 3, false, 3),
        (3, 3, true, 3),
        (1, 2, false, 1),
        (2, 1, true, 2),
    ] {
        assert_eq!(super::rows::row_drop_index(source, target, after), expected);
    }
}

#[test]
fn header_controls_use_the_applied_direction_and_follow_undo_redo() {
    let mut table = scrollable_table();
    assert_eq!(table.active_row_sort(None), None);
    assert_eq!(table.active_row_sort(Some((1, false))), Some((1, false)));
    table.sort_rows_by_columns(&[(0, true), (1, false)], crate::data::TextOrder::Letters);
    assert_eq!(table.active_row_sort(None), Some((0, true)));
    table.sort_rows_by_columns(&[(0, false)], crate::data::TextOrder::Letters);
    assert_eq!(table.active_row_sort(None), Some((0, false)));
    assert!(table.undo());
    assert_eq!(table.active_row_sort(None), Some((0, true)));
    assert!(table.redo());
    assert_eq!(table.active_row_sort(None), Some((0, false)));
    table.clear_local_sort();
    assert_eq!(table.active_row_sort(None), None);
    assert_eq!(table.rows, scrollable_table().rows);
}

#[test]
fn header_controls_clear_keeps_independent_edits_on_their_rows() {
    use crate::data::{CellValue, TextOrder};
    let mut table = scrollable_table();
    table.rows = ["B", "A", "C"]
        .map(|key| vec![CellValue::String(key.into()), CellValue::Null])
        .to_vec();
    table.columns.truncate(2);
    table.sort_rows_by_columns(&[(0, true)], TextOrder::Letters);
    let note = CellValue::String("keep on A".into());
    table.set(0, 1, note.clone());
    assert_eq!(table.active_row_sort(None), Some((0, true)));
    table.sort_rows_by_columns(&[(0, false)], TextOrder::Letters);
    assert_eq!(table.active_row_sort(None), Some((0, false)));
    table.clear_local_sort();
    assert_eq!(table.active_row_sort(None), None);
    assert_eq!(table.get(0, 0), Some(&CellValue::String("B".into())));
    assert_eq!(table.get(1, 0), Some(&CellValue::String("A".into())));
    assert_eq!(table.get(1, 1), Some(&note));
    assert!(table.undo());
    assert_eq!(table.active_row_sort(None), Some((0, false)));
    assert_eq!(table.get(2, 1), Some(&note));
    table.set(2, 0, CellValue::String("Z".into()));
    assert_eq!(table.active_row_sort(None), None);
}

#[test]
fn header_controls_sort_fold_and_restore_with_the_keyboard() {
    let ctx = egui::Context::default();
    let mut table = scrollable_table();
    let mut state = TableViewState::default();
    table.columns.truncate(2);
    for row in &mut table.rows {
        row.truncate(2);
    }
    let mut hidden = HashSet::new();
    for (control, key) in [
        ("sort_direction", egui::Key::Enter),
        ("sort_direction", egui::Key::Space),
        ("sort_direction", egui::Key::Enter),
        ("collapse_column", egui::Key::Enter),
        ("collapse_column", egui::Key::Space),
        ("restore_hidden_columns", egui::Key::Space),
    ] {
        let mut interaction = TableInteraction::default();
        for pressed in [false, true] {
            let event = egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            frame_with(
                &ctx,
                &mut table,
                &mut state,
                vec![event],
                None,
                |ui, table, state, cx| {
                    let cx = TableCtx {
                        hidden_columns: &hidden,
                        show_row_numbers: false,
                        ..cx
                    };
                    let id = if control == "restore_hidden_columns" {
                        ui.id().with(control)
                    } else {
                        ui.id().with((
                            control,
                            usize::from(control == "collapse_column" && !hidden.is_empty()),
                        ))
                    };
                    ui.memory_mut(|m| m.request_focus(id));
                    interaction = draw_table(ui, table, state, cx);
                },
            );
        }
        match control {
            "sort_direction" if table.active_row_sort(None).is_none() => {
                assert_eq!(interaction.sort_rows_asc_by, Some(0));
                table.sort_rows_by_columns(&[(0, true)], crate::data::TextOrder::Letters);
                table.set(0, 1, crate::data::CellValue::String("edited note".into()));
            }
            "sort_direction" if key == egui::Key::Space => {
                assert_eq!(interaction.sort_rows_desc_by, Some(0));
                table.sort_rows_by_columns(&[(0, false)], crate::data::TextOrder::Letters);
            }
            "sort_direction" => assert!(interaction.clear_row_sort),
            "collapse_column" if key == egui::Key::Space => {
                assert_eq!(interaction.header_column_visibility, None);
                assert!(!can_hide_column(table.col_count(), &hidden));
            }
            "collapse_column" => {
                assert_eq!(interaction.header_column_visibility, Some((0, false)));
                interaction.apply_header_visibility(table.col_count(), &mut hidden);
            }
            _ => assert!(interaction.restore_hidden_columns),
        }
    }
}

#[test]
fn header_pointer_restores_one_of_adjacent_and_edge_columns_at_its_saved_width() {
    let ctx = egui::Context::default();
    let mut table = scrollable_table();
    table.columns.truncate(4);
    table.rows.truncate(1);
    table.rows[0].truncate(4);
    let names: Vec<_> = table.columns.iter().map(|col| col.name.clone()).collect();
    let widths = vec![110.0, 173.0, 97.0, 151.0];
    let mut state = TableViewState {
        col_widths: widths.clone(),
        widths_initialized: true,
        selected_cols: [0, 1].into_iter().collect(),
        ..Default::default()
    };
    let mut hidden = HashSet::new();
    for (col, visible, remaining) in [
        (0, false, vec![0]),
        (1, false, vec![0, 1]),
        (3, false, vec![0, 1, 3]),
        (1, true, vec![0, 3]),
        (3, true, vec![0]),
        (0, true, vec![]),
    ] {
        let control = if visible {
            "restore_column"
        } else {
            "collapse_column"
        };
        let mut pos = egui::Pos2::ZERO;
        let mut action = TableInteraction::default();
        for phase in 0..4 {
            let events = match phase {
                0 => vec![],
                1 => vec![egui::Event::PointerMoved(pos)],
                _ => vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: phase == 2,
                    modifiers: Default::default(),
                }],
            };
            frame_with(
                &ctx,
                &mut table,
                &mut state,
                events,
                None,
                |ui, table, state, cx| {
                    action = draw_table(
                        ui,
                        table,
                        state,
                        TableCtx {
                            hidden_columns: &hidden,
                            ..cx
                        },
                    );
                    if phase == 0 {
                        let button = ctx
                            .read_response(ui.id().with((control, col)))
                            .expect("header control");
                        assert!(button.interact_rect.is_positive());
                        pos = button.interact_rect.center();
                    }
                },
            );
        }
        assert_eq!(action.header_column_visibility, Some((col, visible)));
        assert_eq!(action.header_col_clicked, None);
        assert!(!action.restore_hidden_columns);
        action.apply_header_visibility(table.col_count(), &mut hidden);
        assert_eq!(hidden, remaining.into_iter().collect());
        assert_eq!(state.col_widths, widths);
        assert!(table.columns.iter().map(|c| &c.name).eq(&names));
    }
}

#[test]
fn row_grip_drops_on_the_lower_half_of_a_filtered_data_row() {
    let ctx = egui::Context::default();
    let mut table = scrollable_table();
    let mut state = TableViewState::default();
    let height = base_row_height(13.0);
    let start = egui::pos2(12.0, HEADER_HEIGHT + 1.0 + height * 0.5);
    let target = egui::pos2(115.0, HEADER_HEIGHT + 1.0 + height * 2.75);
    let press = |pos, pressed| egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Default::default(),
    };
    let mut moved = None;
    for events in [
        vec![],
        vec![egui::Event::PointerMoved(start)],
        vec![press(start, true)],
        vec![egui::Event::PointerMoved(target)],
        vec![],
        vec![press(target, false)],
    ] {
        frame_with(
            &ctx,
            &mut table,
            &mut state,
            events,
            None,
            |ui, table, state, mut cx| {
                cx.filtered_rows = &[1, 5, 8];
                let action = draw_table(ui, table, state, cx);
                if action.row_drag_move.is_some() {
                    moved = action.row_drag_move;
                }
            },
        );
    }
    assert_eq!(moved, Some((1, 8)));
    assert!(state.row_heights.is_empty());
}

#[test]
fn domain_cell_opens_from_command_click_and_context_menu() {
    assert_link_opens(None);
}

#[test]
fn xlsx_label_link_is_underlined_and_opens_from_both_actions() {
    assert_link_opens(Some("Projekt ↗"));
}

fn assert_link_opens(label: Option<&str>) {
    let ctx = egui::Context::default();
    let mut table = scrollable_table();
    if let Some(label) = label {
        let mut origin =
            crate::data::SheetOrigin::at("Engines", (0, 0), table.row_count(), table.col_count());
        let value = crate::data::CellValue::String(label.into());
        origin
            .hyperlinks
            .insert((1, 0), (value.clone(), "https://example.org".into()));
        table.sheet_origin = Some(origin);
        table.rows[0][0] = value;
    } else {
        table.columns[0].name = "Domain".into();
        table.rows[0][0] = crate::data::CellValue::String("example.org".into());
    }
    let mut state = TableViewState::default();
    let mut frame = |events| {
        frame_with(
            &ctx,
            &mut table,
            &mut state,
            events,
            None,
            |ui, table, state, mut cx| {
                cx.clickable_links = true;
                draw_table(ui, table, state, cx);
            },
        )
    };
    let cell = egui::pos2(80.0, HEADER_HEIGHT + base_row_height(13.0) * 0.5);
    let command = egui::Modifiers {
        command: true,
        mac_cmd: true,
        ..Default::default()
    };
    let plain = egui::Modifiers::default();
    let click = |pos, button, pressed, modifiers| egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers,
    };
    let opened = |out: &egui::FullOutput| {
        out.platform_output.commands.iter().any(
            |c| matches!(c, egui::OutputCommand::OpenUrl(url) if url.url == "https://example.org"),
        )
    };
    let first = frame(vec![]);
    if let Some(label) = label {
        assert!(first.shapes.iter().any(|s|matches!(&s.shape,egui::Shape::Text(t) if t.galley.text()==label && t.galley.job.sections.iter().any(|section|section.format.underline.width>0.0))));
    }
    frame(vec![
        egui::Event::PointerMoved(cell),
        egui::Event::ModifiersChanged(command),
    ]);
    frame(vec![click(
        cell,
        egui::PointerButton::Primary,
        true,
        command,
    )]);
    assert!(opened(&frame(vec![click(
        cell,
        egui::PointerButton::Primary,
        false,
        command
    )])));
    frame(vec![
        egui::Event::ModifiersChanged(plain),
        click(cell, egui::PointerButton::Secondary, true, plain),
    ]);
    frame(vec![click(
        cell,
        egui::PointerButton::Secondary,
        false,
        plain,
    )]);
    let out = frame(vec![]);
    let item = out
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text().contains(&crate::i18n::t("report.open")) => {
                Some(t.pos + t.galley.size() / 2.0)
            }
            _ => None,
        })
        .expect("browser command visible in cell menu");
    frame(vec![egui::Event::PointerMoved(item)]);
    frame(vec![click(item, egui::PointerButton::Primary, true, plain)]);
    assert!(opened(&frame(vec![click(
        item,
        egui::PointerButton::Primary,
        false,
        plain
    )])));
}

#[test]
fn edit_from_cell_menu_commits_the_supplied_text_on_enter() {
    let ctx = egui::Context::default();
    let mut table = scrollable_table();
    let mut state = TableViewState::default();
    let mut frame = |events| {
        frame_with(
            &ctx,
            &mut table,
            &mut state,
            events,
            None,
            |ui, table, state, cx| {
                draw_table(ui, table, state, cx);
            },
        )
    };
    let cell = egui::pos2(80.0, HEADER_HEIGHT + base_row_height(13.0) * 0.5);
    let click = |pos, button, pressed| egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: Default::default(),
    };
    frame(vec![]);
    frame(vec![egui::Event::PointerMoved(cell)]);
    frame(vec![click(cell, egui::PointerButton::Secondary, true)]);
    frame(vec![click(cell, egui::PointerButton::Secondary, false)]);
    let out = frame(vec![]);
    let item = out
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == crate::i18n::t("menu.edit") => {
                Some(t.pos + t.galley.size() / 2.0)
            }
            _ => None,
        })
        .expect("edit command visible in cell menu");
    frame(vec![egui::Event::PointerMoved(item)]);
    frame(vec![click(item, egui::PointerButton::Primary, true)]);
    frame(vec![click(item, egui::PointerButton::Primary, false)]);
    frame(vec![]);
    frame(vec![egui::Event::Text("Geprüft".into())]);
    frame(vec![egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Default::default(),
    }]);
    assert_eq!(
        table.get(0, 0),
        Some(&crate::data::CellValue::String("Geprüft".into()))
    );
}

#[test]
fn lead_preview_keeps_multiline_cities_on_one_row_and_decodes_shop_titles() {
    use crate::data::CellValue;
    let title = "Zubeh&ouml;r &amp; Reifen";
    let city = "Quickborn\nKiel";
    let mut table = DataTable::empty();
    table.columns = ["Shop / Anbieter laut Quelle", "Ort"]
        .map(|name| crate::data::ColumnInfo {
            name: name.into(),
            data_type: "Utf8".into(),
        })
        .into();
    table.rows = vec![vec![
        CellValue::String(title.into()),
        CellValue::String(city.into()),
    ]];
    let mut state = TableViewState {
        col_widths: vec![220.0, 120.0],
        ..Default::default()
    };
    let out = run_frame(&egui::Context::default(), &mut table, &mut state, vec![]);
    for expected in ["Zubehör & Reifen", city] {
        let painted = out
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == expected => Some(text),
                _ => None,
            })
            .expect("visible cell preview");
        assert_eq!(painted.galley.rows.len(), 1);
        if expected == city {
            assert!(painted.galley.elided);
        }
    }
    assert_eq!(table.rows[0][0], CellValue::String(title.into()));
}

/// Fit all columns shows every title and type whole, and fits a value far
/// below the rows on screen. The title was measured in the cell font and
/// without the funnel beside it, the type without funnel or arrows, and only
/// the first 5,000 rows were looked at.
#[test]
fn fit_all_columns_shows_titles_types_and_far_values_whole() {
    use crate::data::{CellValue, ColumnInfo};
    let title = "WWW MMM Quarterly Gross Margin WWW";
    let long_type = "Timestamp(Microsecond, Some(\"Europe/Berlin\"))";
    // The header shows only the zone.
    let shown_type = "Timestamp(Europe/Berlin)";
    let far = "a value that only turns up six thousand rows down the table";
    let ctx = egui::Context::default();
    let mut table = DataTable::empty();
    table.columns = vec![
        ColumnInfo {
            name: title.into(),
            data_type: "Utf8".into(),
        },
        ColumnInfo {
            name: "at".into(),
            data_type: long_type.into(),
        },
        ColumnInfo {
            name: "note".into(),
            data_type: "Utf8".into(),
        },
    ];
    table.rows = (0..6_500)
        .map(|r| {
            let note = if r == 6_000 { far } else { "x" };
            vec![
                CellValue::String("a".into()),
                CellValue::String("b".into()),
                CellValue::String(note.into()),
            ]
        })
        .collect();
    let mut state = TableViewState {
        fit_all_columns_requested: true,
        ..Default::default()
    };
    let mut out = None;
    for _ in 0..2 {
        out = Some(run_frame(&ctx, &mut table, &mut state, Vec::new()));
    }
    let shapes = out.unwrap().shapes;
    for text in [title, shown_type] {
        let (painted, clip) = shapes
            .iter()
            .find_map(|c| match &c.shape {
                egui::Shape::Text(t) if t.galley.text() == text => {
                    Some((t.visual_bounding_rect(), c.clip_rect))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{text} is not drawn"));
        assert!(
            painted.right() <= clip.right() + 0.5,
            "{text} is cut: text ends at {}, its clip at {}",
            painted.right(),
            clip.right()
        );
    }
    let far_width = ctx.fonts_mut(|f| {
        f.layout_no_wrap(
            far.to_string(),
            egui::FontId::new(13.0, egui::FontFamily::Monospace),
            egui::Color32::WHITE,
        )
        .size()
        .x
    });
    assert!(
        state.col_widths[2] >= far_width + 12.0,
        "the far value needs {far_width}, the column got {}",
        state.col_widths[2]
    );
}

/// A press or a release of the left button at `pos`.
fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

/// A column of values is typed without the mouse: one click picks the cell,
/// a typed character starts the edit and stays in it, Enter stores the value
/// and goes on to the row below. Before, every cell wanted its own double
/// click.
#[test]
fn typing_edits_the_selected_cell_and_enter_goes_one_row_down() {
    let ctx = egui::Context::default();
    let mut table = scrollable_table();
    let mut state = TableViewState::default();
    let frame = |table: &mut DataTable, state: &mut TableViewState, events| {
        run_frame(&ctx, table, state, events);
    };
    let text = |t: &str| vec![egui::Event::Text(t.to_string())];
    let enter = || {
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]
    };
    frame(&mut table, &mut state, vec![]);

    // Not clicked into yet: the key is somebody else's.
    state.selected_cell = Some((0, 0));
    frame(&mut table, &mut state, text("9"));
    assert!(state.editing_cell.is_none(), "typed without a click first");
    state.selected_cell = None;

    let cell = egui::pos2(300.0, 100.0);
    frame(
        &mut table,
        &mut state,
        vec![egui::Event::PointerMoved(cell)],
    );
    frame(&mut table, &mut state, vec![button(cell, true)]);
    frame(&mut table, &mut state, vec![button(cell, false)]);
    let (row, col) = state.selected_cell.expect("the click selects a cell");

    frame(&mut table, &mut state, text("4"));
    assert_eq!(state.editing_cell, Some((row, col, "4".to_string())));
    // The second key lands behind the first instead of replacing it.
    frame(&mut table, &mut state, text("2"));
    assert_eq!(state.editing_cell, Some((row, col, "42".to_string())));

    frame(&mut table, &mut state, enter());
    assert!(state.editing_cell.is_none(), "Enter ends the edit");
    assert_eq!(
        table.get(row, col).map(|v| v.to_string()),
        Some("42".into())
    );
    frame(&mut table, &mut state, vec![]);
    assert_eq!(state.selected_cell, Some((row + 1, col)));

    // And the next value goes straight into the row below.
    frame(&mut table, &mut state, text("7"));
    assert_eq!(state.editing_cell, Some((row + 1, col, "7".to_string())));
}

/// Zoom grows the font, so the header's three lines (index, title, type) grow
/// with it. A header of fixed height laid the title over the type line from
/// about 150% on (user, 2026-11-18).
#[test]
fn a_zoomed_header_keeps_its_three_lines_apart() {
    for font_size in [13.0_f32, 19.5, 26.0, 39.0, 65.0] {
        let ctx = egui::Context::default();
        let mut table = scrollable_table();
        let mut state = TableViewState::default();
        run_frame_at(&ctx, &mut table, &mut state, vec![], None, font_size);
        let out = run_frame_at(&ctx, &mut table, &mut state, vec![], None, font_size);
        let line = |text: &str| {
            out.shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == text => {
                        Some(t.galley.rect.translate(t.pos.to_vec2()))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{text:?} is painted at {font_size}"))
        };
        let (index, title, kind) = (line("A (1)"), line("col0"), line("Utf8"));
        assert!(
            index.bottom() <= title.top() + 0.5,
            "index over title at {font_size}: {index:?} {title:?}"
        );
        assert!(
            title.bottom() <= kind.top() + 0.5,
            "title over type at {font_size}: {title:?} {kind:?}"
        );
        assert!(
            index.top() >= 0.0,
            "the header starts at the panel's top at {font_size}: {index:?}"
        );
    }
}

fn painted_focus_rails(out: &egui::FullOutput) -> Vec<([egui::Pos2; 2], egui::Rect)> {
    let accent = ThemeColors::for_mode(ThemeMode::Dark).accent;
    out.shapes
        .iter()
        .filter_map(|item| match &item.shape {
            egui::Shape::LineSegment { points, stroke }
                if stroke.width == 1.25 && stroke.color == accent =>
            {
                Some((*points, item.clip_rect))
            }
            _ => None,
        })
        .collect()
}

fn painted_focus_outline(out: &egui::FullOutput) -> Vec<egui::Rect> {
    let accent = ThemeColors::for_mode(ThemeMode::Dark).accent;
    out.shapes
        .iter()
        .filter_map(|item| match &item.shape {
            egui::Shape::Rect(rect)
                if rect.stroke.width == 2.0
                    && rect.stroke.color == accent
                    && rect.fill == Color32::TRANSPARENT =>
            {
                Some(rect.rect)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn focus_guides_follow_keyboard_without_changing_cells_or_selection_semantics() {
    for &mode in ThemeMode::ALL {
        let palette = ThemeColors::for_mode(mode);
        let ink = focus_guides::guide_ink(palette);
        for surface in [palette.row_even, palette.row_odd, palette.bg_header] {
            assert!(focus_guides::rail_contrast(ink, surface) >= 3.0, "{mode:?}");
        }
    }
    let frost = ThemeColors::for_mode(ThemeMode::Frost);
    assert_ne!(frost.accent, focus_guides::guide_ink(frost));
    let mut table = scrollable_table();
    let ctx = egui::Context::default();
    let mut state = TableViewState {
        selected_cell: Some((1, 1)),
        ..Default::default()
    };
    table.marks.insert(MarkKey::Cell(1, 0), MarkColor::Red);
    let mark = ThemeColors::for_mode(ThemeMode::Dark).mark_color(MarkColor::Red);
    let mark_rects = |out: &egui::FullOutput| {
        out.shapes
            .iter()
            .filter_map(|item| match &item.shape {
                egui::Shape::Rect(rect) if rect.fill == mark => Some(rect.rect),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let off = run_frame(&ctx, &mut table, &mut state, vec![]);
    assert!(painted_focus_rails(&off).is_empty());
    assert!(painted_focus_outline(&off).is_empty());
    let marks = mark_rects(&off);
    assert_eq!(marks.len(), 1);

    state.focus_guides = true;
    let before = run_frame(&ctx, &mut table, &mut state, vec![]);
    assert_eq!(painted_focus_rails(&before).len(), 2);
    assert_eq!(mark_rects(&before), marks);
    let origin = painted_focus_outline(&before);
    assert_eq!(origin.len(), 1);

    let moved = run_frame(
        &ctx,
        &mut table,
        &mut state,
        vec![egui::Event::Key {
            key: egui::Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert_eq!(state.selected_cell, Some((2, 1)));
    let rails = painted_focus_rails(&moved);
    assert_eq!(rails.len(), 2);
    let outline = painted_focus_outline(&moved);
    assert_eq!(outline.len(), 1);
    assert!(outline[0].top() > origin[0].top());
    assert_eq!(outline[0].left(), origin[0].left());
    assert_eq!(mark_rects(&moved), marks);
    assert!(state.selected_rows.is_empty() && state.selected_cols.is_empty());
    assert!(state.selected_cells.is_empty());
    assert!(table.edits.is_empty() && table.undo_stack.is_empty());
    assert_eq!(table.get(1, 1).unwrap().to_string(), "r1c1");
}

#[test]
fn focus_guides_disappear_for_hidden_and_filtered_active_cells() {
    let mut table = scrollable_table();
    let ctx = egui::Context::default();
    let mut state = TableViewState {
        focus_guides: true,
        selected_cell: Some((3, 2)),
        ..Default::default()
    };
    let rows = [12, 3, 7]; // Deliberately non-monotone: use actual display positions.
    let missing = [12, 7];
    let hidden = HashSet::from([2]);
    let shown = HashSet::new();
    let frame = |table: &mut DataTable, state: &mut TableViewState, rows, hidden| {
        frame_with(&ctx, table, state, vec![], None, |ui, table, state, cx| {
            draw_table(
                ui,
                table,
                state,
                TableCtx {
                    filtered_rows: rows,
                    hidden_columns: hidden,
                    readonly: true,
                    ..cx
                },
            );
        })
    };
    let initial = frame(&mut table, &mut state, rows.as_slice(), &shown);
    assert_eq!(painted_focus_rails(&initial).len(), 2);
    let cell = painted_focus_outline(&initial);
    assert_eq!(cell.len(), 1);
    assert!(initial.shapes.iter().any(|item| matches!(
        &item.shape, egui::Shape::Text(text) if text.galley.text() == "r3c0"
    )));
    let no_row = frame(&mut table, &mut state, missing.as_slice(), &shown);
    assert!(painted_focus_rails(&no_row).is_empty());
    let no_column = frame(&mut table, &mut state, rows.as_slice(), &hidden);
    assert!(painted_focus_rails(&no_column).is_empty());
    assert!(painted_focus_outline(&no_column).is_empty());
    assert_eq!(state.selected_cell, Some((3, 2)));
    let restored = frame(&mut table, &mut state, rows.as_slice(), &shown);
    assert_eq!(painted_focus_outline(&restored), cell);
}

#[test]
fn focus_guides_respect_frozen_columns_and_the_scrolled_band() {
    let mut table = scrollable_table();
    let ctx = egui::Context::default();
    let mut state = TableViewState {
        col_widths: vec![120.0; table.col_count()],
        widths_initialized: true,
        frozen_cols: 1,
        focus_guides: true,
        selected_cell: Some((1, 0)),
        ..Default::default()
    };
    let unscrolled = run_frame(&ctx, &mut table, &mut state, vec![]);
    let frozen = painted_focus_outline(&unscrolled);
    assert_eq!(frozen.len(), 1);

    state.set_scroll_x(180.0);
    let scrolled = run_frame(&ctx, &mut table, &mut state, vec![]);
    assert_eq!(painted_focus_outline(&scrolled), frozen);
    let rails = painted_focus_rails(&scrolled);
    assert_eq!(rails.len(), 2);
    let (vertical, frozen_clip) = rails.iter().find(|(p, _)| p[0].x == p[1].x).unwrap();
    assert!(frozen_clip.x_range().contains(vertical[0].x));

    state.selected_cell = Some((1, 1)); // Completely under the frozen band.
    let covered = run_frame(&ctx, &mut table, &mut state, vec![]);
    assert!(painted_focus_rails(&covered).is_empty());

    state.selected_cell = Some((1, 2)); // Partially under the frozen band.
    let partial = run_frame(&ctx, &mut table, &mut state, vec![]);
    let rails = painted_focus_rails(&partial);
    assert_eq!(rails.len(), 2);
    let (vertical, scroll_clip) = rails.iter().find(|(p, _)| p[0].x == p[1].x).unwrap();
    assert!(scroll_clip.x_range().contains(vertical[0].x));
    assert!((scroll_clip.left() - frozen_clip.right()).abs() < 0.01);
    assert_eq!(state.scroll_x, 180.0);
}

#[test]
fn focus_guides_use_the_zoomed_wrapped_row_in_each_visible_pane() {
    let mut table = scrollable_table();
    table.rows[1][0] = crate::data::CellValue::String("r1c0\nred\ngreen\nblue".into());
    let ctx = egui::Context::default();
    let mut state = TableViewState {
        focus_guides: true,
        selected_cell: Some((1, 0)),
        ..Default::default()
    };
    state.set_split(true, false);
    let frame = |table: &mut DataTable, state: &mut TableViewState, font| {
        frame_with_font(
            &ctx,
            table,
            state,
            vec![],
            None,
            font,
            |ui, table, state, mut cx| {
                cx.cell_line_breaks = true;
                draw_table_split(ui, table, state, cx);
            },
        )
    };
    let both = frame(&mut table, &mut state, 13.0);
    assert_eq!(painted_focus_rails(&both).len(), 4);
    let selection = painted_focus_outline(&both);
    assert_eq!(selection.len(), 2);
    assert!(selection[0].height() > base_row_height(13.0));

    state.pane_scroll[0].1 = state.row_y_offsets[60];
    let only_one = frame(&mut table, &mut state, 13.0);
    assert_eq!(painted_focus_rails(&only_one).len(), 2);
    state.invalidate_row_heights();
    let zoomed = frame(&mut table, &mut state, 26.0);
    let rails = painted_focus_rails(&zoomed);
    assert_eq!(rails.len(), 2);
    let (horizontal, clip) = rails.iter().find(|(p, _)| p[0].y == p[1].y).unwrap();
    let expected = clip.top() + state.row_y_offsets[2] - state.scroll_y - 1.5;
    assert!((horizontal[0].y - expected).abs() < 0.03);
    let outline = painted_focus_outline(&zoomed);
    assert_eq!(outline.len(), 1);
    assert!(outline[0].height() > selection[0].height());
    assert_eq!(state.selected_cell, Some((1, 0)));
}

#[test]
fn cell_context_filters_the_clicked_value_even_in_a_filtered_readonly_table() {
    use crate::data::CellValue;
    let ctx = egui::Context::default();
    let mut table = scrollable_table();
    table.rows[3][0] = CellValue::String("North / A-01".into());
    let original = table.rows.clone();
    let mut state = TableViewState::default();
    let mut results = Vec::new();
    let mut frame = |events| {
        frame_with(
            &ctx,
            &mut table,
            &mut state,
            events,
            None,
            |ui, table, state, mut cx| {
                cx.filtered_rows = &[3, 7];
                cx.readonly = true;
                let action = draw_table(ui, table, state, cx).without_edits();
                if let Some(result) = action.facet_result {
                    results.push(result);
                }
            },
        )
    };
    let pos = egui::pos2(80.0, HEADER_HEIGHT + base_row_height(13.0) / 2.0);
    let pointer = |pos, button, pressed| egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(vec![]);
    frame(vec![
        egui::Event::PointerMoved(pos),
        pointer(pos, egui::PointerButton::Secondary, true),
    ]);
    frame(vec![pointer(pos, egui::PointerButton::Secondary, false)]);
    let out = frame(vec![]);
    let label = crate::i18n::t("dialog.vf_filter_to_value");
    let item = out
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == label => Some(t.pos + t.galley.size() / 2.0),
            _ => None,
        })
        .expect("Filter action in the cell menu");
    frame(vec![egui::Event::PointerMoved(item)]);
    frame(vec![pointer(item, egui::PointerButton::Primary, true)]);
    frame(vec![pointer(item, egui::PointerButton::Primary, false)]);
    frame(vec![]);
    assert_eq!(
        results,
        [FacetPopupResult {
            col: 0,
            allowed: ["North / A-01".to_string()].into(),
            cleared: false
        }]
    );
    assert_eq!(state.selected_cell, Some((3, 0)));
    assert_eq!(table.rows, original);
    assert!(table.edits.is_empty());
}

#[test]
fn context_colour_filter_uses_clicked_source_row_and_honours_manual_precedence() {
    use crate::data::CellValue;
    use crate::data::conditional_format::CondRule;
    let ctx = egui::Context::default();
    let mut table = scrollable_table();
    table.rows[3][0] = CellValue::String("Overdue".into());
    table.set_mark(MarkKey::Cell(3, 0), MarkColor::Blue);
    let marks = table.marks.clone();
    let rules = [CondRule {
        column: Some(0),
        whole_row: true,
        value: "Overdue".into(),
        color: MarkColor::Red,
        ..CondRule::new()
    }];
    let mut state = TableViewState::default();
    let mut results = Vec::new();
    let mut frame = |events| {
        frame_with(
            &ctx,
            &mut table,
            &mut state,
            events,
            None,
            |ui, table, state, cx| {
                let cx = TableCtx {
                    filtered_rows: &[3, 7],
                    conditional_format_rules: &rules,
                    readonly: true,
                    ..cx
                };
                let action = draw_table(ui, table, state, cx).without_edits();
                if let Some(result) = action.colour_filter {
                    results.push(result);
                }
            },
        )
    };
    let pos = egui::pos2(80.0, HEADER_HEIGHT + base_row_height(13.0) / 2.0);
    let pointer = |pos, button, pressed| egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(vec![]);
    frame(vec![
        egui::Event::PointerMoved(pos),
        pointer(pos, egui::PointerButton::Secondary, true),
    ]);
    frame(vec![pointer(pos, egui::PointerButton::Secondary, false)]);
    let output = frame(vec![]);
    let label = crate::i18n::t("facet.by_colour");
    let point = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                Some(text.pos + text.galley.size() / 2.0)
            }
            _ => None,
        })
        .expect("Filter by colour is available in the cell menu");
    frame(vec![egui::Event::PointerMoved(point)]);
    frame(vec![pointer(point, egui::PointerButton::Primary, true)]);
    frame(vec![pointer(point, egui::PointerButton::Primary, false)]);
    frame(vec![]);
    assert_eq!(results, [(0, MarkColor::Blue)]);
    assert_eq!(state.selected_cell, Some((3, 0)));
    assert!(table.edits.is_empty());
    assert_eq!(table.marks, marks);
}

#[test]
fn quick_facet_never_uses_binary_preview_or_a_remote_formatted_number() {
    use crate::data::CellValue;
    let mut table = scrollable_table();
    table.columns[0].data_type = "Utf8".into();
    table.rows[0][0] = CellValue::String("001".into());
    assert_eq!(
        cell_filter_value(&table, 0, 0, true),
        Ok(&CellValue::String("001".into()))
    );
    table.columns[0].data_type = "Float64".into();
    table.rows[0][0] = CellValue::Float(1.0);
    assert_eq!(
        cell_filter_value(&table, 0, 0, true),
        Err("facet.from_cell_list_hint")
    );
    assert_eq!(
        cell_filter_value(&table, 0, 0, false),
        Ok(&CellValue::Float(1.0))
    );
    table.rows[0][0] = CellValue::Binary(vec![1, 2, 3]);
    assert_eq!(
        cell_filter_value(&table, 0, 0, false),
        Err("facet.from_cell_list_hint")
    );
}

#[test]
fn lead_contact_click_hands_off_only_on_explicit_action_even_in_readonly() {
    let ctx = egui::Context::default();
    let mut table = scrollable_table();
    table.columns[0].name = "email".into();
    table.rows[0][0] = crate::data::CellValue::String("sales+leads@example.org".into());
    let mut state = TableViewState::default();
    let mut frame = |events| {
        let mut request = None;
        let out = frame_with(
            &ctx,
            &mut table,
            &mut state,
            events,
            None,
            |ui, table, state, mut cx| {
                cx.clickable_links = true;
                cx.readonly = true;
                request = draw_table(ui, table, state, cx)
                    .without_edits()
                    .open_contact;
            },
        );
        (out, request)
    };
    let cell = egui::pos2(82.0, HEADER_HEIGHT + base_row_height(13.0) * 0.5);
    let plain = egui::Modifiers::NONE;
    let command = egui::Modifiers {
        command: true,
        mac_cmd: true,
        ..plain
    };
    let button = |button, pressed, modifiers| egui::Event::PointerButton {
        pos: cell,
        button,
        pressed,
        modifiers,
    };
    frame(vec![]);
    frame(vec![
        egui::Event::PointerMoved(cell),
        button(egui::PointerButton::Primary, true, plain),
    ]);
    assert!(
        frame(vec![button(egui::PointerButton::Primary, false, plain)])
            .1
            .is_none()
    );
    frame(vec![
        egui::Event::ModifiersChanged(command),
        button(egui::PointerButton::Primary, true, command),
    ]);
    let (out, uri) = frame(vec![button(egui::PointerButton::Primary, false, command)]);
    assert_eq!(uri.as_deref(), Some("mailto:sales+leads@example.org"));
    assert!(
        !out.platform_output
            .commands
            .iter()
            .any(|c| matches!(c, egui::OutputCommand::OpenUrl(_)))
    );
    assert!(table.edits.is_empty());
    assert_eq!(
        table.rows[0][0],
        crate::data::CellValue::String("sales+leads@example.org".into())
    );
}

#[test]
fn lead_contact_list_requires_choosing_one_number_from_the_cell_menu() {
    let ctx = egui::Context::default();
    let mut table = scrollable_table();
    table.columns[0].name = "phones_found".into();
    let original = crate::data::CellValue::Nested(r#"["+49 89 123456","089 456789"]"#.into());
    table.rows[0][0] = original.clone();
    let mut state = TableViewState::default();
    let mut frame = |events| {
        let mut request = None;
        let out = frame_with(
            &ctx,
            &mut table,
            &mut state,
            events,
            None,
            |ui, table, state, mut cx| {
                cx.clickable_links = true;
                request = draw_table(ui, table, state, cx).open_contact;
            },
        );
        (out, request)
    };
    let cell = egui::pos2(82.0, HEADER_HEIGHT + base_row_height(13.0) * 0.5);
    let plain = egui::Modifiers::NONE;
    let command = egui::Modifiers {
        command: true,
        mac_cmd: true,
        ..plain
    };
    let press = |pos, button, pressed, modifiers| egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers,
    };
    frame(vec![]);
    frame(vec![
        egui::Event::PointerMoved(cell),
        egui::Event::ModifiersChanged(command),
        press(cell, egui::PointerButton::Primary, true, command),
    ]);
    assert!(
        frame(vec![press(
            cell,
            egui::PointerButton::Primary,
            false,
            command
        )])
        .1
        .is_none()
    );
    frame(vec![
        egui::Event::ModifiersChanged(plain),
        press(cell, egui::PointerButton::Secondary, true, plain),
    ]);
    frame(vec![press(
        cell,
        egui::PointerButton::Secondary,
        false,
        plain,
    )]);
    let (out, request) = frame(vec![]);
    assert!(request.is_none());
    let text = |number: &str| {
        out.shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text().ends_with(number) => {
                    Some(t.pos + t.galley.size() / 2.0)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("No contact action for {number}"))
    };
    let _ = text("+49 89 123456");
    let second = text("089 456789");
    frame(vec![egui::Event::PointerMoved(second)]);
    frame(vec![press(
        second,
        egui::PointerButton::Primary,
        true,
        plain,
    )]);
    assert_eq!(
        frame(vec![press(
            second,
            egui::PointerButton::Primary,
            false,
            plain
        )])
        .1
        .as_deref(),
        Some("tel:089456789")
    );
    assert_eq!(table.rows[0][0], original);
    assert!(table.edits.is_empty());
}

#[test]
fn lead_row_links_follow_the_visible_source_row_and_allow_keyboard_choice() {
    use egui::accesskit::{Action, ActionRequest, NodeId, Role, TreeId};
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut table = scrollable_table();
    table.columns[0].name = "email".into();
    table.rows[0][0] = crate::data::CellValue::String("wrong@example.org".into());
    table.rows[1][0] = crate::data::CellValue::String("visible@example.org".into());
    table.columns[1].name = "Website".into();
    table.rows[1][1] = crate::data::CellValue::String("example.org".into());
    let mut state = TableViewState::default();
    let mut frame = |events| {
        let mut request = None;
        let out = frame_with(
            &ctx,
            &mut table,
            &mut state,
            events,
            None,
            |ui, table, state, mut cx| {
                cx.filtered_rows = &[1];
                cx.clickable_links = true;
                cx.readonly = true;
                request = draw_table(ui, table, state, cx)
                    .without_edits()
                    .open_contact;
            },
        );
        (
            out.platform_output.accesskit_update.unwrap(),
            request,
            out.platform_output.commands,
        )
    };
    let point = egui::pos2(13.0, HEADER_HEIGHT + base_row_height(13.0) * 0.5);
    let press = |pressed| egui::Event::PointerButton {
        pos: point,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(vec![]);
    frame(vec![egui::Event::PointerMoved(point), press(true)]);
    frame(vec![press(false)]);
    let (menu, request, commands) = frame(vec![]);
    assert!(
        commands
            .iter()
            .all(|c| !matches!(c, egui::OutputCommand::OpenUrl(_)))
    );
    assert!(request.is_none());
    let choose = |tree: &egui::accesskit::TreeUpdate, label: &str| {
        tree.nodes
            .iter()
            .find(|(_, node)| {
                node.role() == Role::Button && node.label().is_some_and(|s| s.starts_with(label))
            })
            .unwrap_or_else(|| panic!("Missing menu action: {label}"))
            .0
    };
    let group = format!(
        "{} / {}",
        crate::i18n::t("fake_kind.email"),
        crate::i18n::t("fake_kind.phone")
    );
    let _web = choose(&menu, &crate::i18n::t("report.open"));
    let select = |action, target_node: NodeId| {
        egui::Event::AccessKitActionRequest(ActionRequest {
            action,
            target_node,
            target_tree: TreeId::ROOT,
            data: None,
        })
    };
    frame(vec![select(Action::Click, choose(&menu, &group))]);
    let (choices, request, _) = frame(vec![]);
    assert!(request.is_none());
    assert!(!choices.nodes.iter().any(|(_, node)| {
        node.label()
            .is_some_and(|label| label.contains("wrong@example.org"))
    }));
    let mail = choose(
        &choices,
        &format!("{}: visible@example.org", crate::i18n::t("fake_kind.email")),
    );
    assert_eq!(frame(vec![select(Action::Focus, mail)]).0.focus, mail);
    let enter = egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    assert_eq!(
        frame(vec![enter]).1.as_deref(),
        Some("mailto:visible@example.org")
    );
    frame(vec![egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: false,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    // The user's second explicit action on the same filtered row is a
    // browser request, never a second call or email.
    frame(vec![egui::Event::PointerMoved(point), press(true)]);
    frame(vec![press(false)]);
    let (menu, _, _) = frame(vec![]);
    frame(vec![select(
        Action::Click,
        choose(&menu, &crate::i18n::t("report.open")),
    )]);
    let (sites, request, _) = frame(vec![]);
    assert!(request.is_none());
    let site = choose(&sites, "https://example.org");
    let (_, request, commands) = frame(vec![select(Action::Click, site)]);
    assert!(request.is_none());
    assert_eq!(
        commands
            .iter()
            .filter(
                |c| matches!(c,egui::OutputCommand::OpenUrl(url) if url.url=="https://example.org")
            )
            .count(),
        1
    );

    assert!(table.edits.is_empty());
}

#[test]
fn short_virtual_page_does_not_scroll_on_first_paint() {
    let ctx = egui::Context::default();
    let mut table = scrollable_table();
    table.rows.truncate(100);
    table.total_rows = Some(350);
    let mut state = TableViewState::default();
    state.set_virtual_rows(Some((0, 350)));
    let mut needs_more = false;
    frame_with(
        &ctx,
        &mut table,
        &mut state,
        vec![],
        None,
        |ui, table, state, cx| {
            needs_more = draw_table(ui, table, state, cx).needs_more_rows;
        },
    );
    assert!(
        !needs_more,
        "do not replace the first page before anyone scrolls"
    );
    state.scroll_to_row(99);
    frame_with(
        &ctx,
        &mut table,
        &mut state,
        vec![],
        None,
        |ui, table, state, cx| {
            needs_more = draw_table(ui, table, state, cx).needs_more_rows;
        },
    );
    assert!(
        needs_more,
        "request a new page when the loaded end is reached"
    );

    table.rows.truncate(20);
    state.scroll_y = 0.0;
    state.set_virtual_rows(Some((75, 350)));
    frame_with(
        &ctx,
        &mut table,
        &mut state,
        vec![],
        None,
        |ui, table, state, cx| {
            let action = draw_table(ui, table, state, cx);
            assert!(
                !action.needs_more_rows && !action.needs_previous_rows,
                "a virtual page fitting the viewport stays put without an input"
            );
        },
    );
}
