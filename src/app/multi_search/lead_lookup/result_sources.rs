//! View-only filtering of retained evidence. Never changes a request, status,
//! ranking, source binding or a verified original-row locator.

use std::{collections::{BTreeMap, BTreeSet}, path::{Path, PathBuf}};

use eframe::egui;
use dbmaster::i18n::t;
use dbmaster::ui::control_row::control_row;

use super::{Hit, file_label, mapping};

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
struct Source {
    path: PathBuf,
    tab: Option<u64>,
}

impl Source {
    fn from_hit(hit: &Hit) -> Self {
        Self { path: hit.path.clone(), tab: hit.tab }
    }

    fn caption(&self, same_caption: bool) -> String {
        if self.path.as_os_str().is_empty() {
            return self.tab.map_or_else(|| t("lead_result_source.title"), |id| format!("#{id}"));
        }
        let name = if same_caption { self.path.display().to_string() } else { file_label(&self.path) };
        if let Some(id) = self.tab { format!("{name} [#{id}]") } else { name }
    }

    fn matches(&self, hit: &Hit) -> bool {
        self.tab == hit.tab && self.path == hit.path
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Selection {
    source: Source,
    table: Option<String>,
}

#[derive(Default)]
pub(super) struct Effect {
    pub(super) changed: bool,
    pub(super) reveal: Option<PathBuf>,
}

#[derive(Default)]
pub(super) struct Filter {
    selected: Option<Selection>,
    focus: bool,
}

impl Filter {
    pub(super) fn focus(&mut self) {
        self.focus = true;
    }

    pub(super) fn active(&self) -> bool {
        self.selected.is_some()
    }

    pub(super) fn matches(&self, hit: &Hit) -> bool {
        self.selected.as_ref().is_none_or(|pick| {
            pick.source.matches(hit) && pick.table.as_ref().is_none_or(|table| table == &hit.table)
        })
    }

    #[cfg(test)]
    pub(super) fn retain<T>(&self, rows: &mut Vec<(T, Vec<&Hit>)>) {
        if self.active() {
            rows.retain(|(_, proofs)| proofs.first().is_some_and(|hit| self.matches(hit)));
        }
    }

    fn reveal_candidate<'a>(&'a self, options: &Options<'_>, ready: bool) -> Result<&'a Path, &'static str> {
        if !ready {
            return Err("lead_review.need_current");
        }
        let pick = self.selected.as_ref().ok_or("greyed.need_file")?;
        if !pick.source.path.is_absolute()
            || !options.tables.get(&pick.source).is_some_and(|tables| {
                pick.table.as_deref().is_none_or(|table| tables.contains(table))
            })
        {
            return Err("greyed.need_file");
        }
        Ok(&pick.source.path)
    }

    pub(super) fn show<'a>(
        &mut self,
        ui: &mut egui::Ui,
        hits: impl IntoIterator<Item = &'a Hit>,
        enabled: bool,
        allow_reveal: bool,
    ) -> Effect {
        let options = collect(hits);
        let mut reveal = None;
        let change_before = self.selected.clone();
        let all = t("lead_target.all");
        let caption = self.selected.as_ref().map_or_else(
            || all.clone(),
            |pick| {
                let name = pick.source.caption(options.same_caption(&pick.source));
                pick.table.as_ref().map_or_else(
                    || name.clone(),
                    |table| format!("{name} / {}", mapping::literal_caption(table)),
                )
            },
        );
        let hint = t("lead_result_source.hint");
        control_row(ui, |ui| {
            // Keep the focus target enabled after resetting a result set
            // whose evidence was withdrawn. The popup explains the empty set.
            let response = ui.add_enabled_ui(enabled, |ui| {
                egui::ComboBox::from_id_salt("lead_results_source")
                    .width(165.0)
                    .selected_text(format!("{}: {caption}", t("lead_result_source.title")))
                    .show_ui(ui, |ui| {
                        if ui.selectable_value(&mut self.selected, None, &all).on_hover_text(&hint).clicked() {
                            ui.close();
                        }
                        if options.tables.is_empty() {
                            ui.weak(t("search.no_matches"));
                        }
                        for (source, tables) in &options.tables {
                            let name = source.caption(options.same_caption(source));
                            let tip = if source.path.as_os_str().is_empty() {
                                name.clone()
                            } else {
                                source.path.display().to_string()
                            };
                            // One relation is already represented by its source
                            // option. Keep the table label visible in that case.
                            let title = if tables.len() == 1 {
                                format!("{name} / {}", mapping::literal_caption(tables.first().unwrap()))
                            } else {
                                name.clone()
                            };
                            if ui.selectable_value(&mut self.selected, Some(Selection {
                                source: source.clone(), table: None,
                            }), title).on_hover_text(&tip).clicked() {
                                ui.close();
                            }
                            if tables.len() > 1 {
                                ui.indent(("lead_result_tables", source), |ui| {
                                    for table in tables {
                                        if ui.selectable_value(&mut self.selected, Some(Selection {
                                            source: source.clone(), table: Some(table.to_string()),
                                        }), mapping::literal_caption(table)).on_hover_text(&tip).clicked() {
                                            ui.close();
                                        }
                                    }
                                });
                            }
                        }
                    })
                    .response
            }).inner.on_hover_text(&hint).on_disabled_hover_text(&hint);
            if self.focus && response.enabled() {
                response.scroll_to_me(Some(egui::Align::Center));
                response.request_focus();
                self.focus = false;
            }
            if self.active() && ui.add_enabled(enabled, egui::Button::new(&all).small())
                .on_hover_text(&hint)
                .clicked()
            {
                self.selected = None;
                response.request_focus();
            }
            if self.active() {
                let candidate = self.reveal_candidate(&options, enabled && allow_reveal);
                let mut button = ui.add_enabled(
                    candidate.is_ok(),
                    egui::Button::new(t("context_menu.reveal_file")).small().wrap(),
                );
                match candidate {
                    Ok(path) => {
                        button = button.on_hover_text(format!(
                            "{}\n{}", t("context_menu.reveal_file_hint"), path.display()
                        ));
                        if button.clicked() {
                            reveal = Some(path.to_path_buf());
                        }
                    }
                    Err(key) => { button.on_disabled_hover_text(t(key)); }
                }
            }
        });
        Effect { changed: self.selected != change_before, reveal }
    }
}

#[derive(Default)]
struct Options<'a> {
    tables: BTreeMap<Source, BTreeSet<&'a str>>,
    captions: BTreeMap<String, usize>,
}

impl Options<'_> {
    fn same_caption(&self, source: &Source) -> bool {
        self.captions.get(&file_label(&source.path)).is_some_and(|count| *count > 1)
    }
}

fn collect<'a>(hits: impl IntoIterator<Item = &'a Hit>) -> Options<'a> {
    let mut options = Options::default();
    for hit in hits {
        options.tables.entry(Source::from_hit(hit)).or_default().insert(&hit.table);
    }
    for source in options.tables.keys() {
        *options.captions.entry(file_label(&source.path)).or_default() += 1;
    }
    options
}

#[cfg(test)]
#[path = "result_sources_tests.rs"]
mod tests;
