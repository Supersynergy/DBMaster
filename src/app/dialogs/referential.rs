//! Check one relationship or compare two explicitly selected snapshots.

#[path = "referential_compare.rs"]
mod comparison;

use eframe::egui;
use egui::RichText;
use dbmaster::i18n::t;
use dbmaster::ui::settings::{DialogSize, dialog_header, remember_dialog_rect, size_dialog_window};

use super::widgets::col_combo;
use crate::app::state::{OctaApp, ReferentialPick, ReferentialState, TabState};

pub(crate) fn render_referential_dialog(app: &mut OctaApp, ctx: &egui::Context) {
    let Some(mut st) = app.referential_dialog.take() else {
        return;
    };
    let mut close = false;
    let mut run = false;
    let mut size = st.size;
    let minimized = size == DialogSize::Minimized;
    let dialog_id = egui::Id::new("octa_referential_dialog");
    let window = egui::Window::new("octa_referential")
        .title_bar(false)
        .collapsible(false);
    let window = size_dialog_window(ctx, dialog_id, size, window, |w| {
        w.resizable(true).default_width(570.0).min_width(410.0)
    });

    let inner = window.show(ctx, |ui| {
        close = dialog_header(
            ui,
            "referential_header",
            RichText::new(t("refint.title")),
            &mut size,
        );
        if minimized {
            return;
        }
        if ui
            .checkbox(&mut st.compare, t("refint.compare"))
            .on_hover_text(t("refint.compare_hint"))
            .changed()
        {
            st.error = None;
        }
        if !st.compare {
            ui.label(RichText::new(t("refint.intro")).small());
        }
        egui::ScrollArea::vertical()
            .max_height(280.0)
            .show(ui, |ui| {
                let count = if st.compare { 4 } else { 2 };
                if st.compare {
                    ui.strong(t("refint.before"));
                }
                egui::Grid::new("referential_before")
                    .num_columns(3)
                    .spacing([8.0, 6.0])
                    .show(ui, |ui| {
                        dbmaster::ui::control_row::pin_control_height(ui);
                        for i in 0..2 {
                            if picker(ui, app, &mut st.picks[i], i) {
                                st.error = None;
                            }
                        }
                    });
                if count == 4 {
                    ui.separator();
                    ui.strong(t("refint.after"));
                    egui::Grid::new("referential_after")
                        .num_columns(3)
                        .spacing([8.0, 6.0])
                        .show(ui, |ui| {
                            dbmaster::ui::control_row::pin_control_height(ui);
                            for i in 2..4 {
                                if picker(ui, app, &mut st.picks[i], i) {
                                    st.error = None;
                                }
                            }
                        });
                }
            });
        let blocked = readiness(app, &st).err().map(t);
        if let Some(reason) = blocked
            .as_ref()
            .filter(|_| st.compare)
            .or(st.error.as_ref())
        {
            ui.colored_label(ui.visuals().warn_fg_color, reason);
        }
        dbmaster::ui::control_row::control_line(ui, |ui| {
            let button = ui
                .add_enabled(blocked.is_none(), egui::Button::new(t("refint.check")))
                .on_hover_text(t(if st.compare {
                    "refint.compare_hint"
                } else {
                    "refint.check_hint"
                }));
            if let Some(reason) = blocked {
                button.on_disabled_hover_text(reason);
            } else {
                run = button.clicked()
                    || (st.compare
                        && !egui::Popup::is_any_open(ctx)
                        && ctx.input_mut(|input| {
                            input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)
                        }));
            }
            close |= ui.button(t("common.cancel")).clicked();
        });
    });
    if let Some(inner) = inner.as_ref() {
        remember_dialog_rect(ctx, dialog_id, size, inner.response.rect);
    }
    st.size = size;
    if run {
        match execute(app, &st) {
            Ok(()) => return,
            Err(error) => st.error = Some(error),
        }
    }
    if !close {
        app.referential_dialog = Some(st);
    }
}

fn caption(tab: &TabState, column: Option<usize>) -> String {
    let title = tab.title_display();
    let path = if tab.db_origin.is_none() && tab.cloud_origin.is_none() && tab.api_origin.is_none()
    {
        tab.table
            .source_path
            .as_deref()
            .map(|p| format!(" ({p})"))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let col = column
        .map(|i| format!(" / {}", tab.table.columns[i].name))
        .unwrap_or_default();
    format!("{title}{path}{col} [#{}]", tab.id.0)
}

fn picker(ui: &mut egui::Ui, app: &OctaApp, pick: &mut ReferentialPick, slot: usize) -> bool {
    let label = if slot % 2 == 0 {
        "refint.parent"
    } else {
        "refint.child"
    };
    let hint = if slot % 2 == 0 {
        "refint.parent_hint"
    } else {
        "refint.child_hint"
    };
    let mut changed = false;
    ui.label(t(label)).on_hover_text(t(hint));
    let selected = app.tabs.iter().find(|tab| Some(tab.id) == pick.tab);
    egui::ComboBox::from_id_salt(("ri_tab", slot))
        .selected_text(
            selected
                .map(TabState::title_display)
                .unwrap_or_else(|| t("dialog.pv_pick")),
        )
        .width(165.0)
        .show_ui(ui, |ui| {
            for tab in &app.tabs {
                let active = Some(tab.id) == pick.tab;
                if ui.selectable_label(active, caption(tab, None)).clicked() && !active {
                    pick.tab = Some(tab.id);
                    pick.column = None;
                    changed = true;
                }
            }
        })
        .response
        .on_hover_text(t(hint));
    let selected = app.tabs.iter().find(|tab| Some(tab.id) == pick.tab);
    let columns = selected.map_or_else(Vec::new, |tab| {
        tab.table
            .columns
            .iter()
            .map(|col| col.name.clone())
            .collect()
    });
    let old = selected.and_then(|tab| resolve_column(tab, pick));
    let mut selected_col = old;
    col_combo(ui, &format!("ri_col_{slot}"), &mut selected_col, &columns).on_hover_text(t(hint));
    if selected_col != old
        && let Some(column) = selected
            .zip(selected_col)
            .and_then(|(tab, i)| tab.table.columns.get(i))
    {
        pick.column = Some((column.name.clone(), column.data_type.clone()));
        changed = true;
    }
    ui.end_row();
    changed
}

fn resolve_column(tab: &TabState, choice: &ReferentialPick) -> Option<usize> {
    let (name, data_type) = choice.column.as_ref()?;
    let mut candidates = tab
        .table
        .columns
        .iter()
        .enumerate()
        .filter(|(_, c)| c.name == *name);
    let (index, col) = candidates.next()?;
    (candidates.next().is_none() && col.data_type == *data_type).then_some(index)
}

fn complete(tab: &TabState) -> bool {
    tab.large.is_none()
        && !tab.source_has_more()
        && tab
            .server_view
            .as_ref()
            .is_none_or(|view| view.filters.is_empty())
        && tab
            .bg_loading_done
            .load(std::sync::atomic::Ordering::Relaxed)
        && tab.table.row_offset == 0
        && tab.view_task.is_none()
        && !tab.holds_rows()
        && !tab.bg_can_load_more
        && !tab.loading_all
        && !tab.is_chart_tab
        && !tab.raw_content_modified
        && tab.parse_error_banner.is_none()
        && tab.api_origin.is_none()
}

fn readiness(app: &OctaApp, st: &ReferentialState) -> Result<[(usize, usize); 4], &'static str> {
    let mut resolved = [(0, 0); 4];
    let count = if st.compare { 4 } else { 2 };
    for (i, pick) in st.picks.iter().take(count).enumerate() {
        let (index, tab) = app
            .tabs
            .iter()
            .enumerate()
            .find(|(_, tab)| Some(tab.id) == pick.tab)
            .ok_or(if st.compare {
                "refint.scope"
            } else {
                "refint.need_columns"
            })?;
        let col = resolve_column(tab, pick).ok_or(if st.compare {
            "refint.scope"
        } else {
            "refint.need_columns"
        })?;
        if st.compare && !complete(tab) {
            return Err("refint.scope");
        }
        resolved[i] = (index, col);
    }
    if st.compare {
        if resolved[0..2] == resolved[2..4] {
            return Err("refint.scope");
        }
        if !comparison::compatible_types(resolved.map(|(i, c)| (&app.tabs[i].table, c))) {
            return Err("refint.keys");
        }
    }
    Ok(resolved)
}

fn execute(app: &mut OctaApp, st: &ReferentialState) -> Result<(), String> {
    let selected = readiness(app, st).map_err(t)?;
    let [(p, pc), (c, cc), _, _] = selected;
    if !st.compare {
        app.open_referential_tab(p, pc, c, cc);
        return Ok(());
    }
    let report =
        comparison::compare(selected.map(|(i, c)| (&app.tabs[i].table, c))).map_err(|slot| {
            let (i, c) = selected[slot];
            format!("{}: {}", t("refint.keys"), caption(&app.tabs[i], Some(c)))
        })?;
    let [bp, bc, ap, ac] = selected.map(|(i, c)| caption(&app.tabs[i], Some(c)));
    let banner = format!(
        "{}: {bp} / {bc}\n{}: {ap} / {ac}\n{}: {} / {}",
        t("refint.before"),
        t("refint.after"),
        t("refint.examples"),
        report.shown,
        report.total
    );
    let mut tab = TabState::new(app.settings.default_search_mode);
    tab.table = report.table;
    tab.custom_tab_label = Some(t("refint.compare"));
    tab.tab_hint = Some(banner.clone());
    tab.parse_error_banner = Some(banner);
    app.tabs.push(tab);
    app.active_tab = app.tabs.len() - 1;
    Ok(())
}
