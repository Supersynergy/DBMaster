//! Data-row rendering: cell paint, hover/selection highlight, inline-edit
//! TextEdit, the per-row right-click context menu, and the formula display.
//! Split out of [`super`] (the 2,300-line table_view.rs) for navigability;
//! no behaviour change.

use egui::{Align2, Color32, CursorIcon, RichText, Sense, Ui, Vec2};

use crate::data::conditional_format::FormatRow;
use crate::data::{CellValue, DataTable, MarkKey, is_numeric_data_type};
use crate::ui::status_bar::format_number;
use crate::ui::toolbar;

use super::{
    DEFAULT_COL_WIDTH, ROW_RESIZE_HANDLE_HEIGHT, TableInteraction, TableViewState, mark_submenu,
};

fn open_cell_link(ui: &Ui, interaction: &mut TableInteraction, url: &str) {
    if let Some(address) = url.strip_prefix('#') {
        interaction.open_sheet_cell = Some(address.to_owned());
    } else if crate::data::links::detect_url(url).is_some() {
        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
    }
}

pub(super) fn draw_data_row_direct(
    ui: &mut Ui,
    painter: &egui::Painter,
    table: &mut DataTable,
    state: &mut TableViewState,
    interaction: &mut TableInteraction,
    cx: &super::PaintCtx<'_>,
    slot: super::RowSlot,
) {
    // Destructured so the body keeps the names it already used. `row_height`
    // and the two row indices vary per row, so they arrive in `slot`; the rest
    // is constant for the whole table and arrives in `cx`.
    let super::PaintCtx {
        colors,
        left_x,
        panel_rect,
        font_size,
        binary_display_mode,
        hidden_columns,
        num_fmt,
        frozen_cols,
        frozen_width,
        show_row_numbers,
        alternating_row_colors,
        negative_numbers_red,
        highlight_edits,
        cell_line_breaks,
        show_invisibles,
        clickable_links,
        image_thumbs,
        readonly,
        cell_history_unavailable,
        folder_compare_labels,
        header_row_unavailable,
        hide_rows_unavailable,
        rows_behind_unavailable,
        is_rainbow_theme,
        search_matches,
        current_match,
        search_matcher,
        conditional_format_rules,
        validation_violations,
        outlier_cells,
        ..
    } = *cx;
    let colors = &colors;
    let super::NumFmtCtx {
        thousands: thousands_separators,
        style: separator_style,
        formats: column_number_formats,
    } = num_fmt;
    let super::RowSlot {
        actual: actual_row,
        display: display_idx,
        y: row_y,
        height: row_height,
    } = slot;
    let is_multi_selected_row = state.selected_rows.contains(&actual_row);
    // Highlight-search backgrounds derived from the theme (translucent so the
    // cell text / row tint stay legible). Only consulted when there are matches.
    let (search_bg, search_bg_active) = crate::ui::search_highlight::highlight_colors(colors);

    let row_bg = if is_multi_selected_row {
        colors.bg_selected
    } else if alternating_row_colors && display_idx.is_multiple_of(2) {
        colors.row_even
    } else {
        colors.row_odd
    };

    let rn_rect = egui::Rect::from_min_size(
        egui::pos2(left_x, row_y),
        Vec2::new(state.row_number_width, row_height),
    );

    let data_area_left = left_x + state.row_number_width;
    let frozen_right = data_area_left + frozen_width;
    // Frozen columns paint inside the fixed band at the left edge of the
    // data area; scrolled columns are clipped to start after it so they
    // slide underneath. With no frozen band both clips collapse to the
    // original single clip.
    let frozen_clip = egui::Rect::from_min_max(
        egui::pos2(
            data_area_left,
            panel_rect.top() + super::header_height(font_size) + 1.0,
        ),
        egui::pos2(frozen_right, panel_rect.bottom()),
    );
    let scrolled_clip = egui::Rect::from_min_max(
        egui::pos2(
            frozen_right,
            panel_rect.top() + super::header_height(font_size) + 1.0,
        ),
        panel_rect.max,
    );

    let mut x_frozen = data_area_left;
    let mut x_scrolled = data_area_left + frozen_width - state.scroll_x;
    let row_count = cx.filtered_rows.len();
    let col_count = table.col_count();
    let format = FormatRow::new(conditional_format_rules, table, actual_row);

    for col_idx in 0..col_count {
        if hidden_columns.contains(&col_idx) {
            // Keep the remaining cells aligned with their header controls.
            if col_idx < frozen_cols {
                x_frozen += super::FOLDED_COL_WIDTH;
            } else {
                x_scrolled += super::FOLDED_COL_WIDTH;
            }
            continue;
        }
        let is_frozen = col_idx < frozen_cols;
        let x = if is_frozen { x_frozen } else { x_scrolled };
        let col_clip = if is_frozen {
            frozen_clip
        } else {
            scrolled_clip
        };
        let col_painter = painter.with_clip_rect(col_clip);
        let region_left = if is_frozen {
            data_area_left
        } else {
            frozen_right
        };
        let w = state
            .col_widths
            .get(col_idx)
            .copied()
            .unwrap_or(DEFAULT_COL_WIDTH);

        let rect = egui::Rect::from_min_size(egui::pos2(x, row_y), Vec2::new(w, row_height));

        if rect.right() >= region_left && rect.left() <= col_clip.right() {
            let is_editing = state
                .editing_cell
                .as_ref()
                .map(|(r, c, _)| *r == actual_row && *c == col_idx)
                .unwrap_or(false);
            // Detect a web link in this cell (non-numeric columns only) so it
            // can be styled as a hyperlink and opened on Ctrl+click. Computed
            // here so both the draw and click blocks can see it. Cheap: skipped
            // entirely when the setting is off.
            let cell_link: Option<String> = if clickable_links {
                table
                    .sheet_link(actual_row, col_idx)
                    .map(str::to_owned)
                    .or_else(|| match table.get(actual_row, col_idx) {
                        Some(crate::data::CellValue::String(text)) => {
                            crate::data::links::cell_url(text, &table.columns[col_idx].name)
                        }
                        _ => None,
                    })
            } else {
                None
            };
            let contacts = if clickable_links && cell_link.is_none() {
                table
                    .get(actual_row, col_idx)
                    .map(|value| {
                        crate::data::contact_links::cell_links(value, &table.columns[col_idx].name)
                    })
                    .unwrap_or_default()
            } else {
                Default::default()
            };
            let contact_link = contacts.direct();
            let is_link = cell_link.is_some() || contact_link.is_some();
            // Same detection for picture addresses. It runs even while
            // thumbnails are off: the cell menu's **View image** stays
            // available, and only an explicit open fetches anything. The
            // URL is kept for the menu and the thumbnail; the viewer
            // re-derives it from (row, col) when it opens.
            let cell_image_url = match table.get(actual_row, col_idx) {
                Some(crate::data::CellValue::String(text)) => {
                    crate::data::links::detect_image_url(text).map(str::to_owned)
                }
                _ => None,
            };
            // Local file the cell text points at (absolute, `~/`, `file://`
            // or relative to the table's own folder). Resolved syntactically;
            // existence is probed only when the context menu opens.
            // A narrow column may show only the picture. Keep both the picture
            // and its hit area inside the cell when a user shrinks the column.
            let thumb_rect = cell_image_url.as_ref().and_then(|_| {
                let px = (image_thumbs.map(|t| t.px).unwrap_or(0) as f32)
                    .min(rect.width() - 18.0)
                    .min(rect.height() - 2.0);
                (px >= 8.0).then(|| {
                    egui::Rect::from_center_size(
                        egui::pos2(rect.left() + 6.0 + px / 2.0, rect.center().y),
                        Vec2::splat(px),
                    )
                })
            });
            let is_selected = state
                .selected_cell
                .map(|(r, c)| r == actual_row && c == col_idx)
                .unwrap_or(false);
            let is_edited = table.is_edited(actual_row, col_idx);
            let is_col_selected = state.selected_cols.contains(&col_idx);
            let is_multi_cell = state.selected_cells.contains(&(actual_row, col_idx));

            // Explicit manual marks win; otherwise a matching conditional-
            // formatting rule colours the cell. Both feed the same downstream
            // background / text-contrast logic, so a conditional colour looks
            // and behaves like a manual mark.
            let mark_color = format
                .fill_colour(table, actual_row, col_idx)
                // A failed data-validation rule paints the cell red. Explicit
                // marks and conditional colours take precedence (they are the
                // user's deliberate choices).
                .or_else(|| {
                    if !validation_violations.is_empty()
                        && validation_violations.contains(&(actual_row, col_idx))
                    {
                        Some(crate::data::MarkColor::Red)
                    } else {
                        None
                    }
                })
                // A detected numeric outlier paints the cell orange. Lowest
                // precedence: manual marks, conditional colours and validation
                // failures all win.
                .or_else(|| {
                    if !outlier_cells.is_empty() && outlier_cells.contains(&(actual_row, col_idx)) {
                        Some(crate::data::MarkColor::Orange)
                    } else {
                        None
                    }
                });
            let is_any_selected =
                is_selected || is_multi_selected_row || is_col_selected || is_multi_cell;
            let is_search_match =
                !search_matches.is_empty() && search_matches.contains(&(actual_row, col_idx));
            let is_current_match = current_match == Some((actual_row, col_idx));
            let custom = matches!(mark_color, Some(crate::data::MarkColor::Custom { .. }));
            let cell_bg = if is_editing {
                colors.bg_primary
            } else if is_any_selected && !custom {
                colors.bg_selected
            } else if let Some(mc) = mark_color {
                colors.mark_color(mc)
            } else if highlight_edits && is_edited {
                colors.bg_edited
            } else {
                row_bg
            };
            col_painter.rect_filled(rect, 0.0, cell_bg);
            // Keep the applied pair visible while the target remains selected.
            if custom && is_any_selected && !is_editing {
                let border = if super::focus_guides::rail_contrast(colors.accent, cell_bg) >= 3.0 {
                    colors.accent
                } else if super::focus_guides::rail_contrast(Color32::WHITE, cell_bg) >= 4.5 {
                    Color32::WHITE
                } else {
                    Color32::BLACK
                };
                col_painter.rect_stroke(rect, 0.0, (1.5, border), egui::StrokeKind::Inside);
            }
            if !is_editing
                && table.columns[col_idx].name == "Prüfstatus Name"
                && let Some(CellValue::String(status)) = table.get(actual_row, col_idx)
            {
                let signal = match status.as_str() {
                    "Ausgangsname im Impressum belegt" | "Im Impressum neu gelesen" => {
                        Some(colors.success)
                    }
                    "Person oder Rolle offen"
                    | "Andere Betreiber-Domain prüfen"
                    | "Impressum nicht eindeutig" => Some(colors.warning),
                    "Kein Name in der Quelle" => Some(colors.text_muted),
                    s if s.starts_with("Abruf fehlgeschlagen") => Some(colors.error),
                    _ => None,
                };
                if let Some(color) = signal {
                    col_painter.line_segment(
                        [
                            rect.left_top() + egui::vec2(2.0, 4.0),
                            rect.left_bottom() + egui::vec2(2.0, -4.0),
                        ],
                        egui::Stroke::new(2.0, color),
                    );
                }
            }

            col_painter.line_segment(
                [rect.right_top(), rect.right_bottom()],
                egui::Stroke::new(0.5_f32, colors.border_subtle),
            );

            if is_editing {
                let mut commit_text: Option<String> = None;
                if let Some((_, _, ref mut buf)) = state.editing_cell {
                    let text_rect = rect.shrink2(Vec2::new(4.0, 2.0));
                    if text_rect.intersects(panel_rect) {
                        let edit_id = ui.id().with(("cell_edit", actual_row, col_idx));
                        let edit = egui::TextEdit::singleline(buf)
                            .id(edit_id)
                            .font(egui::FontId::new(font_size, egui::FontFamily::Monospace))
                            .frame(egui::Frame::NONE)
                            .desired_width(text_rect.width());
                        let edit_response = ui.put(text_rect.intersect(panel_rect), edit);

                        if state.edit_needs_focus {
                            edit_response.request_focus();
                            // Select all text so user can immediately type to replace
                            if let Some(mut te_state) =
                                egui::TextEdit::load_state(ui.ctx(), edit_id)
                            {
                                // A typed start keeps what was typed: the
                                // caret goes behind it, nothing is selected.
                                let end = buf.chars().count();
                                let start = if state.edit_typed { end } else { 0 };
                                let ccursor_range = egui::text::CCursorRange::two(
                                    egui::text::CCursor::new(start),
                                    egui::text::CCursor::new(end),
                                );
                                te_state.cursor.set_char_range(Some(ccursor_range));
                                te_state.store(ui.ctx(), edit_id);
                            }
                            state.edit_needs_focus = false;
                            state.edit_typed = false;
                        }

                        if edit_response.lost_focus() {
                            commit_text = Some(buf.clone());
                            // Enter goes on to the row below, so a column of
                            // values is typed without touching the mouse.
                            state.advance_after_edit =
                                ui.input(|i| i.key_pressed(egui::Key::Enter));
                        }
                    }
                }
                if let Some(new_text) = commit_text {
                    if commit_cell_text(table, actual_row, col_idx, new_text, binary_display_mode) {
                        state.invalidate_row_heights();
                    }
                    state.editing_cell = None;
                }
            } else {
                if let Some(value) = table.get(actual_row, col_idx) {
                    // Numeric columns honour the global thousand-separator
                    // setting and any per-column rounding format (display
                    // only). A number stored in a non-numeric column reads as
                    // text and is left unformatted, matching the alignment /
                    // colour logic below.
                    let col_numeric = table
                        .columns
                        .get(col_idx)
                        .is_some_and(|c| is_numeric_data_type(&c.data_type));
                    let display_text = if col_numeric {
                        crate::data::num_format::format_cell_number(
                            value,
                            column_number_formats.get(&col_idx).copied(),
                            thousands_separators,
                            separator_style,
                        )
                        .unwrap_or_else(|| value.display_with_binary_mode(binary_display_mode))
                    } else {
                        value.display_with_binary_mode(binary_display_mode)
                    };
                    // Imported shop titles may contain HTML copied from the source website.
                    // Decode only their preview; editing and copying retain the workbook value.
                    let display_text = if !show_invisibles
                        && display_text.contains('&')
                        && table
                            .columns
                            .get(col_idx)
                            .is_some_and(|col| col.name == "Shop / Anbieter laut Quelle")
                    {
                        match quick_xml::escape::unescape_with(&display_text, |entity| match entity
                        {
                            "auml" => Some("ä"),
                            "ouml" => Some("ö"),
                            "uuml" => Some("ü"),
                            "Auml" => Some("Ä"),
                            "Ouml" => Some("Ö"),
                            "Uuml" => Some("Ü"),
                            "szlig" => Some("ß"),
                            "nbsp" => Some(" "),
                            other => quick_xml::escape::resolve_xml_entity(other),
                        }) {
                            Ok(text) => text.into_owned(),
                            Err(_) => display_text,
                        }
                    } else {
                        display_text
                    };
                    let is_negative = match value {
                        crate::data::CellValue::Int(n) => *n < 0,
                        crate::data::CellValue::Float(f) => *f < 0.0,
                        _ => false,
                    };
                    // Color picks both the cell variant *and* the column type: a
                    // numeric value sitting in a string column is conceptually
                    // text - render it the same way as a real string so the
                    // column reads uniformly. The variant alone isn't enough.
                    let col_numeric_for_color = table
                        .columns
                        .get(col_idx)
                        .is_some_and(|c| is_numeric_data_type(&c.data_type));
                    let text_color = if let Some(crate::data::MarkColor::Custom {
                        text: [r, g, b],
                        ..
                    }) = mark_color
                    {
                        Color32::from_rgb(r, g, b)
                    } else if is_any_selected || mark_color.is_some() {
                        // Selection backgrounds in most themes are a translucent
                        // tint of the same hue family as `accent`, so a numeric
                        // cell painted with the accent color disappears the
                        // moment it gets selected. Mark backgrounds are saturated
                        // tints that swallow accent-colored numeric text the
                        // same way. Fall back to a high-contrast text color
                        // whenever the cell has any colored background.
                        //
                        // Rainbow easter-egg theme: `colors.text_primary`
                        // cycles through HSV hues every frame and can collide
                        // with the mark fill at unpredictable moments. Pin
                        // the text colour to white (black on pale-yellow
                        // marks) so the cell stays readable.
                        if is_rainbow_theme {
                            if mark_color.map(|c| c.needs_dark_text()).unwrap_or(false) {
                                Color32::BLACK
                            } else {
                                Color32::WHITE
                            }
                        } else {
                            colors.text_primary
                        }
                    } else {
                        match value {
                            crate::data::CellValue::Null => colors.text_muted,
                            crate::data::CellValue::Int(_) | crate::data::CellValue::Float(_)
                                if col_numeric_for_color =>
                            {
                                if negative_numbers_red && is_negative {
                                    Color32::from_rgb(0xef, 0x44, 0x44)
                                } else {
                                    colors.accent
                                }
                            }
                            crate::data::CellValue::Bool(_) => colors.warning,
                            crate::data::CellValue::Nested(_) => colors.text_secondary,
                            _ => colors.text_primary,
                        }
                    };
                    // Link cells read in the theme's hyperlink colour, unless a
                    // selection / mark background needs the high-contrast colour
                    // already chosen above.
                    let text_color = if is_link && !(is_any_selected || mark_color.is_some()) {
                        ui.visuals().hyperlink_color
                    } else {
                        text_color
                    };

                    // A thumbnail takes the left of the cell; the address
                    // text starts right of it so neither covers the other.
                    let text_rect = if let Some(tr) = thumb_rect {
                        egui::Rect::from_min_max(
                            egui::pos2(tr.right() + 6.0, rect.top()),
                            egui::pos2(rect.right() - 6.0, rect.bottom()),
                        )
                    } else {
                        rect.shrink2(Vec2::new(6.0, 0.0))
                    };
                    let cell_clip = egui::Rect::from_min_max(
                        egui::pos2(rect.left() + 2.0, rect.top()),
                        egui::pos2(rect.right() - 2.0, rect.bottom()),
                    )
                    .intersect(col_clip);

                    let invisibles = show_invisibles
                        && matches!(value, crate::data::CellValue::String(_))
                        && crate::ui::invisibles::has_invisibles(&display_text);
                    // A match marks only the text it matched, as in any
                    // editor. Where the drawn text is not the value's (a
                    // grouped number, invisible-character markers) the match
                    // cannot be placed, so the whole cell is tinted instead,
                    // translucent so the row tint, mark or edit colour shows
                    // through, and not under a selection, which already marks
                    // the cell.
                    let match_ranges = match search_matcher {
                        Some(m) if is_search_match && !invisibles => m.find_ranges(&display_text),
                        _ => Vec::new(),
                    };
                    let (hl, hl_active) = if is_current_match {
                        (search_bg_active, search_bg_active)
                    } else {
                        (search_bg, search_bg_active)
                    };
                    if is_search_match && match_ranges.is_empty() && !is_any_selected {
                        col_painter.rect_filled(rect, 0.0, hl);
                    }
                    let mark_matches = |job: &mut egui::text::LayoutJob| {
                        crate::ui::search_highlight::apply_highlight(
                            job,
                            &match_ranges,
                            None,
                            hl,
                            hl_active,
                        );
                    };

                    let cell_font = if matches!(value, CellValue::String(_))
                        && !col_numeric
                        && !cell_line_breaks
                    {
                        egui::FontId::proportional(font_size)
                    } else {
                        egui::FontId::monospace(font_size)
                    };
                    let mut job = if invisibles {
                        // Show invisible characters: every space, tab and
                        // zero-width character drawn as an ASCII marker, the
                        // suspicious ones on the warning colour.
                        let mut job = crate::ui::invisibles::invisibles_job(
                            &display_text,
                            egui::FontId::new(font_size, egui::FontFamily::Monospace),
                            text_color,
                            colors.text_muted,
                            colors.warning.gamma_multiply(0.35),
                        );
                        if cell_line_breaks {
                            job.wrap.max_width = text_rect.width();
                            job.wrap.break_anywhere = true;
                        }
                        job
                    } else if is_link {
                        // Underline link cells so the hyperlink affordance is
                        // visible. Built as a LayoutJob because the plain
                        // painter.layout helpers cannot carry an underline.
                        let mut job = egui::text::LayoutJob::default();
                        job.wrap.max_width = if cell_line_breaks {
                            text_rect.width()
                        } else {
                            f32::INFINITY
                        };
                        job.wrap.break_anywhere = cell_line_breaks;
                        job.append(
                            &display_text,
                            0.0,
                            egui::TextFormat {
                                font_id: cell_font,
                                color: text_color,
                                underline: egui::Stroke::new(1.0_f32, text_color),
                                ..Default::default()
                            },
                        );
                        mark_matches(&mut job);
                        job
                    } else if cell_line_breaks {
                        // `break_anywhere`, not egui's default: it breaks only
                        // at whitespace, and a minified JSON blob (a `Nested`
                        // cell is stored minified) has none - so the value ran
                        // on to the first space, far past the column edge,
                        // which reads as "it does not break". Now the break
                        // lands exactly at the column edge.
                        let mut job = egui::text::LayoutJob::simple(
                            display_text,
                            cell_font,
                            text_color,
                            text_rect.width(),
                        );
                        job.wrap.break_anywhere = true;
                        mark_matches(&mut job);
                        job
                    } else {
                        let mut job = egui::text::LayoutJob::simple(
                            display_text,
                            cell_font,
                            text_color,
                            text_rect.width(),
                        );
                        mark_matches(&mut job);
                        job
                    };
                    if !cell_line_breaks {
                        job.wrap =
                            egui::text::TextWrapping::truncate_at_width(text_rect.width().max(1.0));
                    }
                    let galley = painter.layout_job(job);
                    let col_is_numeric = table
                        .columns
                        .get(col_idx)
                        .is_some_and(|c| crate::data::is_right_aligned_type(&c.data_type));
                    let x = if col_is_numeric {
                        text_rect.right() - galley.size().x
                    } else {
                        text_rect.left()
                    };
                    painter.with_clip_rect(cell_clip).galley(
                        egui::pos2(x, text_rect.center().y - galley.size().y / 2.0),
                        galley,
                        Color32::TRANSPARENT,
                    );

                    // The picture itself: cached texture when it arrived,
                    // a quiet frame while the worker fetches, an empty
                    // frame marked with the failure when it did not.
                    if let (Some(thumbs), Some(tr)) = (image_thumbs, thumb_rect) {
                        let url = cell_image_url.as_deref().unwrap_or_default();
                        thumbs.cache.request(ui.ctx(), url);
                        let frame = tr.shrink(1.0);
                        painter.with_clip_rect(cell_clip).rect_stroke(
                            frame,
                            3.0,
                            egui::Stroke::new(1.0, colors.border),
                            egui::StrokeKind::Inside,
                        );
                        if let Some(tex) = thumbs.cache.texture(url) {
                            let size = tex.size_vec2();
                            let scale = (frame.width() / size.x.max(size.y)).min(1.0);
                            let draw = egui::Rect::from_center_size(frame.center(), size * scale);
                            painter.with_clip_rect(cell_clip).image(
                                tex.id(),
                                draw,
                                egui::Rect::from_min_max(
                                    egui::pos2(0.0, 0.0),
                                    egui::pos2(1.0, 1.0),
                                ),
                                Color32::WHITE,
                            );
                        } else if thumbs.cache.failure(url).is_some() {
                            painter.with_clip_rect(cell_clip).text(
                                frame.center(),
                                egui::Align2::CENTER_CENTER,
                                "!",
                                egui::FontId::new(font_size * 0.8, egui::FontFamily::Monospace),
                                colors.error,
                            );
                        }
                    }
                }
            }

            // Cell interactions (left click + right click). Skipped for the cell
            // currently being edited so the inline TextEdit owns clicks - without
            // this, clicking to reposition the caret hits the cell's own
            // `response.clicked()` arm, which sets `editing_cell = None` and exits
            // edit mode. Editing still commits on real focus loss (Enter / Esc /
            // clicking a different cell, whose own interaction stays active).
            if !is_editing && rect.intersects(panel_rect) {
                let interact_rect = rect.intersect(col_clip);
                let response = ui.interact(
                    interact_rect,
                    ui.id().with(("cell", actual_row, col_idx)),
                    Sense::click(),
                );
                // The formula behind the value, for a cell that still has one.
                // On hover rather than in the grid: the value is what you are
                // reading, the formula is only why it says that.
                let response = match table.formula(actual_row, col_idx) {
                    Some(f) => {
                        let f = f.to_string();
                        response.on_hover_text(f)
                    }
                    None => response,
                };
                // What this particular value means, for a column whose cells
                // are labels rather than data (the quality report's two
                // verdicts). The header says what the column measures; this
                // says what the answer in front of you is telling you.
                let response = match cell_tooltip(state, table, actual_row, col_idx) {
                    Some(tip) => response.on_hover_text(tip),
                    None => response,
                };

                // The thumbnail is a hotspot inside the cell's single
                // interact, not a second widget on top of it: overlapping
                // interacts hand the click to whichever egui resolves as
                // top, which made the picture area dead for left clicks
                // and swallowed the context menu on it. One widget keeps
                // click, right-click and double-click consistent.
                let tr_clipped = thumb_rect.map(|tr| tr.intersect(col_clip));
                let pointer = ui.ctx().pointer_hover_pos();
                let over_thumb = tr_clipped.is_some_and(|trc| {
                    response.hovered() && pointer.is_some_and(|p| trc.contains(p))
                });
                let response = if over_thumb {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    let badge = egui::Rect::from_min_size(
                        tr_clipped.unwrap().right_top() + Vec2::new(-19.0, 3.0),
                        egui::vec2(16.0, 16.0),
                    );
                    let p = ui.painter().with_clip_rect(col_clip);
                    p.circle_filled(
                        badge.center(),
                        8.0,
                        ui.visuals().panel_fill.gamma_multiply(0.9),
                    );
                    crate::ui::icons::paint_icon(
                        &p,
                        badge.shrink(3.0),
                        crate::ui::icons::Icon::ZoomIn,
                        ui.visuals().strong_text_color(),
                    );
                    response.on_hover_text(format!(
                        "{}\n{}",
                        cell_image_url.clone().unwrap_or_default(),
                        crate::i18n::t("imgview.thumb_hint")
                    ))
                } else if let Some(url) = cell_link
                    .as_deref()
                    .or_else(|| contact_link.map(|link| link.uri.as_str()))
                {
                    if response.hovered() && ui.input(|i| i.modifiers.command) {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    let click = crate::i18n::t("settings.caret_click_ctrl");
                    let click = if cfg!(target_os = "macos") {
                        click.replace("Ctrl", "⌘")
                    } else {
                        click
                    };
                    response.on_hover_text(format!(
                        "{click} · {}\n{url}",
                        crate::i18n::t("report.open")
                    ))
                } else {
                    response
                };
                if response.clicked() {
                    let on_thumb = tr_clipped.is_some_and(|trc| {
                        response
                            .interact_pointer_pos()
                            .is_some_and(|p| trc.contains(p))
                    });
                    // A click on the thumbnail opens the image viewer; a
                    // click anywhere else keeps its usual meaning.
                    if on_thumb {
                        interaction.ctx_view_image = Some((actual_row, col_idx));
                    } else {
                        let modifiers = ui.input(|i| i.modifiers);
                        state.editing_cell = None;
                        if modifiers.command && is_link {
                            // Ctrl/Cmd+click on a link cell opens the URL and takes
                            // precedence over the disjoint multi-select toggle for
                            // that cell. Selection is left as it was.
                            if let Some(url) = &cell_link {
                                open_cell_link(ui, interaction, url);
                            } else if let Some(link) = contact_link {
                                interaction.open_contact = Some(link.uri.clone());
                            }
                        } else if modifiers.command {
                            // Ctrl/Cmd+click toggles the clicked cell in the
                            // disjoint multi-cell selection. Promote the prior
                            // single `selected_cell` into the set on the first
                            // toggle so the original anchor isn't lost.
                            if let Some(prev) = state.selected_cell
                                && state.selected_cells.is_empty()
                            {
                                state.selected_cells.insert(prev);
                            }
                            let target = (actual_row, col_idx);
                            if state.selected_cells.contains(&target) {
                                state.selected_cells.remove(&target);
                            } else {
                                state.selected_cells.insert(target);
                            }
                            // Keyboard navigation should continue from the most
                            // recent click even when we just removed it.
                            state.selected_cell = Some(target);
                            // Disjoint cell selection lives separately from row /
                            // column selection - drop those so the precedence is
                            // unambiguous.
                            state.selected_rows.clear();
                            state.selected_cols.clear();
                            state.selection_anchor_display = None;
                        } else {
                            state.selected_cell = Some((actual_row, col_idx));
                            // Plain click resets to a single-cell selection.
                            state.selected_rows.clear();
                            state.selected_cols.clear();
                            state.selected_cells.clear();
                            state.selection_anchor_display = None;
                        }
                    }
                }
                // Double-click on an image cell opens the viewer once
                // viewing is the cell's main job: always in read-only mode
                // (double-click has no edit to win against there) and when
                // a thumbnail already makes the address a picture. With
                // thumbnails off and edits allowed it still starts editing.
                if response.double_clicked() {
                    if cell_image_url.is_some() && (readonly || thumb_rect.is_some()) {
                        interaction.ctx_view_image = Some((actual_row, col_idx));
                    } else if !readonly {
                        state.selected_cell = Some((actual_row, col_idx));
                        let current_text = table
                            .get(actual_row, col_idx)
                            .map(|v| v.display_with_binary_mode(binary_display_mode))
                            .unwrap_or_default();
                        state.editing_cell = Some((actual_row, col_idx, current_text));
                        state.edit_needs_focus = true;
                    }
                }

                // Right-click context menu on cell
                response.context_menu(|ui| {
                    state.selected_cell = Some((actual_row, col_idx));
                    if !contacts.items.is_empty() {
                        egui::ScrollArea::vertical()
                            .max_height(210.0)
                            .id_salt("lead_contacts")
                            .show(ui, |ui| {
                                for link in &contacts.items {
                                    if ui
                                        .button(link.action_label())
                                        .on_hover_text(format!(
                                            "{}\n{}",
                                            crate::i18n::t("report.open"),
                                            link.uri
                                        ))
                                        .clicked()
                                    {
                                        interaction.open_contact = Some(link.uri.clone());
                                        ui.close();
                                    }
                                }
                            });
                        ui.separator();
                    }
                    if let Some(url) = &cell_link {
                        if ui
                            .add(crate::ui::icons::action_button("report.open"))
                            .on_hover_text(url)
                            .clicked()
                        {
                            open_cell_link(ui, interaction, url);
                            ui.close();
                        }
                        ui.separator();
                    }
                    if readonly {
                        ui.weak(crate::i18n::t("context_menu.header_row_readonly"));
                        ui.separator();
                    }

                    if ui
                        .add_enabled(!readonly, crate::ui::icons::action_button("menu.edit"))
                        .clicked()
                    {
                        let text = table
                            .get(actual_row, col_idx)
                            .map(|v| v.display_with_binary_mode(binary_display_mode))
                            .unwrap_or_default();
                        state.editing_cell = Some((actual_row, col_idx, text));
                        state.edit_needs_focus = true;
                        ui.close();
                    }
                    let value = super::cell_filter_value(
                        table,
                        actual_row,
                        col_idx,
                        state.facet_external && !state.facet_from_file,
                    );
                    let why = value.as_ref().err().map(|key| crate::i18n::t(key));
                    if crate::ui::menu_entry::keyed_menu_entry(
                        ui,
                        "dialog.vf_filter_to_value",
                        &crate::i18n::t("facet.from_cell_hint"),
                        why.as_deref(),
                    ) && let Ok(value) = value
                    {
                        interaction.facet_result = Some(super::FacetPopupResult {
                            col: col_idx,
                            allowed: [value.to_string()].into(),
                            cleared: false,
                        });
                        ui.close();
                    }
                    let colour = super::cell_filter_colour(
                        table,
                        conditional_format_rules,
                        actual_row,
                        col_idx,
                        state.colour_filter_incomplete,
                    );
                    let why = colour.as_ref().err().map(|key| crate::i18n::t(key));
                    if crate::ui::menu_entry::keyed_menu_entry(
                        ui,
                        "facet.by_colour",
                        &crate::i18n::t("facet.by_colour_hint"),
                        why.as_deref(),
                    ) && let Ok(colour) = colour
                    {
                        interaction.colour_filter = Some((col_idx, colour));
                        ui.close();
                    }
                    let why = super::pivot_source_unavailable(state, table, col_idx);
                    if crate::ui::menu_entry::keyed_menu_entry(
                        ui,
                        "pivot.show_source",
                        &crate::i18n::t("pivot.show_source_hint"),
                        why.map(crate::i18n::t).as_deref(),
                    ) {
                        interaction.pivot_source = Some((actual_row, col_idx));
                        ui.close();
                    }
                    // --- Copy / Cut / Paste ---
                    ui.label(
                        RichText::new(crate::i18n::t("context_menu.sec_clipboard"))
                            .strong()
                            .size(11.0),
                    );
                    if ui
                        .add(crate::ui::icons::action_button("header.copy"))
                        .clicked()
                    {
                        interaction.ctx_copy = true;
                        ui.close();
                    }
                    if let Some(f) = crate::ui::copy_as::copy_as_menu(ui, None) {
                        interaction.ctx_copy_as = Some(f);
                    }
                    let few = state.selected_cols.is_empty() && state.selected_cells.len() < 2;
                    let resp = ui.add_enabled(
                        !readonly && !few,
                        egui::Button::new(crate::i18n::t("edit_menu.fill_series")),
                    );
                    let resp = if readonly {
                        resp.on_disabled_hover_text(crate::i18n::t(
                            "context_menu.header_row_readonly",
                        ))
                    } else if few {
                        resp.on_disabled_hover_text(crate::i18n::t("greyed.need_two_cells"))
                    } else {
                        resp.on_hover_text(crate::i18n::t("edit_menu.fill_series_hint"))
                    };
                    if resp.clicked() {
                        interaction.ctx_fill_series = true;
                        ui.close();
                    }
                    if ui
                        .add_enabled(!readonly, crate::ui::icons::action_button("header.cut"))
                        .clicked()
                    {
                        interaction.ctx_cut = true;
                        ui.close();
                    }
                    if ui
                        .add_enabled(!readonly, crate::ui::icons::action_button("header.paste"))
                        .clicked()
                    {
                        interaction.ctx_paste = true;
                        ui.close();
                    }
                    ui.separator();

                    // --- Mark ---
                    // Honour the current multi-selection: if the right-clicked
                    // cell is part of the active selection, colour the whole
                    // selection (rows > columns > free cells > single cell -
                    // same precedence Ctrl+M uses). Outside the selection,
                    // mark only the clicked cell.
                    let cell_anchor = MarkKey::Cell(actual_row, col_idx);
                    let inside_cells = state.selected_cells.contains(&(actual_row, col_idx));
                    let inside_rows = state.selected_rows.contains(&actual_row);
                    let inside_cols = state.selected_cols.contains(&col_idx);
                    let mark_keys: Vec<MarkKey> = if inside_rows && !state.selected_rows.is_empty()
                    {
                        let mut rs: Vec<usize> = state.selected_rows.iter().copied().collect();
                        rs.sort_unstable();
                        rs.into_iter().map(MarkKey::Row).collect()
                    } else if inside_cols && !state.selected_cols.is_empty() {
                        let mut cs: Vec<usize> = state.selected_cols.iter().copied().collect();
                        cs.sort_unstable();
                        cs.into_iter().map(MarkKey::Column).collect()
                    } else if inside_cells && !state.selected_cells.is_empty() {
                        let mut cs: Vec<(usize, usize)> =
                            state.selected_cells.iter().copied().collect();
                        cs.sort_unstable();
                        cs.into_iter().map(|(r, c)| MarkKey::Cell(r, c)).collect()
                    } else {
                        vec![cell_anchor.clone()]
                    };
                    mark_submenu(ui, mark_keys, &cell_anchor, table, interaction);
                    ui.separator();

                    ui.label(
                        RichText::new(crate::i18n::t("context_menu.sec_row"))
                            .strong()
                            .size(11.0),
                    );
                    if ui
                        .add_enabled(
                            !readonly,
                            crate::ui::icons::action_button("edit_menu.insert_row"),
                        )
                        .clicked()
                    {
                        interaction.ctx_insert_row = true;
                        ui.close();
                    }
                    if ui
                        .add_enabled(
                            !readonly,
                            crate::ui::icons::action_button("edit_menu.delete_row"),
                        )
                        .clicked()
                    {
                        interaction.ctx_delete_row = true;
                        ui.close();
                    }
                    hide_row_entry(
                        ui,
                        &state.selected_rows,
                        interaction,
                        actual_row,
                        hide_rows_unavailable,
                    );
                    if super::header::move_entry(
                        ui,
                        "edit_menu.move_row_up",
                        readonly,
                        display_idx == 0,
                        "greyed.row_first",
                    ) {
                        interaction.ctx_move_row_up = true;
                        ui.close();
                    }
                    if super::header::move_entry(
                        ui,
                        "edit_menu.move_row_down",
                        readonly,
                        display_idx + 1 >= row_count,
                        "greyed.row_last",
                    ) {
                        interaction.ctx_move_row_down = true;
                        ui.close();
                    }
                    header_row_entry(
                        ui,
                        &state.selected_rows,
                        interaction,
                        actual_row,
                        header_row_unavailable,
                    );

                    ui.separator();
                    ui.label(
                        RichText::new(crate::i18n::t("context_menu.sec_column"))
                            .strong()
                            .size(11.0),
                    );
                    if ui
                        .add_enabled(
                            !readonly,
                            crate::ui::icons::action_button("context_menu.rename_column"),
                        )
                        .clicked()
                    {
                        state.editing_col_name =
                            Some((col_idx, table.columns[col_idx].name.clone()));
                        state.edit_col_needs_focus = true;
                        ui.close();
                    }
                    if ui
                        .add_enabled(
                            !readonly,
                            crate::ui::icons::action_button("toolbar.insert_column"),
                        )
                        .clicked()
                    {
                        interaction.header_col_clicked = Some(col_idx);
                        interaction.ctx_insert_column = true;
                        ui.close();
                    }
                    let delete_cols = super::header::clicked_columns(state, col_idx);
                    if ui
                        .add_enabled(
                            !readonly,
                            egui::Button::new(crate::i18n::t(super::header::delete_label(
                                &delete_cols,
                            ))),
                        )
                        .clicked()
                    {
                        interaction.ctx_delete_columns = delete_cols;
                        ui.close();
                    }
                    if super::header::move_entry(
                        ui,
                        "edit_menu.move_col_left",
                        readonly,
                        col_idx == 0,
                        "greyed.col_first",
                    ) {
                        interaction.ctx_move_col_left = true;
                        ui.close();
                    }
                    if super::header::move_entry(
                        ui,
                        "edit_menu.move_col_right",
                        readonly,
                        col_idx + 1 >= col_count,
                        "greyed.col_last",
                    ) {
                        interaction.ctx_move_col_right = true;
                        ui.close();
                    }

                    ui.separator();
                    ui.label(
                        RichText::new(crate::i18n::t("context_menu.sec_sort"))
                            .strong()
                            .size(11.0),
                    );
                    if ui
                        .add(crate::ui::icons::action_button("header.sort_az"))
                        .clicked()
                    {
                        interaction.sort_rows_asc_by = Some(col_idx);
                        ui.close();
                    }
                    if ui
                        .add(crate::ui::icons::action_button("header.sort_za"))
                        .clicked()
                    {
                        interaction.sort_rows_desc_by = Some(col_idx);
                        ui.close();
                    }

                    ui.separator();
                    if ui
                        .add(crate::ui::icons::action_button("bookmarks.add"))
                        .on_hover_text(crate::i18n::t("bookmarks.add_hint"))
                        .clicked()
                    {
                        interaction.ctx_add_bookmark = true;
                        ui.close();
                    }

                    ui.separator();
                    // Parse-in-new-tab submenu - mirrors the Edit menu
                    // entry so the user can launch the modal from
                    // wherever the cell they care about lives.
                    ui.menu_button(crate::i18n::t("edit_menu.parse_in_new_tab"), |ui| {
                        if ui.button(crate::i18n::t("edit_menu.scope_cell")).clicked() {
                            interaction.ctx_parse_in_new_tab = Some(toolbar::ParseScope::Cell {
                                row: actual_row,
                                col: col_idx,
                            });
                            ui.close();
                        }
                        if ui.button(crate::i18n::t("edit_menu.scope_row")).clicked() {
                            interaction.ctx_parse_in_new_tab =
                                Some(toolbar::ParseScope::Row { row: actual_row });
                            ui.close();
                        }
                        if ui
                            .button(crate::i18n::t("edit_menu.scope_column"))
                            .clicked()
                        {
                            interaction.ctx_parse_in_new_tab =
                                Some(toolbar::ParseScope::Column { col: col_idx });
                            ui.close();
                        }
                        if ui.button(crate::i18n::t("edit_menu.scope_table")).clicked() {
                            interaction.ctx_parse_in_new_tab = Some(toolbar::ParseScope::Table);
                            ui.close();
                        }
                    });
                    if crate::ui::menu_entry::keyed_menu_entry(
                        ui,
                        "binview.menu",
                        &crate::i18n::t("binview.menu_hint"),
                        (!matches!(table.get(actual_row, col_idx), Some(CellValue::Binary(_))))
                            .then(|| crate::i18n::t("greyed.need_binary"))
                            .as_deref(),
                    ) {
                        interaction.ctx_view_binary = Some((actual_row, col_idx));
                        ui.close();
                    }
                    if crate::ui::menu_entry::keyed_menu_entry(
                        ui,
                        "imgview.menu",
                        &crate::i18n::t("imgview.menu_hint"),
                        cell_image_url
                            .is_none()
                            .then(|| crate::i18n::t("imgview.no_image_cell"))
                            .as_deref(),
                    ) {
                        interaction.ctx_view_image = Some((actual_row, col_idx));
                        ui.close();
                    }
                    let import_unavailable = if readonly {
                        Some("context_menu.header_row_readonly")
                    } else if table.format_name.as_deref() != Some("SQLite")
                        || table.source_path.is_none()
                    {
                        Some("imgview.import_sqlite_only")
                    } else {
                        None
                    };
                    if crate::ui::menu_entry::keyed_menu_entry(
                        ui,
                        "imgview.import",
                        &crate::i18n::t("imgview.import_hint"),
                        import_unavailable.map(crate::i18n::t).as_deref(),
                    ) {
                        interaction.ctx_import_image = Some((actual_row, col_idx));
                        ui.close();
                    }
                    // Worked out here, while the menu is open, never for
                    // every cell on every frame.
                    let cell_file = crate::data::links::cell_file_path(table, actual_row, col_idx);
                    cell_file_menu(ui, cell_file.as_deref(), actual_row, col_idx, interaction);
                    if crate::ui::menu_entry::menu_entry(
                        ui,
                        &crate::i18n::t("context_menu.rows_behind"),
                        &crate::i18n::t("context_menu.rows_behind_hint"),
                        rows_behind_unavailable(table, actual_row, col_idx).as_deref(),
                    ) {
                        interaction.ctx_rows_behind = Some((actual_row, col_idx));
                        ui.close();
                    }
                    if let Some(labels) = folder_compare_labels {
                        compare_files_entry(ui, table, actual_row, labels, interaction);
                        ui.separator();
                    }
                    let history = ui.add_enabled(
                        cell_history_unavailable.is_none(),
                        crate::ui::icons::action_button("context_menu.cell_history"),
                    );
                    if history
                        .on_hover_text(crate::i18n::t("context_menu.cell_history_hint"))
                        .on_disabled_hover_text(cell_history_unavailable.unwrap_or_default())
                        .clicked()
                    {
                        interaction.ctx_cell_history = Some((actual_row, col_idx));
                        ui.close();
                    }
                });
            }
        }

        if is_frozen {
            x_frozen += w;
        } else {
            x_scrolled += w;
        }
    }

    // Row number (pinned) - clickable for row selection
    if !show_row_numbers {
        return;
    }
    let rn_bg = if is_multi_selected_row {
        colors.bg_selected
    } else {
        colors.row_number_bg
    };
    painter.rect_filled(rn_rect, 0.0, rn_bg);
    if !readonly {
        for dy in [-3.5, 0.0, 3.5] {
            for dx in [6.0, 10.0] {
                painter.circle_filled(
                    egui::pos2(rn_rect.left() + dx, rn_rect.center().y + dy),
                    1.2,
                    colors.text_muted,
                );
            }
        }
    }
    let rn_font = egui::FontId::new((font_size * 0.85).round(), egui::FontFamily::Monospace);
    let seq_w = state.seq_number_width;
    if seq_w > 0.0 {
        // Two sub-columns: original row number (left) | sequential 1..N (right).
        let orig_w = (rn_rect.width() - seq_w).max(0.0);
        let orig_rect = egui::Rect::from_min_size(rn_rect.min, Vec2::new(orig_w, rn_rect.height()));
        let seq_rect = egui::Rect::from_min_size(
            egui::pos2(rn_rect.left() + orig_w, rn_rect.top()),
            Vec2::new(seq_w, rn_rect.height()),
        );
        painter.text(
            orig_rect.center(),
            Align2::CENTER_CENTER,
            format_number(actual_row + 1 + table.row_offset),
            rn_font.clone(),
            colors.row_number_text,
        );
        // Thin separator between the two numbers.
        painter.line_segment(
            [
                egui::pos2(seq_rect.left(), rn_rect.top() + 2.0),
                egui::pos2(seq_rect.left(), rn_rect.bottom() - 2.0),
            ],
            egui::Stroke::new(1.0_f32, colors.border),
        );
        painter.text(
            seq_rect.center(),
            Align2::CENTER_CENTER,
            format_number(display_idx + 1),
            rn_font,
            colors.text_muted,
        );
    } else {
        painter.text(
            rn_rect.center(),
            Align2::CENTER_CENTER,
            format_number(actual_row + 1 + table.row_offset),
            rn_font,
            colors.row_number_text,
        );
    }

    // Row number click interaction. The top and bottom edges belong to the
    // resize seams (this row's and the one above), the way a column header
    // keeps clear of its handle: a click rect over the seam would be hovered
    // alongside it and its pointing hand, set later, would win the cursor.
    if rn_rect.intersects(panel_rect) {
        let rn_interact_rect = rn_rect
            .shrink2(Vec2::new(0.0, ROW_RESIZE_HANDLE_HEIGHT * 0.5))
            .intersect(panel_rect);
        let rn_response = ui.interact(
            rn_interact_rect,
            ui.id().with(("row_num", actual_row)),
            if readonly {
                Sense::click()
            } else {
                Sense::click_and_drag()
            },
        );
        if !readonly {
            if rn_response.hovered() {
                rn_response
                    .clone()
                    .on_hover_text(crate::i18n::t("edit_menu.move_row_drag_hint"));
                ui.ctx().set_cursor_icon(CursorIcon::Grab);
            }
            if rn_response.drag_started_by(egui::PointerButton::Primary) {
                state.dragging_row = Some(actual_row);
            }
            if let Some(from) = state.dragging_row {
                let body_top = panel_rect.top() + super::header_height(font_size);
                let drop_rect = egui::Rect::from_min_max(
                    egui::pos2(panel_rect.left(), rn_rect.top().max(body_top)),
                    egui::pos2(
                        panel_rect.right(),
                        rn_rect.bottom().min(panel_rect.bottom()),
                    ),
                );
                if ui.rect_contains_pointer(drop_rect)
                    && let Some(pointer) = ui.input(|i| i.pointer.interact_pos())
                {
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                    let after = pointer.y > rn_rect.center().y;
                    let to = row_drop_index(from, actual_row, after);
                    if from != to {
                        let y = if after {
                            rn_rect.bottom()
                        } else {
                            rn_rect.top()
                        };
                        painter.line_segment(
                            [
                                egui::pos2(panel_rect.left(), y),
                                egui::pos2(panel_rect.right(), y),
                            ],
                            egui::Stroke::new(3.0, colors.accent),
                        );
                        if ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary)) {
                            interaction.row_drag_move = Some((from, to));
                            state.dragging_row = None;
                        }
                    }
                }
            }
        } else if rn_response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }

        if rn_response.clicked() {
            let modifiers = ui.input(|i| i.modifiers);
            if modifiers.command {
                // Toggle this row in the multi-selection
                if state.selected_rows.contains(&actual_row) {
                    state.selected_rows.remove(&actual_row);
                } else {
                    state.selected_rows.insert(actual_row);
                }
            } else if modifiers.shift && !state.selected_rows.is_empty() {
                // Range select
                let min_row = *state.selected_rows.iter().min().unwrap();
                let max_row = *state.selected_rows.iter().max().unwrap();
                let range_start = min_row.min(actual_row);
                let range_end = max_row.max(actual_row);
                state.selected_rows.clear();
                for r in range_start..=range_end {
                    state.selected_rows.insert(r);
                }
            } else {
                // Exclusive row selection
                state.selected_rows.clear();
                state.selected_rows.insert(actual_row);
                state.selected_cols.clear();
                state.selected_cells.clear();
            }
            state.selected_cell =
                Some((actual_row, state.selected_cell.map(|(_, c)| c).unwrap_or(0)));
            state.editing_cell = None;
        }

        // Right-click context menu on row number
        rn_response.context_menu(|ui| {
            if clickable_links {
                draw_row_links(ui, table, actual_row, interaction);
            }
            state.selected_cell =
                Some((actual_row, state.selected_cell.map(|(_, c)| c).unwrap_or(0)));
            if !state.selected_rows.contains(&actual_row) {
                state.selected_rows.clear();
                state.selected_rows.insert(actual_row);
            }
            if readonly {
                ui.weak(crate::i18n::t("context_menu.header_row_readonly"));
                ui.separator();
            }

            ui.label(
                RichText::new(crate::i18n::t("context_menu.sec_clipboard"))
                    .strong()
                    .size(11.0),
            );
            if ui
                .add(crate::ui::icons::action_button("header.copy"))
                .clicked()
            {
                interaction.ctx_copy = true;
                ui.close();
            }
            if let Some(f) = crate::ui::copy_as::copy_as_menu(ui, None) {
                interaction.ctx_copy_as = Some(f);
            }
            if ui
                .add_enabled(!readonly, crate::ui::icons::action_button("header.cut"))
                .clicked()
            {
                interaction.ctx_cut = true;
                ui.close();
            }
            if ui
                .add_enabled(!readonly, crate::ui::icons::action_button("header.paste"))
                .clicked()
            {
                interaction.ctx_paste = true;
                ui.close();
            }
            ui.separator();

            // Right-click on a row number: if the row is part of a multi-row
            // selection, colour every selected row. Otherwise just this one.
            // The selected_rows preservation logic above already keeps
            // multi-row selection intact when the click lands inside it.
            let row_anchor = MarkKey::Row(actual_row);
            let row_keys: Vec<MarkKey> =
                if state.selected_rows.contains(&actual_row) && state.selected_rows.len() > 1 {
                    let mut rs: Vec<usize> = state.selected_rows.iter().copied().collect();
                    rs.sort_unstable();
                    rs.into_iter().map(MarkKey::Row).collect()
                } else {
                    vec![row_anchor.clone()]
                };
            mark_submenu(ui, row_keys, &row_anchor, table, interaction);
            ui.separator();

            ui.label(
                RichText::new(crate::i18n::t("context_menu.sec_row"))
                    .strong()
                    .size(11.0),
            );
            if ui
                .add_enabled(
                    !readonly,
                    crate::ui::icons::action_button("edit_menu.insert_row"),
                )
                .clicked()
            {
                interaction.ctx_insert_row = true;
                ui.close();
            }
            if ui
                .add_enabled(
                    !readonly,
                    crate::ui::icons::action_button("edit_menu.delete_row"),
                )
                .clicked()
            {
                interaction.ctx_delete_row = true;
                ui.close();
            }
            hide_row_entry(
                ui,
                &state.selected_rows,
                interaction,
                actual_row,
                hide_rows_unavailable,
            );
            if super::header::move_entry(
                ui,
                "edit_menu.move_row_up",
                readonly,
                display_idx == 0,
                "greyed.row_first",
            ) {
                interaction.ctx_move_row_up = true;
                ui.close();
            }
            if super::header::move_entry(
                ui,
                "edit_menu.move_row_down",
                readonly,
                display_idx + 1 >= row_count,
                "greyed.row_last",
            ) {
                interaction.ctx_move_row_down = true;
                ui.close();
            }
            header_row_entry(
                ui,
                &state.selected_rows,
                interaction,
                actual_row,
                header_row_unavailable,
            );
        });
    }
}

/// The row menus' **Use as header row** entry: the clicked row, or the block
/// of consecutive selected rows around it.
fn header_row_entry(
    ui: &mut Ui,
    selected_rows: &std::collections::HashSet<usize>,
    interaction: &mut TableInteraction,
    actual_row: usize,
    unavailable: Option<&str>,
) {
    let (first, last) = crate::data::header_rows::header_block(selected_rows, actual_row);
    let label = if first == last {
        crate::i18n::t("context_menu.use_header_row")
    } else {
        crate::i18n::t("context_menu.use_header_rows")
            .replace("{first}", &(first + 1).to_string())
            .replace("{last}", &(last + 1).to_string())
    };
    let button = ui.add_enabled(unavailable.is_none(), egui::Button::new(label));
    if button
        .on_hover_text(crate::i18n::t("context_menu.use_header_row_hint"))
        .on_disabled_hover_text(unavailable.unwrap_or_default())
        .clicked()
    {
        interaction.ctx_use_header_rows = Some((first, last));
        ui.close();
    }
}

/// The cell menu's **Compare these files...** on a Compare folders result:
/// one entry for a file held by two folders, a submenu of pairs for more,
/// and a disabled entry saying why for a file in one folder only.
fn compare_files_entry(
    ui: &mut Ui,
    table: &DataTable,
    actual_row: usize,
    labels: &[String],
    interaction: &mut TableInteraction,
) {
    let text = crate::i18n::t("folder_compare.compare_files");
    match crate::data::folder_compare::pairs_for_row(table, actual_row, labels).as_slice() {
        [] => {
            ui.add_enabled(false, egui::Button::new(text))
                .on_disabled_hover_text(crate::i18n::t("folder_compare.compare_files_disabled"));
        }
        [(a, b)] => {
            if ui
                .button(text)
                .on_hover_text(crate::i18n::t("folder_compare.compare_files_hint"))
                .clicked()
            {
                interaction.ctx_compare_files = Some((actual_row, *a, *b));
                ui.close();
            }
        }
        many => {
            ui.menu_button(text, |ui| {
                for (a, b) in many {
                    if ui
                        .button(format!("{} / {}", labels[*a], labels[*b]))
                        .on_hover_text(crate::i18n::t("folder_compare.compare_files_hint"))
                        .clicked()
                    {
                        interaction.ctx_compare_files = Some((actual_row, *a, *b));
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text(crate::i18n::t("folder_compare.compare_files_hint"));
        }
    }
}

/// The hover text for one cell, if its column has a legend and the cell's text
/// is in it.
///
/// Two lookups guard it, so a `gaps` in some unrelated string column cannot
/// pick up the calendar verdict's explanation: the column has to carry a
/// legend at all, and the cell's exact text has to be one of that legend's
/// values.
pub(super) fn cell_tooltip(
    state: &TableViewState,
    table: &DataTable,
    row: usize,
    col: usize,
) -> Option<String> {
    let legend = state.cell_tooltips.get(col).filter(|m| !m.is_empty())?;
    match table.get(row, col)? {
        CellValue::String(s) => legend.get(s.as_str()).cloned(),
        _ => None,
    }
}

/// Convert the insertion edge to the index after removing the source row.
pub(super) fn row_drop_index(from: usize, target: usize, after: bool) -> usize {
    if from == target {
        return from;
    }
    match (from < target, after) {
        (true, false) => target - 1,
        (false, true) => target + 1,
        _ => target,
    }
}

/// **Hide row** in the cell and row-number menus. Hides the whole row
/// selection when the clicked row is part of it, and says so in its label.
fn hide_row_entry(
    ui: &mut Ui,
    selected_rows: &std::collections::HashSet<usize>,
    interaction: &mut TableInteraction,
    actual_row: usize,
    unavailable: Option<&str>,
) {
    let several = selected_rows.len() > 1 && selected_rows.contains(&actual_row);
    let label = if several {
        "edit_menu.hide_rows"
    } else {
        "header.hide_row"
    };
    if crate::ui::menu_entry::keyed_menu_entry(
        ui,
        label,
        &crate::i18n::t("edit_menu.hide_rows_hint"),
        unavailable,
    ) {
        interaction.ctx_hide_row = Some(actual_row);
        ui.close();
    }
}

/// Write text typed into a cell (or the ribbon's formula bar) back into the
/// table: `=...` is evaluated, binary and time columns parse their own syntax,
/// everything else is read like the value it replaces. Returns whether the cell
/// changed.
pub fn commit_cell_text(
    table: &mut DataTable,
    row: usize,
    col: usize,
    new_text: String,
    binary_display_mode: crate::data::BinaryDisplayMode,
) -> bool {
    let Some(old_val) = table.get(row, col) else {
        return false;
    };
    let new_val = if let Some(formula) = new_text.strip_prefix('=') {
        // Formula: evaluate and store result
        match crate::data::evaluate_formula(formula, table) {
            Some(result) => {
                // Keep result as Int if it's a whole number, otherwise Float
                if result.fract() == 0.0 && result.abs() < i64::MAX as f64 {
                    CellValue::Int(result as i64)
                } else {
                    CellValue::Float(result)
                }
            }
            // Invalid formula - store as string
            None => CellValue::String(new_text),
        }
    } else if matches!(old_val, CellValue::Binary(_)) {
        CellValue::parse_binary(&new_text, binary_display_mode)
    } else {
        match table
            .columns
            .get(col)
            .and_then(|c| crate::data::times::TimeKind::of_type(&c.data_type))
        {
            Some(kind) => crate::data::times::text_to_cell(kind, &new_text)
                .unwrap_or_else(|| CellValue::String(new_text.clone())),
            None => CellValue::parse_like(old_val, &new_text),
        }
    };
    if new_val != *old_val {
        table.set(row, col, new_val);
        true
    } else {
        false
    }
}

/// Owned view data for the app's keyboard picker. The row menu and picker
/// share the same allowlist, deduplication and contact parsing.
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowLinkChoice {
    pub label: String,
    pub column: String,
    pub uri: String,
    pub web: bool,
}

#[doc(hidden)]
pub fn row_link_choices(table: &DataTable, row: usize) -> Vec<RowLinkChoice> {
    use crate::data::contact_links::{RowTarget, row_links};
    row_links(table, row)
        .into_iter()
        .map(|entry| RowLinkChoice {
            column: entry.column.to_owned(),
            uri: entry.target.uri().to_owned(),
            web: matches!(&entry.target, RowTarget::Website(_)),
            label: match entry.target {
                RowTarget::Contact(contact) => contact.action_label(),
                RowTarget::Website(url) => url,
            },
        })
        .collect()
}

fn draw_row_links(ui: &mut Ui, table: &DataTable, row: usize, interaction: &mut TableInteraction) {
    use crate::data::contact_links::{RowTarget, row_links};
    use crate::i18n::t;
    let links = row_links(table, row);
    if links.is_empty() {
        return;
    }
    let mut activated = false;
    let name = format!("{} / {}", t("fake_kind.email"), t("fake_kind.phone"));
    if links
        .iter()
        .any(|entry| matches!(entry.target, RowTarget::Contact(_)))
    {
        ui.menu_button(name.clone(), |ui| {
            egui::ScrollArea::vertical()
                .max_height(210.0)
                .show(ui, |ui| {
                    for entry in &links {
                        let RowTarget::Contact(link) = &entry.target else {
                            continue;
                        };
                        let tooltip = format!("{}\n{}", entry.column, link.uri);
                        if ui
                            .button(link.action_label())
                            .on_hover_text(tooltip)
                            .clicked()
                        {
                            interaction.open_contact = Some(link.uri.clone());
                            activated = true;
                        }
                    }
                });
        })
        .response
        .on_hover_text(name);
    }
    if links
        .iter()
        .any(|entry| matches!(entry.target, RowTarget::Website(_)))
    {
        let name = t("report.open");
        ui.menu_button(&name, |ui| {
            for entry in &links {
                let RowTarget::Website(url) = &entry.target else {
                    continue;
                };
                if ui.button(url).on_hover_text(entry.column).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                    activated = true;
                }
            }
        })
        .response
        .on_hover_text(name);
    }
    if activated {
        ui.close();
    }
    ui.separator();
}

/// The cell menu's **File** submenu, for a cell whose whole text names a
/// local file or folder (`data::links::resolve_file_path`). Greyed when it
/// names none; inside, everything but Copy path is greyed while the file is
/// missing.
fn cell_file_menu(
    ui: &mut egui::Ui,
    path: Option<&std::path::Path>,
    row: usize,
    col: usize,
    interaction: &mut TableInteraction,
) {
    use super::CellFileAction as A;
    use crate::i18n::t;
    use crate::ui::menu_entry::{disabled_tip, menu_entry};
    let hint = t("context_menu.cell_file_hint");
    let Some(path) = path else {
        ui.add_enabled(false, egui::Button::new(t("context_menu.cell_file")))
            .on_disabled_hover_text(disabled_tip(&hint, &t("greyed.no_file_path")));
        return;
    };
    ui.menu_button(t("context_menu.cell_file"), |ui| {
        let shown = path.display().to_string();
        ui.add(egui::Label::new(RichText::new(&shown).weak()).truncate())
            .on_hover_text(&shown);
        let missing = (!path.exists()).then(|| t("greyed.file_missing"));
        let entries = [
            (
                A::Open,
                "context_menu.cell_file_open",
                "context_menu.cell_file_open_hint",
                missing.as_deref(),
            ),
            (
                A::Reveal,
                "context_menu.cell_file_reveal",
                "context_menu.cell_file_reveal_hint",
                missing.as_deref(),
            ),
            (
                A::OpenInTab,
                "context_menu.cell_file_tab",
                "context_menu.cell_file_tab_hint",
                missing.as_deref(),
            ),
            (
                A::CopyPath,
                "context_menu.cell_file_copy",
                "context_menu.cell_file_copy_hint",
                None,
            ),
        ];
        for (action, label, hint, why) in entries {
            if menu_entry(ui, &t(label), &t(hint), why) {
                interaction.ctx_cell_file = Some((action, row, col));
                ui.close();
            }
        }
    })
    .response
    .on_hover_text(hint);
}
