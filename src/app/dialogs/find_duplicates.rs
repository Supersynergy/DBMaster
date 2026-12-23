//! Find Duplicates dialog.
//!
//! Pick N key columns + an output mode, hit **Apply**, and the dialog
//! marks every duplicate row orange in place, opens a new tab containing
//! only the duplicates, filters the tab to (non-)repeats, drops the
//! repeats keeping the first or last occurrence, or merges each group into
//! one row by a rule per column. The engines live in
//! `dbmaster::data::duplicates::find_duplicate_rows`,
//! `dbmaster::data::dedupe::dedupe_dropped_indices` and
//! `dbmaster::data::merge_duplicates`; this file is only the picker + dispatch.

use eframe::egui;
use egui::RichText;

use dbmaster::data::dedupe::KeepWhich;
use dbmaster::data::duplicates::find_duplicate_rows;
use dbmaster::data::{CellValue, DataTable, MarkColor, MarkKey};
use dbmaster::ui::settings::{
    DialogSize, center_on_first_show, dialog_header, remember_dialog_rect, size_dialog_window,
};

use super::super::state::{DuplicateFilter, FindDuplicatesMode, OctaApp, TabState};
use super::merge_rules::{MergeRulesDraft, merge_rules_ui};

#[path = "find_duplicates_review.rs"]
mod review;
pub(crate) use review::DuplicateReview;

pub(crate) fn render_find_duplicates_dialog(app: &mut OctaApp, ctx: &egui::Context) {
    if app.duplicate_review.is_some() {
        app.render_duplicate_review(ctx);
        return;
    }
    if !app.tabs[app.active_tab].show_find_duplicates {
        return;
    }

    // Pull a snapshot of the column list and the modal state up front so
    // the inner closure doesn't need to borrow `app` twice.
    let col_names: Vec<String> = app.tabs[app.active_tab]
        .table
        .columns
        .iter()
        .map(|c| c.name.clone())
        .collect();
    let mut key_cols = app.tabs[app.active_tab].find_duplicates_key_cols.clone();
    let mut mode = app.tabs[app.active_tab].find_duplicates_mode;
    let mut merge_draft = app.tabs[app.active_tab].find_duplicates_merge.clone();
    let is_large = app.tabs[app.active_tab].large.is_some();
    let readonly = app.is_readonly();
    let drop_unavailable = review::unavailable(&app.tabs[app.active_tab], readonly);
    // Windowed filtering has no local equivalent. An explicitly selected
    // removal mode stays selected and reports why Preview is unavailable.
    if (is_large
        && matches!(
            mode,
            FindDuplicatesMode::FilterDuplicates | FindDuplicatesMode::FilterUnique
        ))
        || ((readonly || is_large) && matches!(mode, FindDuplicatesMode::Merge))
    {
        mode = FindDuplicatesMode::Highlight;
    }
    let mut close_requested = false;
    let mut run_requested = false;

    let dialog_id = egui::Id::new("octa_find_duplicates_dialog");
    let size_key = dialog_id.with("octa_dlg_size");
    let mut size = ctx.data_mut(|d| d.get_temp::<DialogSize>(size_key).unwrap_or_default());
    let minimized = size == DialogSize::Minimized;

    let center = center_on_first_show(ctx, egui::vec2(420.0, 460.0));
    let window = egui::Window::new("octa_find_duplicates")
        .id(dialog_id)
        .title_bar(false)
        .collapsible(false);
    let window = size_dialog_window(ctx, dialog_id, size, window, |w| {
        w.resizable(true)
            .default_width(420.0)
            .default_height(460.0)
            .min_width(320.0)
            .min_height(220.0)
            .default_pos(center)
    });

    let inner = window.show(ctx, |ui| {
        if dialog_header(
            ui,
            "find_duplicates_header",
            RichText::new(dbmaster::i18n::t("dialog.fd_title")),
            &mut size,
        ) {
            close_requested = true;
        }

        if minimized {
            return;
        }

        egui::Panel::bottom("find_duplicates_footer")
            .frame(egui::Frame::default().inner_margin(egui::Margin::symmetric(0, 8)))
            .show(ui, |ui| {
                dbmaster::ui::control_row::control_line(ui, |ui| {
                    // Removal opens a review first, so its button says so.
                    let dropping = matches!(mode, FindDuplicatesMode::Drop(_));
                    let can_run = !key_cols.is_empty() && (!dropping || drop_unavailable.is_none());
                    let label = if dropping {
                        "dialog.pv_preview"
                    } else {
                        "common.apply"
                    };
                    let run_btn =
                        ui.add_enabled(can_run, egui::Button::new(dbmaster::i18n::t(label)));
                    if ctx
                        .data_mut(|d| d.remove_temp::<bool>(review::preview_key()))
                        .unwrap_or(false)
                    {
                        run_btn.request_focus();
                    }
                    if run_btn.clicked() {
                        run_requested = true;
                    }
                    if !can_run {
                        let why = match &drop_unavailable {
                            Some(why) if dropping => why.clone(),
                            _ => dbmaster::i18n::t("dialog.fd_select_one"),
                        };
                        ui.label(
                            RichText::new(why)
                                .size(10.0)
                                .color(ui.visuals().weak_text_color()),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(dbmaster::i18n::t("common.cancel")).clicked() {
                            close_requested = true;
                        }
                    });
                });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("fd_body")
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(dbmaster::i18n::t("dialog.fd_key_columns"))
                            .strong()
                            .size(13.0),
                    );
                    ui.label(
                        RichText::new(dbmaster::i18n::t("dialog.fd_key_desc"))
                            .size(10.0)
                            .color(ui.visuals().weak_text_color()),
                    );
                    ui.add_space(4.0);

                    ui.horizontal(|ui| {
                        if ui
                            .small_button(dbmaster::i18n::t("dialog.sel_all"))
                            .clicked()
                        {
                            key_cols = (0..col_names.len()).collect();
                        }
                        if ui
                            .small_button(dbmaster::i18n::t("dialog.sel_none"))
                            .clicked()
                        {
                            key_cols.clear();
                        }
                        ui.label(
                            RichText::new(format!(
                                "{} {}",
                                key_cols.len(),
                                dbmaster::i18n::t("dialog.selected")
                            ))
                            .size(10.0)
                            .color(ui.visuals().weak_text_color()),
                        );
                    });
                    ui.separator();

                    egui::ScrollArea::vertical()
                        .max_height(220.0)
                        .show(ui, |ui| {
                            for (idx, name) in col_names.iter().enumerate() {
                                let mut on = key_cols.contains(&idx);
                                if ui.checkbox(&mut on, name).changed() {
                                    if on {
                                        key_cols.insert(idx);
                                    } else {
                                        key_cols.remove(&idx);
                                    }
                                }
                            }
                        });

                    ui.separator();
                    ui.label(
                        RichText::new(dbmaster::i18n::t("dialog.fd_what_to_do"))
                            .strong()
                            .size(13.0),
                    );
                    ui.radio_value(
                        &mut mode,
                        FindDuplicatesMode::Highlight,
                        dbmaster::i18n::t("dialog.fd_highlight"),
                    );
                    ui.radio_value(
                        &mut mode,
                        FindDuplicatesMode::NewTab,
                        dbmaster::i18n::t("dialog.fd_new_tab"),
                    );
                    // A large-file tab filters against the file in SQL and never
                    // builds the row vector these two narrow, so they cannot work
                    // there. Greyed with the reason rather than hidden.
                    ui.add_enabled_ui(!is_large, |ui| {
                        ui.radio_value(
                            &mut mode,
                            FindDuplicatesMode::FilterDuplicates,
                            dbmaster::i18n::t("dialog.fd_filter_dups"),
                        )
                        .on_hover_text(dbmaster::i18n::t("dialog.fd_filter_dups_hint"))
                        .on_disabled_hover_text(dbmaster::i18n::t("dialog.fd_filter_large"));
                        ui.radio_value(
                            &mut mode,
                            FindDuplicatesMode::FilterUnique,
                            dbmaster::i18n::t("dialog.fd_filter_unique"),
                        )
                        .on_hover_text(dbmaster::i18n::t("dialog.fd_filter_unique_hint"))
                        .on_disabled_hover_text(dbmaster::i18n::t("dialog.fd_filter_large"));
                    });
                    // Drop and Merge edit the table, so they follow the read-only
                    // chokepoint like every other edit path; a large-file tab holds
                    // one page, never the rows they would rewrite.
                    let edit_why = if is_large {
                        "dialog.fd_filter_large"
                    } else {
                        "transform.readonly"
                    };
                    ui.add_enabled_ui(!readonly && !is_large, |ui| {
                        let dropping = matches!(mode, FindDuplicatesMode::Drop(_));
                        if ui
                            .radio(dropping, dbmaster::i18n::t("dedupe.title"))
                            .on_hover_text(dbmaster::i18n::t("dedupe.menu_hint"))
                            .on_disabled_hover_text(dbmaster::i18n::t(edit_why))
                            .clicked()
                            && !dropping
                        {
                            mode = FindDuplicatesMode::Drop(KeepWhich::First);
                        }
                        if dropping {
                            ui.indent("fd_keep", |ui| {
                                ui.label(dbmaster::i18n::t("dedupe.keep_label"));
                                ui.radio_value(
                                    &mut mode,
                                    FindDuplicatesMode::Drop(KeepWhich::First),
                                    dbmaster::i18n::t("dedupe.keep_first"),
                                );
                                ui.radio_value(
                                    &mut mode,
                                    FindDuplicatesMode::Drop(KeepWhich::Last),
                                    dbmaster::i18n::t("dedupe.keep_last"),
                                );
                            });
                        }
                        let merging = matches!(mode, FindDuplicatesMode::Merge);
                        if ui
                            .radio(merging, dbmaster::i18n::t("merge.mode"))
                            .on_hover_text(dbmaster::i18n::t("merge.mode_hint"))
                            .on_disabled_hover_text(dbmaster::i18n::t(edit_why))
                            .clicked()
                        {
                            mode = FindDuplicatesMode::Merge;
                        }
                        if merging {
                            ui.indent("fd_merge", |ui| {
                                merge_rules_ui(
                                    ui,
                                    "fd_merge",
                                    &mut merge_draft,
                                    &app.tabs[app.active_tab].table,
                                );
                            });
                        }
                    });
                });
        });
    });

    if let Some(inner) = inner {
        remember_dialog_rect(ctx, dialog_id, size, inner.response.rect);
    }
    ctx.data_mut(|d| {
        d.insert_temp(
            size_key,
            if close_requested || run_requested {
                DialogSize::Normal
            } else {
                size
            },
        )
    });

    // Stash UI state changes back on the tab regardless of which button
    // closed the dialog.
    {
        let tab = &mut app.tabs[app.active_tab];
        tab.find_duplicates_key_cols = key_cols.clone();
        tab.find_duplicates_mode = mode;
        tab.find_duplicates_merge = merge_draft.clone();
    }

    if close_requested {
        app.tabs[app.active_tab].show_find_duplicates = false;
        return;
    }

    if !run_requested {
        return;
    }

    // --- Execute ---
    let key_cols_vec: Vec<usize> = {
        let mut v: Vec<usize> = key_cols.iter().copied().collect();
        v.sort_unstable();
        v
    };
    if let FindDuplicatesMode::Drop(keep) = mode {
        if app.open_duplicate_review(&key_cols_vec, keep) {
            app.return_duplicate_review_to_picker();
            app.tabs[app.active_tab].show_find_duplicates = false;
        }
        return;
    }
    let dup_rows: Vec<usize> = {
        let tab = &app.tabs[app.active_tab];
        find_duplicate_rows(&tab.table, &key_cols_vec)
    };

    if dup_rows.is_empty() {
        app.status_message = Some((
            dbmaster::i18n::t("dialog.fd_no_dups"),
            std::time::Instant::now(),
        ));
        app.tabs[app.active_tab].show_find_duplicates = false;
        return;
    }

    match mode {
        FindDuplicatesMode::Highlight => {
            let dup_count = dup_rows.len();
            let tab = &mut app.tabs[app.active_tab];
            // Marking is a replace, not an accumulate: without this, a second
            // run on different key columns leaves the first run's orange rows
            // behind and the colour stops meaning "duplicate". Goes through
            // `clear_mark` so the whole run is one undo step.
            let stale: Vec<MarkKey> = tab
                .table
                .marks
                .iter()
                .filter(|(k, c)| matches!(k, MarkKey::Row(_)) && **c == MarkColor::Orange)
                .map(|(k, _)| k.clone())
                .collect();
            for key in stale {
                tab.table.clear_mark(key);
            }
            for row_idx in dup_rows {
                tab.table.set_mark(MarkKey::Row(row_idx), MarkColor::Orange);
            }
            tab.configured_colours_changed();
            app.status_message = Some((
                format!(
                    "{} {} {} {}",
                    dbmaster::i18n::t("dialog.fd_marked"),
                    dup_count,
                    dbmaster::i18n::t("dialog.fd_dup_rows_orange"),
                    dbmaster::i18n::t("dialog.fd_marked_suffix")
                ),
                std::time::Instant::now(),
            ));
        }
        FindDuplicatesMode::NewTab => {
            let dup_count = dup_rows.len();
            let key_summary: String = key_cols_vec
                .iter()
                .filter_map(|&c| col_names.get(c))
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            let new_table =
                build_duplicates_table(&app.tabs[app.active_tab].table, &dup_rows, &key_summary);
            // Mirror `apply_loaded_table`'s tab-creation pattern: spawn a
            // fresh tab and activate it.
            let mut new_tab = TabState::new(app.settings.default_search_mode);
            new_tab.table = new_table;
            new_tab.filter_dirty = true;
            if new_tab.table.row_count() > 0 && new_tab.table.col_count() > 0 {
                new_tab.table_state.selected_cell = Some((0, 0));
            }
            app.tabs.push(new_tab);
            app.active_tab = app.tabs.len() - 1;
            app.status_message = Some((
                format!(
                    "{} {} {} ({}: {})",
                    dbmaster::i18n::t("dialog.fd_opened"),
                    dup_count,
                    dbmaster::i18n::t("dialog.fd_in_new_tab"),
                    dbmaster::i18n::t("dialog.fd_key_label"),
                    key_summary
                ),
                std::time::Instant::now(),
            ));
        }
        FindDuplicatesMode::FilterDuplicates | FindDuplicatesMode::FilterUnique => {
            let keep_duplicates = mode == FindDuplicatesMode::FilterDuplicates;
            let dup_count = dup_rows.len();
            let tab = &mut app.tabs[app.active_tab];
            let kept = if keep_duplicates {
                dup_count
            } else {
                tab.table.row_count().saturating_sub(dup_count)
            };
            tab.duplicate_filter = Some(DuplicateFilter {
                key_cols: key_cols_vec.clone(),
                keep_duplicates,
            });
            tab.duplicate_filter_cache = None;
            tab.filter_dirty = true;
            app.status_message = Some((
                dbmaster::i18n::t(if keep_duplicates {
                    "dialog.fd_filtered_dups"
                } else {
                    "dialog.fd_filtered_unique"
                })
                .replace("{n}", &kept.to_string()),
                std::time::Instant::now(),
            ));
        }
        FindDuplicatesMode::Drop(_) => unreachable!("handled by duplicate review"),
        FindDuplicatesMode::Merge => merge_duplicates(app, &key_cols_vec, &merge_draft),
    }

    app.tabs[app.active_tab].show_find_duplicates = false;
}

/// Apply the confirmed removal plan in descending row order.
fn apply_duplicate_rows(app: &mut OctaApp, key_cols: &[usize], keep: KeepWhich, dropped: &[usize]) {
    let key_names = app.column_names(key_cols);
    let removed = dropped.len();
    let tab = &mut app.tabs[app.active_tab];
    // Merge only after approval; otherwise each deletion has to remap
    // the remaining cell edits. A cancelled or empty preview never merges.
    tab.table.apply_edits();
    let undo_start = tab.table.undo_stack.len();
    for &row in dropped {
        tab.table.delete_row(row);
    }
    tab.table.coalesce_undo_since(undo_start);
    tab.table.structural_changes = true;
    tab.filter_dirty = true;
    tab.table_state.widths_initialized = false;
    tab.table_state.invalidate_row_heights();
    app.record_step(dbmaster::data::recipe::RecipeStep::DropDuplicates(
        dbmaster::data::recipe::DropDuplicates::new(key_names, keep),
    ));

    app.status_message = Some((
        format!("{removed} {}", dbmaster::i18n::t("dedupe.removed_status")),
        std::time::Instant::now(),
    ));
}

/// Merge each group of `key_cols` duplicates (empty = whole row) into one
/// row by `draft`'s rules, as one undo step.
pub(crate) fn merge_duplicates(app: &mut OctaApp, key_cols: &[usize], draft: &MergeRulesDraft) {
    if app.is_readonly() {
        return;
    }
    let active = app.active_tab;
    app.tabs[active].table.apply_edits();
    let groups = dbmaster::data::merge_duplicates::exact_groups(&app.tabs[active].table, key_cols);
    if merge_groups(app, groups, draft).is_some() {
        // By name, so the recipe replays on next month's file; a column left
        // on First is the step's default and stays out of the file.
        let names = app.column_names(&(0..draft.rules.len()).collect::<Vec<_>>());
        let named = names
            .iter()
            .zip(&draft.rules)
            .filter(|(_, r)| **r != dbmaster::data::merge_duplicates::MergeRule::First)
            .map(|(n, r)| (n.clone(), *r))
            .collect();
        let newest = draft.newest_by.and_then(|c| names.get(c).cloned());
        app.record_step(dbmaster::data::recipe::RecipeStep::MergeDuplicates(
            dbmaster::data::recipe::MergeDuplicates::new(app.column_names(key_cols), named, newest),
        ));
    }
}

/// Merge `groups` on the active tab by `draft`. One undo step; the status
/// line says how many rows became how many. `None` = nothing merged (no
/// groups, or a rule refused, which the status line names).
pub(crate) fn merge_groups(
    app: &mut OctaApp,
    groups: Vec<Vec<usize>>,
    draft: &MergeRulesDraft,
) -> Option<dbmaster::data::merge_duplicates::MergePlan> {
    let active = app.active_tab;
    let now = std::time::Instant::now();
    let plan = match dbmaster::data::merge_duplicates::plan(
        &app.tabs[active].table,
        &groups,
        &draft.rules,
        draft.newest_by,
    ) {
        Ok(p) if p.groups > 0 => p,
        Ok(_) => {
            app.status_message = Some((dbmaster::i18n::t("dialog.fd_no_dups"), now));
            return None;
        }
        Err(e) => {
            app.status_message = Some((format!("{e:#}"), now));
            return None;
        }
    };
    let tab = &mut app.tabs[active];
    let start = tab.table.undo_stack.len();
    dbmaster::data::merge_duplicates::apply(&mut tab.table, &plan);
    tab.table.coalesce_undo_since(start);
    tab.filter_dirty = true;
    tab.table_state.widths_initialized = false;
    app.status_message = Some((
        dbmaster::i18n::t("merge.merged_status")
            .replace(
                "{rows}",
                &dbmaster::ui::status_bar::format_number(plan.rows),
            )
            .replace(
                "{groups}",
                &dbmaster::ui::status_bar::format_number(plan.groups),
            ),
        now,
    ));
    Some(plan)
}

/// Clone the columns + the chosen rows out of `src` into a fresh
/// `DataTable`, with the values on screen: `find_duplicate_rows` matched on
/// them, pending edits included, so the stored rows alone would list values
/// that are not duplicates at all. The new table has no source path so Save
/// prompts for one - same convention as the Parse-in-new-tab flow. The
/// format-name string carries a hint about how the tab was produced so the
/// title is informative.
fn build_duplicates_table(src: &DataTable, rows: &[usize], key_summary: &str) -> DataTable {
    let mut copy = DataTable {
        columns: src.columns.clone(),
        rows: Vec::with_capacity(rows.len()),
        format_name: Some(format!(
            "{} {}",
            dbmaster::i18n::t("dialog.fd_dup_by"),
            key_summary
        )),
        ..DataTable::empty()
    };
    for &row_idx in rows {
        if row_idx < src.row_count() {
            copy.rows.push(
                (0..src.col_count())
                    .map(|col| src.get(row_idx, col).cloned().unwrap_or(CellValue::Null))
                    .collect(),
            );
        }
    }
    copy
}

#[cfg(test)]
#[path = "find_duplicates_tests.rs"]
mod tests;
