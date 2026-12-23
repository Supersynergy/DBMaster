use eframe::egui;
use dbmaster::ui::control_row::{control_row, control_text_edit};

use super::*;

#[derive(Clone, Default)]
struct Panel {
    open: bool,
    focus_open: bool,
    focus_preview: bool,
    doc: Option<Arc<Document>>,
    bindings: ImportBindings,
    checked: Option<Review>,
    scan: Option<Arc<ModelScanJob>>,
    notice: Option<(bool, String)>,
}

fn window_id() -> egui::Id {
    egui::Id::new("dbmaster_model_import")
}

impl OctaApp {
    pub(crate) fn open_model_import(&mut self, ctx: &egui::Context) {
        self.load_lead_alias_config();
        ctx.data_mut(|d| {
            d.insert_temp(
                window_id(),
                Panel {
                    open: true,
                    focus_open: true,
                    ..Default::default()
                },
            )
        });
    }

    pub(crate) fn render_model_import(&mut self, ctx: &egui::Context) {
        let id = window_id();
        let Some(mut panel) = ctx.data_mut(|d| d.remove_temp::<Panel>(id)) else {
            return;
        };
        let mut open = panel.open;
        if open {
            egui::Window::new(t("model_import.title"))
                .id(id.with("window"))
                .open(&mut open)
                .default_width(620.0)
                .vscroll(true)
                .show(ctx, |ui| panel.show(self, ui));
        }
        if open && panel.open {
            ctx.data_mut(|d| d.insert_temp(id, panel));
        } else {
            panel.stop_scan();
        }
    }
}

fn table_caption(index: usize, tab: &TabState) -> String {
    format!("#{} · {}", index + 1, tab.title_display())
}

fn choose_tab(
    app: &OctaApp,
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
    native: bool,
    chosen: &mut Option<u64>,
) {
    control_row(ui, |ui| {
        ui.label(label);
        let text = chosen
            .and_then(|id| app.tabs.iter().enumerate().find(|(_, tab)| tab.id.0 == id))
            .map(|(index, tab)| table_caption(index, tab))
            .unwrap_or_else(|| t("model_import.select"));
        egui::ComboBox::from_id_salt(id)
            .selected_text(text)
            .show_ui(ui, |ui| {
                ui.selectable_value(chosen, None, t("model_import.select"));
                for (index, tab) in app.tabs.iter().enumerate() {
                    if allowed_tab(tab) && (!native || tab.table.source_path.is_some()) {
                        ui.selectable_value(chosen, Some(tab.id.0), table_caption(index, tab));
                    }
                }
            });
    });
}

fn suggest(app: &OctaApp, needs: &[ColumnNeed], bindings: &mut ImportBindings) {
    let mut used = BTreeSet::new();
    for need in needs {
        if let Some(selected) = need.key.selected(bindings) {
            used.insert((need.key.source, need.key.native, selected.to_owned()));
        }
    }
    for need in needs {
        if need.key.selected(bindings).is_some() {
            continue;
        }
        let Some(tab) = need.key.tab(bindings).and_then(|id| find_tab(app, id)) else {
            continue;
        };
        if compatible_columns(tab, need).contains(&need.key.name.as_str())
            && used.insert((need.key.source, need.key.native, need.key.name.clone()))
        {
            need.key.select(bindings, Some(need.key.name.clone()));
        }
    }
}

impl Panel {
    fn stop_scan(&mut self) {
        if let Some(scan) = self.scan.take() {
            scan.cancel();
        }
    }

    fn show(&mut self, app: &mut OctaApp, ui: &mut egui::Ui) {
        ui.label(t("model_import.scope"));
        let open = ui.button(t("model_import.open"));
        if std::mem::take(&mut self.focus_open) {
            open.request_focus();
        }
        if open.clicked()
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("JSON", &["json"])
                .pick_file()
        {
            self.doc = None;
            self.checked = None;
            self.stop_scan();
            self.bindings = ImportBindings::default();
            self.notice = None;
            match load(&path) {
                Ok(doc) => {
                    self.doc = Some(Arc::new(doc));
                    self.focus_preview = true;
                }
                Err(error) => self.notice = Some((true, error.to_string())),
            }
        }
        if let Some(doc) = self.doc.clone() {
            self.configure(app, &doc, ui);
            let mut status = self.scan.as_ref().map(|scan| scan.status());
            if matches!(status, Some(ModelScanStatus::Stale))
                || (self.scan.is_some()
                    && self.checked.as_ref().is_some_and(|reviewed| {
                        !reviewed.seals.iter().all(|seal| seal.confirms(app))
                    }))
            {
                self.stop_scan();
                self.checked = None;
                self.notice = Some((true, t("model_import.changed")));
                status = None;
            }
            let mut running = status.as_ref().is_some_and(ModelScanStatus::running);
            let mut cancel = running
                && ui
                    .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            let mut commit = false;
            control_row(ui, |ui| {
                let check = ui.add_enabled(!running, egui::Button::new(t("model_import.preview")));
                if std::mem::take(&mut self.focus_preview) {
                    check.request_focus();
                }
                if check.clicked() {
                    self.notice = None;
                    self.stop_scan();
                    let (reviewed, scan) = review_with_scan(app, &doc, &self.bindings, true);
                    self.checked = Some(reviewed);
                    status = None;
                    if let Some(scan) = scan {
                        match scan.start(ui.ctx().clone(), &app.long_tasks) {
                            Ok(job) => {
                                self.scan = Some(job);
                                status = Some(ModelScanStatus::Before);
                                running = true;
                            }
                            Err(_) => {
                                self.notice = Some((
                                    true,
                                    phrase(
                                        "The background preview could not be started.",
                                        "Die Hintergrundvorschau konnte nicht gestartet werden.",
                                    )
                                    .into(),
                                ));
                            }
                        }
                    }
                }
                if running {
                    let stop = ui.button(t("common.cancel")).on_hover_text(phrase(
                        "Stop the preview without applying the model.",
                        "Vorschau abbrechen, ohne das Modell zu übernehmen.",
                    ));
                    cancel |= stop.clicked();
                }
                commit = ui
                    .add_enabled(
                        !running
                            && self
                                .checked
                                .as_ref()
                                .is_some_and(|r| r.report.conflicts.is_empty()),
                        egui::Button::new(t("model_import.apply")),
                    )
                    .clicked();
            });
            if cancel {
                self.stop_scan();
                self.checked = None;
                self.focus_preview = true;
                self.notice = Some((
                    false,
                    phrase(
                        "Preview cancelled. Nothing was imported.",
                        "Vorschau abgebrochen. Es wurde nichts übernommen.",
                    )
                    .into(),
                ));
            } else if commit && let Some(checked) = self.checked.take() {
                self.stop_scan();
                self.notice = Some(match apply(app, &doc, &self.bindings, &checked) {
                    Ok(()) => (false, t("model_import.applied")),
                    Err(error) => (true, error.to_string()),
                });
            }
            if let Some(checked) = &self.checked {
                render_report(ui, &checked.report, !running);
                match status {
                    Some(ModelScanStatus::Before | ModelScanStatus::After) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(if matches!(status, Some(ModelScanStatus::Before)) {
                                phrase(
                                    "Searching with current mappings …",
                                    "Suche mit den aktuellen Zuordnungen …",
                                )
                            } else {
                                phrase(
                                    "Searching with planned mappings and formulas …",
                                    "Suche mit den geplanten Zuordnungen und Formeln …",
                                )
                            });
                        });
                    }
                    Some(ModelScanStatus::Ready(lines)) => {
                        for line in lines {
                            ui.label(line);
                        }
                    }
                    Some(ModelScanStatus::Incomplete | ModelScanStatus::IncompleteSources(_)) => {
                        ui.label(phrase(
                            "No comparison: the background preview was incomplete.",
                            "Kein Vergleich: Die Hintergrundvorschau war unvollständig.",
                        ));
                        if let Some(ModelScanStatus::IncompleteSources(lines)) = status {
                            for line in lines {
                                ui.label(line);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some((error, notice)) = &self.notice {
            if *error {
                ui.colored_label(ui.visuals().error_fg_color, notice);
            } else {
                ui.label(notice);
            }
        }
        if ui.button(t("common.close")).clicked() {
            self.open = false;
        }
    }

    fn configure(&mut self, app: &OctaApp, doc: &Document, ui: &mut egui::Ui) {
        let before = self.bindings.clone();
        let needs = column_needs(doc);
        ui.collapsing(t("model_import.bindings"), |ui| {
            for (i, kind) in doc.sources.iter().enumerate() {
                let slot = (i + 1) as Slot;
                let old = self.bindings.sources.get(&slot).copied();
                let mut selected = old;
                let native = *kind == SourceKind::NativeFile;
                let label = format!(
                    "{} {slot} · {}",
                    t("model_package.role"),
                    t(if native {
                        "model_import.native"
                    } else {
                        "model_import.table"
                    }),
                );
                choose_tab(app, ui, ("source", slot), &label, native, &mut selected);
                if old != selected {
                    self.bindings
                        .columns
                        .retain(|(source, _), _| *source != slot);
                    self.bindings
                        .native_tables
                        .retain(|(source, _), _| *source != slot);
                    self.bindings
                        .native_columns
                        .retain(|(source, _, _), _| *source != slot);
                    self.bindings.sources.remove(&slot);
                    if let Some(id) = selected {
                        self.bindings.sources.insert(slot, id);
                    }
                }
            }
            for (role, native) in native_slots(doc) {
                let old = self.bindings.native_tables.get(&(role, native)).copied();
                let mut selected = old;
                let label = format!(
                    "{} {role} / {} {native}",
                    t("model_package.role"),
                    t("model_import.table")
                );
                choose_tab(
                    app,
                    ui,
                    ("native_table", role, native),
                    &label,
                    true,
                    &mut selected,
                );
                if selected != old {
                    self.bindings
                        .native_columns
                        .retain(|(a, b, _), _| (*a, *b) != (role, native));
                    self.bindings.native_tables.remove(&(role, native));
                    if let Some(id) = selected {
                        self.bindings.native_tables.insert((role, native), id);
                    }
                }
            }
            if !needs.is_empty() && ui.button(t("model_import.suggest")).clicked() {
                suggest(app, &needs, &mut self.bindings);
            }
            for need in &needs {
                let mut value = need.key.selected(&self.bindings).map(str::to_owned);
                let old = value.clone();
                let compatible = need
                    .key
                    .tab(&self.bindings)
                    .and_then(|id| find_tab(app, id))
                    .map_or_else(Vec::new, |tab| compatible_columns(tab, need));
                control_row(ui, |ui| {
                    let label = need.key.label();
                    let ty = need.types.iter().cloned().collect::<Vec<_>>().join(" / ");
                    ui.label(if ty.is_empty() {
                        label
                    } else {
                        format!("{label} ({ty})")
                    });
                    egui::ComboBox::from_id_salt((
                        "column",
                        &need.key.name,
                        need.key.source,
                        need.key.native,
                    ))
                    .selected_text(value.clone().unwrap_or_else(|| t("model_import.select")))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut value, None, t("model_import.select"));
                        for column in compatible {
                            ui.selectable_value(&mut value, Some(column.to_owned()), column);
                        }
                    });
                });
                if value != old {
                    need.key.select(&mut self.bindings, value);
                }
            }
        });
        if !doc.parameters.is_empty() {
            ui.collapsing(t("model_package.parameters"), |ui| {
                for field in doc.parameter_fields() {
                    let slot = field.slot;
                    ui.push_id(slot, |ui| {
                        control_row(ui, |ui| {
                            let mut enabled = self.bindings.parameters.contains_key(&slot);
                            if ui
                                .checkbox(&mut enabled, field.caption())
                                .on_hover_text(t("model_names.input_hint"))
                                .changed()
                            {
                                if enabled {
                                    self.bindings.parameters.insert(slot, String::new());
                                } else {
                                    self.bindings.parameters.remove(&slot);
                                }
                            }
                            if let Some(value) = self.bindings.parameters.get_mut(&slot) {
                                if field.kind == ParameterKind::Boolean {
                                    let selected = if value.is_empty() {
                                        t("model_import.select")
                                    } else {
                                        value.clone()
                                    };
                                    egui::ComboBox::from_id_salt(("parameter_bool", slot))
                                        .selected_text(selected)
                                        .show_ui(ui, |ui| {
                                            for literal in ["true", "false"] {
                                                ui.selectable_value(
                                                    value,
                                                    literal.to_owned(),
                                                    literal,
                                                )
                                                .on_hover_text(t("model_names.input_hint"));
                                            }
                                        })
                                        .response
                                        .on_hover_text(t("model_names.input_hint"));
                                } else {
                                    control_text_edit(
                                        ui,
                                        146.0,
                                        egui::TextEdit::singleline(value).char_limit(4096),
                                    )
                                    .on_hover_text(t("model_names.input_hint"));
                                }
                            }
                        })
                    });
                }
            });
        }
        if before != self.bindings {
            self.checked = None;
            self.stop_scan();
            self.notice = None;
        }
    }
}

fn phrase(en: &'static str, de: &'static str) -> &'static str {
    if dbmaster::i18n::current_language() == "de" {
        de
    } else {
        en
    }
}

fn render_report(ui: &mut egui::Ui, report: &Report, ready: bool) {
    if !report.conflicts.is_empty() {
        ui.colored_label(ui.visuals().error_fg_color, t("model_import.conflicts"));
        for conflict in &report.conflicts {
            ui.label(conflict);
        }
    }
    if !report.formulas.is_empty() {
        ui.strong(t("model_package.formulas"));
        for summary in &report.formulas {
            ui.label(summary);
        }
    }
    if !report.search.is_empty() {
        ui.strong(t("model_package.search"));
        for summary in &report.search {
            ui.label(summary);
        }
    }
    if ready && report.conflicts.is_empty() {
        ui.label(t("model_import.ready"));
    }
}

#[cfg(test)]
pub(super) fn prime_keyboard_test(ctx: &egui::Context, doc: Document, bindings: ImportBindings) {
    ctx.data_mut(|d| {
        d.insert_temp(
            window_id(),
            Panel {
                open: true,
                focus_preview: true,
                doc: Some(Arc::new(doc)),
                bindings,
                ..Panel::default()
            },
        )
    });
}

#[cfg(test)]
pub(super) fn prime_running_test(
    app: &OctaApp,
    ctx: &egui::Context,
    doc: Document,
    bindings: ImportBindings,
) -> Arc<ModelScanJob> {
    let checked = Some(review(app, &doc, &bindings));
    let scan = ModelScanJob::pending_for_test();
    ctx.data_mut(|d| {
        d.insert_temp(
            window_id(),
            Panel {
                open: true,
                doc: Some(Arc::new(doc)),
                bindings,
                checked,
                scan: Some(Arc::clone(&scan)),
                ..Default::default()
            },
        )
    });
    scan
}
