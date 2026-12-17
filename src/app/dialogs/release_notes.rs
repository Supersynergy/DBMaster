//! Offline release notes for the running DBMaster build.

use eframe::egui;

use crate::view_modes::markdown::render_pulldown;

use super::super::state::OctaApp;

fn notes_for(language: &str) -> &'static str {
    match language {
        "de" => include_str!("../../../release_notes.de.md"),
        _ => include_str!("../../../release_notes.md"),
    }
}

/// Whether the window should open on this launch.
///
/// `last_seen` is the version whose notes were dismissed with "Do not show
/// these notes again", so a later release opens the window again. A dev build
/// stays silent: `release_notes.md` describes the last real release, not
/// whatever is in the working tree.
pub(crate) fn should_show(show_setting: bool, last_seen: &str, version: &str) -> bool {
    show_setting && last_seen != version && version != "0.0.0-dev"
}

pub(crate) fn render_release_notes_dialog(app: &mut OctaApp, ctx: &egui::Context) {
    // Opening the user's document takes priority over automatic release notes.
    // Leave the notes pending, without marking them seen, until the workers
    // and dialogs that can finish that open have settled.
    if !app.pending_release_notes
        || !app.pending_open_queue.is_empty()
        || app.pending_open_file
        || !app.pending_loads.is_empty()
        || app.large_open_job.is_some()
        || app.large_convert_job.is_some()
        || app.pending_large_file_notice.is_some()
        || app.pending_table_picker.is_some()
        || app.pending_sheet_picker.is_some()
        || app.pending_file_repair.is_some()
        || app.pending_raw_perf_prompt.is_some()
        || app.passphrase_prompt.is_some()
        || !app.pending_date_pickers.is_empty()
        || !app.pending_number_pickers.is_empty()
        || app.pending_readonly_notice.is_some()
    {
        return;
    }
    let mut close = false;
    // Checked means "I have read these", recorded against this version only.
    //
    // Derived from the setting rather than kept in a local: this function runs
    // once per frame, so a plain `let mut hide = false` un-ticked the box on
    // the very next frame. Ticking it writes straight away, which also means
    // closing the window with the `x` cannot lose the answer.
    let revision = crate::product::notes_revision();
    let mut hide = app.settings.last_release_notes_version == revision;
    let notes = notes_for(&dbmaster::i18n::current_language());

    // Centred on first show via `default_pos`, NOT `anchor`: an anchored egui
    // window is pinned to that spot and ignores title-bar drags, so the notes
    // could be resized but never moved out of the way. `default_pos` only
    // places it the first time; egui remembers where the user drags it after.
    let viewport = ctx.viewport_rect();
    let size = egui::vec2(
        (viewport.width() - 24.0).clamp(260.0, 580.0),
        (viewport.height() - 24.0).clamp(200.0, 425.0),
    );
    let default_pos = ctx.viewport_rect().center() - size * 0.5;

    let title =
        dbmaster::i18n::t("release.whats_new").replace("{version}", &crate::product::version_label());

    let mut open = true;
    egui::Window::new(title)
        .id(egui::Id::new("dbmaster_release_notes"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_width(size.x)
        .default_height(size.y)
        .min_width(260.0)
        .min_height(200.0)
        .default_pos(default_pos)
        .show(ctx, |ui| {
            // Footer first: the notes get whatever height is left, so a long
            // changelog can never push the buttons off the window.
            egui::Panel::bottom("release_notes_footer")
                .frame(egui::Frame::default().inner_margin(egui::Margin::symmetric(0, 6)))
                .show(ui, |ui| {
                    dbmaster::ui::control_row::control_row(ui, |ui| {
                        if ui
                            .checkbox(&mut hide, dbmaster::i18n::t("release.dont_show"))
                            .on_hover_text(dbmaster::i18n::t("release.dont_show_hint"))
                            .changed()
                        {
                            app.settings.last_release_notes_version = if hide {
                                revision.to_string()
                            } else {
                                String::new()
                            };
                            app.settings.save();
                        }
                        if ui
                            .button(dbmaster::i18n::t("common.close"))
                            .on_hover_text(dbmaster::i18n::t("tabmem.close_hint"))
                            .clicked()
                        {
                            close = true;
                        }
                    });
                });

            egui::CentralPanel::default().show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("release_notes_body")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        render_pulldown(ui, notes, None);
                    });
            });
        });

    if close || !open {
        // The tick already recorded itself. Closing without it means "not
        // now", so the window comes back next start.
        app.pending_release_notes = false;
    }
}

#[cfg(test)]
#[path = "release_notes_tests.rs"]
mod tests;
