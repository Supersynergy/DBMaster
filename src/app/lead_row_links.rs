//! A keyboard route to the same validated targets as the row-number menu.

use std::sync::Arc;

use eframe::egui;
use dbmaster::data::ViewMode;
use dbmaster::i18n::t;
use dbmaster::ui::table_view::{RowLinkChoice, row_link_choices};

use super::OctaApp;
use super::state::TabState;
use super::tabs::TabId;

fn id() -> egui::Id {
    egui::Id::new("dbmaster_lead_row_links")
}

fn selected_row(tab: &TabState) -> Result<usize, &'static str> {
    if tab.view_mode != ViewMode::Table {
        return Err("greyed.need_table_view");
    }
    let st = &tab.table_state;
    let row = match st.selected_rows.len() {
        1 => st.selected_rows.iter().copied().next(),
        0 if st.selected_cols.is_empty() => st.selected_cell.map(|(row, _)| row),
        _ => None,
    }
    .filter(|row| st.selected_cells.iter().all(|(r, _)| r == row))
    .filter(|row| tab.filtered_rows.contains(row))
    .ok_or("row_links.select_one")?;
    Ok(row)
}

#[derive(Clone)]
struct Picker {
    tab: TabId,
    row: usize,
    offset: usize,
    choices: Vec<RowLinkChoice>,
    focus: Option<egui::Id>,
    initial: bool,
}

pub(super) fn picker_open(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<Arc<Picker>>(id()).is_some())
}

impl OctaApp {
    pub(super) fn row_links_unavailable(&self) -> Option<String> {
        let tab = self.tabs.get(self.active_tab)?;
        match selected_row(tab) {
            Err(key) => Some(t(key)),
            Ok(row) if row_link_choices(&tab.table, row).is_empty() => Some(t("row_links.none")),
            Ok(_) => None,
        }
    }

    pub(super) fn open_row_links(&self, ctx: &egui::Context) {
        let Some(tab) = self.tabs.get(self.active_tab) else {
            return;
        };
        let Ok(row) = selected_row(tab) else {
            return;
        };
        let choices = row_link_choices(&tab.table, row);
        if choices.is_empty() {
            return;
        }
        let focus = ctx.memory(|m| m.focused());
        ctx.data_mut(|d| {
            d.insert_temp(
                id(),
                Arc::new(Picker {
                    tab: tab.id,
                    row,
                    offset: tab.table.row_offset,
                    choices,
                    focus,
                    initial: true,
                }),
            );
        });
        ctx.request_repaint();
    }

    pub(super) fn render_row_links(&mut self, ctx: &egui::Context) {
        let Some(mut picker) = ctx.data_mut(|d| {
            let picker = d.get_temp::<Arc<Picker>>(id());
            d.remove::<Arc<Picker>>(id());
            picker
        }) else {
            return;
        };
        let restore = || {
            ctx.memory_mut(|m| {
                if let Some(focus) = picker.focus {
                    m.request_focus(focus);
                } else {
                    m.stop_text_input();
                }
            });
        };
        let matches = self.tabs.get(self.active_tab).is_some_and(|tab| {
            tab.id == picker.tab
                && tab.table.row_offset == picker.offset
                && selected_row(tab) == Ok(picker.row)
                && row_link_choices(&tab.table, picker.row) == picker.choices
        });
        if !matches {
            restore();
            return;
        }

        let modal = egui::Modal::new(id()).show(ctx, |ui| {
            let rect = ctx.content_rect();
            ui.set_width((rect.width() - 36.0).clamp(180.0, 440.0));
            ui.heading(t("row_links.command"));
            // Keep focus on a harmless control when the picker opens. A
            // held Enter from the command palette cannot contact someone.
            let close = ui
                .button(t("tabmem.close"))
                .on_hover_text(t("tabmem.close_hint"));
            if picker.initial {
                close.request_focus();
            }
            ui.separator();
            let mut target = None;
            egui::ScrollArea::vertical()
                .max_height((rect.height() - 120.0).clamp(95.0, 300.0))
                .show(ui, |ui| {
                    for choice in &picker.choices {
                        let tip = format!("{}\n{}", choice.column, choice.uri);
                        if ui
                            .push_id(&choice.uri, |ui| ui.button(&choice.label))
                            .inner
                            .on_hover_text(tip)
                            .clicked()
                        {
                            target = Some(choice.clone());
                        }
                    }
                });
            (close.clicked(), target)
        });
        let should_close = modal.should_close();
        let (dismiss, target) = modal.inner;
        if dismiss || should_close {
            restore();
        } else if let Some(choice) = target {
            restore();
            if choice.web {
                ctx.open_url(egui::OpenUrl::new_tab(choice.uri));
            } else {
                self.open_contact_uri(ctx, choice.uri);
            }
        } else {
            Arc::make_mut(&mut picker).initial = false;
            ctx.data_mut(|d| d.insert_temp(id(), picker));
        }
    }
}
