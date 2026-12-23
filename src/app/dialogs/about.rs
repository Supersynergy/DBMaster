//! Product identity and upstream attribution.

use eframe::egui;
use egui::RichText;

use dbmaster::ui::settings::{DialogSize, dialog_header, remember_dialog_rect, size_dialog_window};

use super::super::state::OctaApp;

const AUTHORS: &str = env!("CARGO_PKG_AUTHORS");
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
/// The published documentation site (GitHub Pages). Read from the manifest's
/// `homepage` so the URL lives in one place; Cargo does not export
/// `documentation`, only `homepage`.
const DOCUMENTATION: &str = env!("CARGO_PKG_HOMEPAGE");
const EMAIL: &str = "thorsten.foltz@live.com";

/// Strip the `<email>` suffix Cargo embeds in `CARGO_PKG_AUTHORS` so the
/// dialog shows just the name. The email is rendered separately as a
/// `mailto:` link below.
fn author_names(raw: &str) -> String {
    raw.split(',')
        .map(|entry| {
            let trimmed = entry.trim();
            match trimmed.find('<') {
                Some(idx) => trimmed[..idx].trim().to_string(),
                None => trimmed.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Open `mailto:<addr>` via the platform's default URL handler. egui's
/// built-in `hyperlink_to` routes through the `webbrowser` crate, which on
/// some platforms ignores the `mailto:` scheme and falls back to opening
/// the address as a web URL - so we shell out to the OS handler directly.
fn open_mailto(email: &str) {
    let _ = dbmaster::platform::open_with_system(&format!("mailto:{email}"));
}

/// Easter egg: clicking the "Octa" title eight times (one per tentacle)
/// reveals a hidden line. Counter is kept in egui's transient memory store
/// keyed by this id, so it survives frames but resets on app restart.
const TENTACLE_CLICK_ID: &str = "about_dialog_tentacle_clicks";

pub(crate) fn render_about_dialog(app: &mut OctaApp, ctx: &egui::Context) {
    if !app.show_about_dialog {
        return;
    }
    let screen_center = ctx.content_rect().center();
    let default_pos = screen_center - egui::vec2(180.0, 120.0);
    let mut close = false;

    let dialog_id = egui::Id::new("octa_about_dialog");
    let size_key = dialog_id.with("octa_dlg_size");
    let mut size = ctx.data_mut(|d| d.get_temp::<DialogSize>(size_key).unwrap_or_default());
    let minimized = size == DialogSize::Minimized;

    let window = egui::Window::new("octa_about")
        .id(dialog_id)
        .title_bar(false)
        .collapsible(false)
        .default_pos(default_pos);
    let window = size_dialog_window(ctx, dialog_id, size, window, |w| {
        w.default_width(360.0).resizable(true)
    });

    let inner = window.show(ctx, |ui| {
        if dialog_header(
            ui,
            "about_header",
            RichText::new(dbmaster::i18n::t("dialog.about_title")),
            &mut size,
        ) {
            close = true;
        }

        if minimized {
            return;
        }

        egui::Frame::new().inner_margin(16.0).show(ui, |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 5.0;
                dbmaster::ui::control_row::control_line(ui, |ui| {
                    if let Some(logo) = &app.welcome_logo_texture {
                        ui.image((logo.id(), egui::vec2(42.0, 42.0)));
                    }
                    ui.vertical(|ui| {
                        let title_id = egui::Id::new(TENTACLE_CLICK_ID);
                        let mut clicks: u8 = ui.data(|d| d.get_temp::<u8>(title_id).unwrap_or(0));
                        let title = ui
                            .add(
                                egui::Label::new(RichText::new("DBMaster").strong().size(20.0))
                                    .sense(egui::Sense::click()),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if title.clicked() {
                            clicks = clicks.saturating_add(1);
                            ui.data_mut(|d| d.insert_temp(title_id, clicks));
                        }
                        ui.add_space(4.0);
                        ui.label(format!(
                            "{} {}",
                            dbmaster::i18n::t("dialog.about_version"),
                            crate::product::version_label()
                        ));
                    });
                });
                ui.add_space(6.0);
                ui.separator();
                ui.label(format!(
                    "{} {}",
                    dbmaster::i18n::t("dialog.about_author"),
                    author_names(AUTHORS)
                ));
                ui.add_space(4.0);
                let email_link = ui
                    .add(egui::Link::new(EMAIL))
                    .on_hover_text(format!("mailto:{}", EMAIL));
                if email_link.clicked() {
                    open_mailto(EMAIL);
                }
                ui.add_space(4.0);
                ui.hyperlink_to(dbmaster::i18n::t("dialog.about_repo"), REPOSITORY)
                    .on_hover_text(REPOSITORY);
                ui.add_space(4.0);
                ui.hyperlink_to(dbmaster::i18n::t("dialog.about_docs"), DOCUMENTATION)
                    .on_hover_text(DOCUMENTATION);
                if ui
                    .data(|d| d.get_temp::<u8>(egui::Id::new(TENTACLE_CLICK_ID)))
                    .unwrap_or(0)
                    >= 8
                {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            "\u{1f419} Eight tentacles, eight clicks. \
                             You found the kraken's lair.",
                        )
                        .italics()
                        .size(11.0),
                    );
                }
                ui.add_space(12.0);
                if ui.button(dbmaster::i18n::t("common.close")).clicked() {
                    app.show_about_dialog = false;
                    ui.data_mut(|d| d.remove::<u8>(egui::Id::new(TENTACLE_CLICK_ID)));
                }
            });
        });
    });

    if let Some(inner) = inner {
        remember_dialog_rect(ctx, dialog_id, size, inner.response.rect);
    }
    ctx.data_mut(|d| {
        d.insert_temp(
            size_key,
            if close || !app.show_about_dialog {
                DialogSize::Normal
            } else {
                size
            },
        )
    });

    if close {
        app.show_about_dialog = false;
        ctx.data_mut(|d| d.remove::<u8>(egui::Id::new(TENTACLE_CLICK_ID)));
    }
}
