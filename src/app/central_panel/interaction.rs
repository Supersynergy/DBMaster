//! Table interaction handling: clipboard routing, column rename, type
//! change, sort, context menu and lazy row loading.

use std::sync::{Arc, Mutex};

use eframe::egui;

use dbmaster::data::{self, ViewMode};
use dbmaster::formats;
use dbmaster::ui;
use dbmaster::ui::shortcuts::ShortcutAction as SA;

use crate::app::file_io::load_remaining_parquet_rows;
use crate::app::state::OctaApp;

impl OctaApp {
    /// Route `Event::Copy` / `Event::Cut` / `Event::Paste` and the remappable
    /// `ShortcutAction::Copy/Cut/Paste` triggers to the table-level clipboard
    /// ops - but only when no text is marked and no TextEdit has focus.
    ///
    /// Subtle invariant: egui's TextEdit reads `Event::Paste` etc. without
    /// removing them from `i.events`, AND `draw_table` later in the frame
    /// also has its own paste-event picker. So we ALWAYS drain those events
    /// here (so nothing else fires on them), but only act on them when no
    /// TextEdit is focused. When the SQL editor / search bar / any other
    /// TextEdit is focused, the events have already been consumed by that
    /// editor in an earlier panel and we just throw them away.
    pub(super) fn handle_table_clipboard(&mut self, ctx: &egui::Context) {
        if self.value_fill.is_some() || self.duplicate_review.is_some() {
            return;
        }
        // Marked text owns Ctrl+C, wherever it is: a chat bubble, tool output,
        // a message in a dialog, the focused text box. Stand down entirely -
        // the events stay in the queue for egui's own copy, and `do_copy`
        // never runs, so the cells cannot replace the marked text on the
        // clipboard. Clicking outside the text clears
        // the selection and hands the shortcut straight back to the table.
        if self.image_viewer.is_some()
            || self.image_import.is_some()
            || self.pending_table_picker.is_some()
            || dbmaster::ui::text_selection::has_active_selection(ctx)
        {
            return;
        }
        if self.tabs[self.active_tab].view_mode != ViewMode::Table {
            return;
        }
        if self.tabs[self.active_tab].table.col_count() == 0 {
            return;
        }

        let mut do_copy = false;
        let mut do_cut = false;
        let mut paste_text: Option<String> = None;
        let mut had_paste_event = false;

        ctx.input_mut(|i| {
            i.events.retain(|e| match e {
                egui::Event::Copy => {
                    do_copy = true;
                    false
                }
                egui::Event::Cut => {
                    do_cut = true;
                    false
                }
                egui::Event::Paste(t) => {
                    paste_text = Some(t.clone());
                    had_paste_event = true;
                    false
                }
                _ => true,
            });
        });

        // While the Shortcuts grid is recording, Ctrl+C / X / V are a binding
        // being typed, not a clipboard command. The events are still drained
        // above so nothing later in the frame acts on them either.
        if dbmaster::ui::shortcuts::capture_mode() {
            return;
        }

        // If any TextEdit holds focus (SQL editor, raw editor, search bar,
        // inline cell editor, dialogs, status-bar nav...), the events above
        // were already handled by that editor when it rendered. Drop them
        // and don't react further on the table side.
        let text_edit_focused = ctx
            .memory(|m| m.focused())
            .and_then(|id| egui::TextEdit::load_state(ctx, id).map(|_| ()))
            .is_some()
            || ctx.egui_wants_keyboard_input();
        if text_edit_focused {
            return;
        }

        // Configurable shortcut path (e.g. user remapped Copy to Ctrl+Shift+C).
        let shortcuts = self.settings.shortcuts.clone();
        if ctx.input(|i| shortcuts.triggered(SA::Copy, i)) {
            do_copy = true;
        }
        if ctx.input(|i| shortcuts.triggered(SA::Cut, i)) {
            do_cut = true;
        }
        if ctx.input(|i| shortcuts.triggered(SA::Paste, i)) && !had_paste_event {
            paste_text = None;
            had_paste_event = true;
        }

        if do_copy {
            self.do_copy(ctx);
        }
        if do_cut {
            self.do_cut(ctx);
        }
        if had_paste_event {
            self.do_paste(ctx, paste_text);
        }
    }

    pub(super) fn handle_table_interaction(
        &mut self,
        interaction: ui::table_view::TableInteraction,
        ctx: &egui::Context,
    ) {
        #[cfg(target_os = "linux")]
        if ctx
            .data_mut(|d| d.remove_temp::<bool>(egui::Id::new("contact_open_failed")))
            .unwrap_or(false)
        {
            self.contact_open_failed();
        }
        if let Some(address) = interaction.open_sheet_cell {
            let source = self.tabs[self.active_tab].table.source_path.as_deref();
            if let Some((sheet, row, col)) = formats::excel_reader::sheet_address(&address)
                && source.is_some()
                && let Some((index, origin)) = self.tabs.iter().enumerate().find_map(|(i, tab)| {
                    let origin = tab.table.sheet_origin.as_ref()?;
                    (tab.table.source_path.as_deref() == source
                        && origin.sheet == sheet
                        && tab.sheet_name.as_deref() == Some(sheet.as_str()))
                    .then_some((i, origin))
                })
            {
                let r = if origin.header_row == Some(row) {
                    Some(0)
                } else {
                    origin
                        .row_tags
                        .iter()
                        .position(|&tag| tag == Some(i64::from(row)))
                };
                let c = origin.col_tags.iter().position(|&tag| tag == Some(col));
                self.active_tab = index;
                if let (Some(r), Some(c)) = (r, c) {
                    self.jump_to_cell(r, c);
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Title(
                    self.tabs[index].title_display(),
                ));
            } else {
                self.status_message = Some((
                    format!("{}: {address}", dbmaster::i18n::t("search.no_matches")),
                    std::time::Instant::now(),
                ));
            }
            return;
        }
        // Every right-click edit, header drag and header rename arrives here,
        // so this one filter is what keeps a read-only tab read-only.
        let interaction = if self.is_readonly() {
            interaction.without_edits()
        } else {
            interaction
        };
        let tab = &mut self.tabs[self.active_tab];
        interaction.apply_header_visibility(tab.table.col_count(), &mut tab.hidden_columns);
        if let Some(col_idx) = interaction.header_col_clicked {
            tab.insert_col_at = Some(col_idx + 1);
            if let Some((row, _)) = tab.table_state.selected_cell {
                tab.table_state.selected_cell = Some((row, col_idx));
            }
        }

        if let Some((from, to)) = interaction.col_drag_move {
            tab.table.move_column(from, to);
            if let Some((row, col)) = tab.table_state.selected_cell {
                let new_col = if col == from {
                    to
                } else if from < to {
                    if col > from && col <= to {
                        col - 1
                    } else {
                        col
                    }
                } else if col >= to && col < from {
                    col + 1
                } else {
                    col
                };
                tab.table_state.selected_cell = Some((row, new_col));
            }
            if from < tab.table_state.col_widths.len() && to < tab.table_state.col_widths.len() {
                let w = tab.table_state.col_widths.remove(from);
                tab.table_state.col_widths.insert(to, w);
            }
            tab.filter_dirty = true;
        }

        let tab = &mut self.tabs[self.active_tab];
        let taken = interaction
            .rename_column
            .as_ref()
            .is_some_and(|(col_idx, new_name)| {
                tab.table
                    .columns
                    .iter()
                    .enumerate()
                    .any(|(i, c)| i != *col_idx && c.name == *new_name)
            });
        if taken {
            // Two columns of one name cannot be told apart by anything that
            // reads the file, a recipe or SQL.
            self.status_message = Some((
                dbmaster::i18n::t("hashcols.name_taken"),
                std::time::Instant::now(),
            ));
        }
        let tab = &mut self.tabs[self.active_tab];
        if let Some((col_idx, new_name)) = interaction.rename_column.filter(|_| !taken)
            && col_idx < tab.table.columns.len()
            && !new_name.is_empty()
            && tab.table.columns[col_idx].name != new_name
        {
            // Through `rename_column`, so the rename is undoable and the
            // recipe's undo mark means what it says.
            let old = tab.table.columns[col_idx].name.clone();
            tab.table.rename_column(col_idx, new_name.clone());
            tab.table_state.widths_initialized = false;
            self.record_step(dbmaster::data::recipe::RecipeStep::Rename(
                dbmaster::data::recipe::Rename {
                    renames: vec![dbmaster::data::recipe::RenamePair {
                        from: old,
                        to: new_name,
                    }],
                },
            ));
        }

        if let Some((cols, target)) = interaction.change_col_type {
            // Converts on the spot when every value converts, and raises the
            // Change type dialog when one will not, rather than refusing the
            // whole column the way `convert_column` used to.
            self.retype_or_prompt(cols, target);
        }

        let tab = &mut self.tabs[self.active_tab];
        let large_sort = tab.large.is_some().then_some(()).and_then(|()| {
            interaction
                .sort_rows_asc_by
                .map(|c| (c, true))
                .or_else(|| interaction.sort_rows_desc_by.map(|c| (c, false)))
        });
        // A large file is sorted by DuckDB page by page, letter by letter.
        if large_sort.is_some() && self.settings.natural_sort {
            self.status_message = Some((
                dbmaster::i18n::t("natsort.server_note"),
                std::time::Instant::now(),
            ));
        }
        if interaction.clear_row_sort && tab.large.is_none() {
            self.sort_tab_rows(self.active_tab, &[]);
        }
        if large_sort.is_none() {
            let sorts = [
                interaction.sort_rows_asc_by.map(|c| (c, true)),
                interaction.sort_rows_desc_by.map(|c| (c, false)),
            ];
            for (col_idx, ascending) in sorts.into_iter().flatten() {
                self.sort_tab_rows(self.active_tab, &[(col_idx, ascending)]);
                self.record_sort(col_idx, ascending);
            }
        }
        let tab = &mut self.tabs[self.active_tab];

        // --- Context menu: row operations ---
        if interaction.ctx_insert_row {
            let insert_at = match tab.table_state.selected_cell {
                Some((row, _)) => row + 1,
                None => tab.table.row_count(),
            };
            tab.table.insert_row(insert_at);
            let sel_col = tab.table_state.selected_cell.map(|(_, c)| c).unwrap_or(0);
            tab.table_state.selected_cell = Some((insert_at, sel_col));
            tab.table_state.editing_cell = None;
            tab.filter_dirty = true;
        }
        if interaction.ctx_delete_row
            && let Some((row, _)) = tab.table_state.selected_cell
        {
            // The menu put the cursor on the right-clicked row.
            tab.delete_rows_from(Some(row));
        }
        if let Some((from, to)) = interaction.row_drag_move {
            tab.move_grid_row(from, to);
        } else if interaction.ctx_move_row_up || interaction.ctx_move_row_down {
            tab.move_row_to_neighbour(interaction.ctx_move_row_down);
        }

        // --- Context menu: column operations ---
        if interaction.ctx_insert_column {
            tab.show_add_column_dialog = true;
            tab.new_col_name.clear();
            tab.new_col_type = "String".to_string();
            tab.new_col_formula.clear();
            tab.new_col_preview = None;
            tab.new_col_examples = None;
            tab.insert_col_at = tab.table_state.selected_cell.map(|(_, c)| c + 1);
        }
        if !interaction.ctx_delete_columns.is_empty() {
            let count = tab.table.col_count();
            let cols: Vec<usize> = interaction
                .ctx_delete_columns
                .iter()
                .copied()
                .filter(|&c| c < count)
                .collect();
            self.delete_columns(&cols);
        }
        if interaction.ctx_move_col_left {
            let tab = &mut self.tabs[self.active_tab];
            if let Some((row, col)) = tab.table_state.selected_cell
                && col > 0
            {
                tab.table.move_column(col, col - 1);
                tab.table_state.selected_cell = Some((row, col - 1));
                tab.table_state.widths_initialized = false;
            }
        }
        if interaction.ctx_move_col_right {
            let tab = &mut self.tabs[self.active_tab];
            if let Some((row, col)) = tab.table_state.selected_cell
                && col + 1 < tab.table.col_count()
            {
                tab.table.move_column(col, col + 1);
                tab.table_state.selected_cell = Some((row, col + 1));
                tab.table_state.widths_initialized = false;
            }
        }

        // --- Copy / Paste ---
        let tab = &mut self.tabs[self.active_tab];
        if interaction.ctx_copy_cell
            && let Some((row, col)) = tab.table_state.selected_cell
        {
            let text = tab
                .table
                .get(row, col)
                .map(|v| v.to_string())
                .unwrap_or_default();
            ctx.copy_text(text);
        }
        if interaction.ctx_copy {
            self.do_copy(ctx);
        }
        if let Some(f) = interaction.ctx_copy_as {
            self.do_copy_as(ctx, f);
        }
        if interaction.ctx_fill_series {
            self.open_fill_series();
        }
        if interaction.ctx_cut {
            self.do_cut(ctx);
        }
        if interaction.ctx_paste {
            self.do_paste(ctx, interaction.paste_text);
        }
        // --- Add bookmark (cell right-click "Add bookmark...") ---
        // The context menu sets `selected_cell` to the clicked cell, so
        // `begin_add_bookmark` bookmarks that row + column.
        if interaction.ctx_add_bookmark {
            self.begin_add_bookmark();
        }

        // --- Parse in new tab (from cell right-click context menu) ---
        // Resolve scope into modal state *before* taking a `&mut tab`
        // borrow for the mark dispatch below - `build_modal_state`
        // reads the table immutably.
        if let Some(scope) = interaction.ctx_parse_in_new_tab {
            let tab_ref = &self.tabs[self.active_tab];
            self.pending_parse_modal =
                crate::app::dialogs::parse_in_new_tab::build_modal_state(tab_ref, scope);
        }

        // --- Cell history (cell right-click "Cell history...") ---
        if let Some((row, col)) = interaction.ctx_cell_history {
            self.open_cell_history(row, col);
        }

        // --- Show rows behind this number (cell right-click) ---
        if let Some((row, col)) = interaction.ctx_rows_behind {
            self.show_rows_behind(row, col);
        }

        // --- Compare these files (folder comparison row menu) ---
        if let Some((row, a, b)) = interaction.ctx_compare_files {
            self.open_folder_compare_pair(ctx, row, a, b);
        }

        // --- Binary viewer (cell right-click "View contents...") ---
        if let Some((row, col)) = interaction.ctx_view_binary {
            self.open_binary_viewer(row, col);
        }

        // --- Image viewer (cell right-click "View image", thumbnail click) ---
        if let Some((row, col)) = interaction.ctx_import_image {
            self.open_image_import(row, col);
        }
        if let Some((row, col)) = interaction.ctx_view_image {
            self.open_image_viewer(row, col);
        }

        if let Some(uri) = interaction.open_contact {
            self.open_contact_uri(ctx, uri);
        }

        // --- File named in the cell (cell right-click "File") ---
        if let Some((action, row, col)) = interaction.ctx_cell_file {
            self.cell_file_action(ctx, action, row, col);
        }

        // --- Use as header row (cell / row-number right-click) ---
        if let Some((first, last)) = interaction.ctx_use_header_rows {
            self.apply_header_rows(first, last);
        }

        if let Some(detail) = interaction.shape_detail {
            self.settings.shape_detail = detail;
            self.settings.save();
        }

        // --- Facet popup applied or cleared (header funnel) ---
        // Writes exactly what the Column Filter modal writes, so the chip
        // row, the header dot, the filtered row count and every export of
        // the filtered view keep working with no second code path.
        if let Some(result) = interaction.facet_result.clone() {
            self.apply_column_values(result);
        }
        if let Some((col, colour)) = interaction.colour_filter {
            self.apply_colour_filter(col, colour);
        }
        if let Some((row, col)) = interaction.pivot_source {
            self.open_pivot_source(row, col);
        }

        // --- Facet popup on a database tab: its values come from the server ---
        if let Some(key) = interaction.facet_values_wanted.clone() {
            self.want_values(
                crate::app::db_view::ValuesSlot::Popup,
                key,
                dbmaster::ui::table_view::FACET_POPUP_TOP_N,
                ctx,
            );
        }

        // --- Hide column (right-click) ---
        if let Some(col_idx) = interaction.ctx_hide_column {
            self.tabs[self.active_tab].hide_columns_from(Some(col_idx));
        }
        if let Some(row_idx) = interaction.ctx_hide_row {
            self.tabs[self.active_tab].hide_rows_from(Some(row_idx));
        }
        if interaction.restore_hidden_columns {
            self.tabs[self.active_tab].hidden_columns.clear();
        }

        // --- Enrich a column from the web (right-click) ---
        if let Some(col_idx) = interaction.ctx_enrich_column {
            self.open_enrich_dialog(col_idx);
        }

        // --- Value frequency (right-click "Value frequency...") ---
        if let Some(col_idx) = interaction.ctx_value_frequency {
            let tab = &mut self.tabs[self.active_tab];
            tab.value_frequency_col = Some(col_idx);
            tab.value_frequency_size = dbmaster::ui::settings::DialogSize::default();
        }

        // --- Number format (right-click "Number format...") ---
        if let Some(col_idx) = interaction.ctx_column_format {
            self.tabs[self.active_tab].open_column_format(col_idx);
        }

        // --- Color marks ---
        let tab = &mut self.tabs[self.active_tab];
        if interaction.set_mark.is_some() || interaction.clear_mark.is_some() {
            tab.configured_colours_changed();
        }
        if let Some((keys, color)) = interaction.set_mark {
            tab.table.set_marks(keys, color);
        }
        if let Some(keys) = interaction.clear_mark {
            tab.table.clear_marks(keys);
        }

        // --- Large-file mode: the loaded window follows the scroll ---
        let tab = &self.tabs[self.active_tab];
        if tab.large.is_some() {
            // Dragging the (virtual) scrollbar addresses the file directly and
            // outranks the edge triggers below, which only ever move by a page.
            if let Some(row) = interaction.jump_to_row {
                self.large_jump_to_row(row);
                return;
            }
            // Sorting a file that is not in memory means asking for the page
            // again with an ORDER BY, not reordering the rows on screen.
            let step = if interaction.needs_more_rows {
                Some(1)
            } else if interaction.needs_previous_rows {
                Some(-1)
            } else {
                None
            };
            // The search box is a WHERE clause here, not a row-vector filter.
            let order = if interaction.clear_row_sort {
                None
            } else {
                large_sort.or_else(|| tab.large_page_key.as_ref().and_then(|k| k.order))
            };
            // The search box and the column filters become one WHERE clause,
            // but only once the typing stops: a `count(*)` per keystroke over
            // a file this size would lock the window.
            let (want, refused) =
                crate::app::large_file::view_filter(tab, &tab.search_text.clone());
            let applied = tab
                .large_page_key
                .as_ref()
                .map(|k| k.filter.clone())
                .unwrap_or_default();
            const SETTLE: std::time::Duration = std::time::Duration::from_millis(400);
            let mut filter_ready = want == applied;
            if !filter_ready {
                match &self.tabs[self.active_tab].large_filter_pending {
                    Some((pending, since)) if *pending == want => {
                        if since.elapsed() >= SETTLE {
                            filter_ready = true;
                        } else {
                            ctx.request_repaint_after(SETTLE);
                        }
                    }
                    _ => {
                        self.tabs[self.active_tab].large_filter_pending =
                            Some((want.clone(), std::time::Instant::now()));
                        ctx.request_repaint_after(SETTLE);
                    }
                }
            }
            if filter_ready {
                self.tabs[self.active_tab].large_filter_pending = None;
                if want != applied && !refused.is_empty() {
                    self.status_message = Some((
                        dbmaster::i18n::t("largefile.filter_refused")
                            .replace("{columns}", &refused.join(", ")),
                        std::time::Instant::now(),
                    ));
                }
                let shown_order = self.tabs[self.active_tab]
                    .large_page_key
                    .as_ref()
                    .and_then(|key| key.order);
                if want != applied || order != shown_order {
                    self.large_apply_view(order, want);
                } else if let Some(step) = step {
                    self.large_page_step(step);
                }
            }
            return;
        }

        // A row seam was double-clicked to fit rows to their content while
        // cells could not wrap; fitting means wrapping.
        if interaction.fit_rows_wants_wrap {
            self.enable_cell_line_breaks();
        }

        let tab = &mut self.tabs[self.active_tab];

        // --- Lazy loading: load more rows on demand ---
        if interaction.needs_more_rows
            && tab.bg_can_load_more
            && tab.bg_row_buffer.is_none()
            && tab.table.total_rows.is_some()
            && tab.view_task.is_none()
            && !tab.holds_rows()
        {
            tab.bg_can_load_more = false;
            let buffer = Arc::new(Mutex::new(Vec::<Vec<data::CellValue>>::new()));
            let done_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let exhausted_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
            tab.bg_row_buffer = Some(buffer.clone());
            tab.bg_csv_error = None;
            tab.bg_loading_done = done_flag.clone();
            tab.bg_file_exhausted = exhausted_flag.clone();

            let skip_rows = tab.table.row_offset + tab.table.row_count();
            // Background-load chunk size mirrors the first-load cap so the user's
            // Settings choice applies to both passes consistently.
            let max_chunk = formats::initial_load_rows();

            // A live-database tab has no `source_path`; it pages the server
            // instead, with the same buffer/flag protocol the file readers use.
            if tab.table.source_path.is_none()
                && let Some(origin) = tab.db_origin.clone()
            {
                let view = tab.server_view.clone();
                let page_rows = self.settings.db_page_size();
                let conn = self
                    .settings
                    .db_connections
                    .iter()
                    .find(|c| c.id == origin.conn_id)
                    .cloned();
                if let Some(conn) = conn {
                    let secret =
                        dbmaster::ui::settings::db_secrets::get_db_secret(&conn.id, &self.settings);
                    let ssh_secret = dbmaster::ui::settings::db_secrets::get_ssh_secret(
                        &conn.id,
                        &self.settings,
                    );
                    let cache = self.db_conn_cache.clone();
                    // Reuse the sidebar's own result channel rather than
                    // adding a second one: it is drained every frame and puts
                    // the message in the status bar. A page that failed
                    // silently would look exactly like the end of the table,
                    // which is the failure this whole path exists to remove.
                    let pending = self.db_browser.pending_open.clone();
                    let failure_label = format!("{} @ {}", origin.table, conn.name);
                    let repaint = ctx.clone();
                    let (load_finished, cancel_slot, cancelled) = self.begin_db_load(format!(
                        "{} {failure_label}",
                        dbmaster::i18n::t("db.loading_more")
                    ));
                    // ponytail: LIMIT/OFFSET paging. With no view, and with a
                    // filter-only view, there is no ORDER BY; with a sort but
                    // no table key, ties have no tie-break. Either way a
                    // server free to reorder between pages can repeat or skip
                    // a row. Same ceiling `fetch_batches` and every table copy
                    // already accept; an ORDER BY would force a full sort per
                    // page on exactly the warehouse tables this is for.
                    let sql = match &view {
                        Some(view) => crate::app::db_view::view_page_sql(
                            &crate::app::db_view::origin_source(&conn, &origin),
                            origin.identity.as_ref(),
                            view,
                            page_rows,
                            skip_rows,
                        ),
                        None => dbmaster::db::paged_sql(
                            conn.engine,
                            &dbmaster::db::select_all_sql(
                                conn.engine,
                                origin.catalog.as_deref(),
                                &origin.schema,
                                &origin.table,
                            ),
                            page_rows,
                            skip_rows,
                        ),
                    };
                    // ponytail: the order at the time of asking; a column moved
                    // while this page is in flight lands it misplaced.
                    let columns = crate::app::db_view::column_names(&self.tabs[self.active_tab]);
                    std::thread::spawn(move || {
                        let _done = crate::app::flag_guard::FlagOnDrop::new(done_flag, true);
                        let _load = crate::app::flag_guard::FlagOnDrop::new(load_finished, true);
                        let read =
                            cache.with_conn(&conn, secret.as_deref(), ssh_secret.as_deref(), |c| {
                                // Same reason as the sidebar open: `with_conn`
                                // retries once, and after a Cancel that retry
                                // would re-run the statement just stopped.
                                if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
                                    anyhow::bail!("{}", dbmaster::i18n::t("db.load_cancelled"));
                                }
                                if let Ok(mut slot) = cancel_slot.lock() {
                                    *slot = c.cancel_handle();
                                }
                                c.query(&sql)
                            });
                        match read {
                            Ok(t) => {
                                // A short page is the end of the table.
                                if t.rows.len() < page_rows {
                                    exhausted_flag
                                        .store(true, std::sync::atomic::Ordering::Relaxed);
                                }
                                let rows = crate::app::db_view::rows_in_column_order(t, &columns);
                                if let Ok(mut buf) = buffer.lock() {
                                    buf.extend(rows);
                                }
                            }
                            Err(e) => {
                                // Deliberately NOT `exhausted`: this page
                                // failed or was cancelled, which says nothing
                                // about whether the server still holds rows.
                                // Claiming otherwise would retire the tab's
                                // "+" and report a partial table as complete.
                                // `bg_can_load_more` is already false, so
                                // nothing retries on its own; reopen the table
                                // to try again.
                                if let Ok(mut p) = pending.lock() {
                                    p.push(crate::app::db_browser::DbOpenResult::Failed(format!(
                                        "{} {failure_label}: {e:#}",
                                        dbmaster::i18n::t("db.page_failed")
                                    )));
                                }
                                repaint.request_repaint();
                            }
                        }
                    });
                } else {
                    // The connection was deleted while the tab was open.
                    exhausted_flag.store(true, std::sync::atomic::Ordering::Relaxed);
                    done_flag.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            } else if let Some(ref source_path) = tab.table.source_path.clone() {
                let path = std::path::PathBuf::from(source_path);
                let format_name = tab.table.format_name.clone().unwrap_or_default();
                let num_cols = tab.table.col_count();
                let csv_delimiter = tab.csv_delimiter;
                // Where the file reading stopped, not how many rows the table
                // holds now: a header row or a hand deletion changes the latter.
                let skip_rows = tab.file_rows_read;
                let csv_resume = tab.csv_resume.clone();
                let charset = tab.table.source_charset;
                let as_written: Vec<bool> = tab
                    .table
                    .columns
                    .iter()
                    .map(|c| c.data_type == "Utf8")
                    .collect();

                if format_name == "Parquet" {
                    std::thread::spawn(move || {
                        // Bad bytes at row two million, or a USB stick pulled
                        // mid-scroll, must not leave the app repainting every
                        // frame with a spinner that never stops.
                        let _done =
                            crate::app::flag_guard::FlagOnDrop::new(done_flag.clone(), true);
                        if let Err(e) = load_remaining_parquet_rows(
                            &path,
                            skip_rows,
                            max_chunk,
                            buffer.clone(),
                            done_flag,
                            exhausted_flag,
                        ) {
                            eprintln!("Background loading error: {e:#}");
                        }
                    });
                } else if format_name == "CSV" || format_name == "TSV" {
                    let failure = Arc::new(Mutex::new(None));
                    tab.bg_csv_error = Some(failure.clone());
                    let delimiter = if format_name == "TSV" {
                        b'\t'
                    } else {
                        csv_delimiter
                    };
                    std::thread::spawn(move || {
                        let _done =
                            crate::app::flag_guard::FlagOnDrop::new(done_flag.clone(), true);
                        if let Err(e) = formats::csv_reader::load_csv_rows_chunk(
                            &path,
                            delimiter,
                            formats::csv_reader::ChunkSpec {
                                skip_rows,
                                max_rows: max_chunk,
                                num_cols,
                                charset,
                                as_written,
                            },
                            formats::csv_reader::ChunkSink {
                                buffer,
                                done: done_flag,
                                exhausted: exhausted_flag,
                                resume: csv_resume,
                            },
                        ) {
                            if let Ok(mut slot) = failure.lock() {
                                *slot = Some(format!("{e:#}"));
                            }
                        }
                    });
                }
            }
        }
    }

    pub(crate) fn open_contact_uri(&mut self, _ctx: &egui::Context, uri: String) {
        if !(uri.starts_with("mailto:") || uri.starts_with("tel:")) {
            return;
        }
        #[cfg(target_os = "linux")]
        open_contact_on_linux(_ctx.clone(), uri);
        #[cfg(not(target_os = "linux"))]
        if !open_contact_in_default_app(&uri) {
            self.contact_open_failed();
        }
    }

    fn contact_open_failed(&mut self) {
        self.status_message = Some((
            dbmaster::i18n::t("cloud.open_failed"),
            std::time::Instant::now(),
        ));
    }

    /// A cell menu **File** entry, or its shortcut on the selected cell: act
    /// on the local file the cell's text names. The path is worked out again
    /// here, so a key press and a click take the same road.
    pub(crate) fn cell_file_action(
        &mut self,
        ctx: &egui::Context,
        action: ui::table_view::CellFileAction,
        row: usize,
        col: usize,
    ) {
        use ui::table_view::CellFileAction as F;
        let say = |text: String| Some((text, std::time::Instant::now()));
        let table = &self.tabs[self.active_tab].table;
        let Some(path) = data::links::cell_file_path(table, row, col) else {
            self.status_message = say(dbmaster::i18n::t("greyed.no_file_path"));
            return;
        };
        if action != F::CopyPath && !path.exists() {
            self.status_message = say(dbmaster::i18n::t("greyed.file_missing"));
            return;
        }
        let done = match action {
            F::Open => dbmaster::platform::open_with_system(&path.to_string_lossy()),
            F::Reveal => dbmaster::platform::reveal_in_file_manager(&path),
            F::OpenInTab => {
                self.enqueue_open_files(vec![path]);
                return;
            }
            F::CopyPath => {
                ctx.copy_text(path.display().to_string());
                return;
            }
        };
        if let Err(e) = done {
            self.status_message = say(dbmaster::i18n::t("msg.cell_file_failed")
                .replace("{path}", &path.display().to_string())
                .replace("{error}", &format!("{e:#}")));
        }
    }
}

impl crate::app::state::TabState {
    pub(crate) fn move_row_to_neighbour(&mut self, down: bool) {
        let Some((row, _)) = self.table_state.selected_cell else {
            return;
        };
        let Some(pos) = self
            .filtered_rows
            .iter()
            .position(|&visible| visible == row)
        else {
            return;
        };
        let neighbour = if down {
            pos.checked_add(1)
        } else {
            pos.checked_sub(1)
        };
        if let Some(&to) = neighbour.and_then(|index| self.filtered_rows.get(index)) {
            self.move_grid_row(row, to);
        }
    }

    fn move_grid_row(&mut self, from: usize, to: usize) {
        if from == to || from >= self.table.row_count() || to >= self.table.row_count() {
            return;
        }
        self.table.move_row(from, to);
        self.remap_grid_row_state(from, to);
        let state = &mut self.table_state;
        let col = state.selected_cell.map(|(_, c)| c).unwrap_or(0);
        state.selected_cell = Some((to, col));
        state.selected_rows.clear();
        state.selected_rows.insert(to);
        state.selected_cells.clear();
        state.selected_cols.clear();
        state.selection_anchor_display = None;
        state.editing_cell = None;
        self.filter_dirty = true;
    }

    pub(crate) fn remap_grid_row_state(&mut self, from: usize, to: usize) {
        let state = &mut self.table_state;
        let index = |r: usize| {
            if r == from {
                to
            } else if from < r && r <= to {
                r - 1
            } else if to <= r && r < from {
                r + 1
            } else {
                r
            }
        };
        state.selected_cell = state.selected_cell.map(|(r, c)| (index(r), c));
        state.selected_rows = state.selected_rows.drain().map(index).collect();
        state.selected_cells = state
            .selected_cells
            .drain()
            .map(|(r, c)| (index(r), c))
            .collect();
        state.selection_anchor_display = None;
        state.editing_cell = None;
        state.row_heights = state
            .row_heights
            .drain()
            .map(|(r, h)| (index(r), h))
            .collect();
        state.invalidate_row_heights();
        self.filter_dirty = true;
    }
}

#[cfg(test)]
#[path = "row_move_tests.rs"]
mod row_move_tests;

#[cfg(target_os = "linux")]
fn open_contact_on_linux(ctx: egui::Context, uri: String) {
    if !(uri.starts_with("mailto:") || uri.starts_with("tel:")) {
        return;
    }
    // xdg-open starts successfully even if no app handles the scheme.
    // Only its exit status answers that; do not wait on the UI thread.
    std::thread::spawn(move || {
        use std::process::Stdio;
        let opened = dbmaster::platform::tool_command("xdg-open")
            .arg(uri)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if !opened {
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("contact_open_failed"), true));
            ctx.request_repaint();
        }
    });
}

// Use the OS association, not a browser opener and never a command shell.
#[cfg(not(target_os = "linux"))]
fn open_contact_in_default_app(uri: &str) -> bool {
    if !(uri.starts_with("mailto:") || uri.starts_with("tel:")) {
        return false;
    }
    #[cfg(target_os = "macos")]
    {
        crate::macos_documents::open_contact(uri)
    }
    #[cfg(windows)]
    {
        use std::ffi::c_void;
        #[link(name = "shell32")]
        unsafe extern "system" {
            fn ShellExecuteW(
                window: *mut c_void,
                operation: *const u16,
                file: *const u16,
                parameters: *const u16,
                directory: *const u16,
                show: i32,
            ) -> isize;
        }
        let uri: Vec<_> = uri.encode_utf16().chain([0]).collect();
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                std::ptr::null(),
                uri.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
            ) > 32
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        false
    }
}

#[cfg(test)]
#[test]
fn spielwerkstatt_navigation_stays_in_the_current_workbook() {
    let Some(path) = std::env::var_os("DBMASTER_TEST_WORKBOOK") else {
        return;
    };
    let mut app = OctaApp::new(
        vec![],
        ui::settings::AppSettings {
            excel_max_auto_sheets: 10,
            ..Default::default()
        },
        ui::settings::IconVariant::Rose,
    );
    app.load_file(path.into());
    let ctx = egui::Context::default();
    let start = app
        .tabs
        .iter()
        .position(|tab| tab.sheet_name.as_deref() == Some("Start"))
        .unwrap();
    app.active_tab = start;
    app.handle_table_interaction(
        ui::table_view::TableInteraction {
            open_sheet_cell: Some("Impulse!A480".into()),
            ..Default::default()
        },
        &ctx,
    );
    let tab = &app.tabs[app.active_tab];
    assert_eq!(tab.sheet_name.as_deref(), Some("Impulse"));
    assert_eq!(tab.table_state.selected_cell, Some((478, 0)));
}

#[cfg(test)]
#[path = "interaction_tests.rs"]
mod tests;
