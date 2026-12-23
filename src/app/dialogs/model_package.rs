//! Prepare a portable, data-free model, then show exactly what will be saved.

use std::{
    collections::BTreeMap,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use eframe::egui;
use dbmaster::i18n::t;
use dbmaster::ui::control_row::{control_row, control_text_edit};

use crate::app::state::OctaApp;

#[path = "model_package_names.rs"]
mod names;
#[path = "model_package_schema.rs"]
mod schema;
use names::ParameterField;
pub(crate) use schema::Document;
pub(crate) use schema::{
    Calculation, Column, Criterion, Detail, Facet, Filter, Formula, Input, LeadColumn, LeadField,
    Logic, MAX_FORMULAS, Mapping, Order, OutputSlot, ParameterKind, Results, Rule, Search, Slot,
    SourceKind,
};
use schema::{MAX_PARAMETERS, MAX_ROLES};

/// Deliberately separate from the serializable model.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum LiveSource {
    Table(u64),
    File(PathBuf),
}

#[derive(Default)]
pub(crate) struct Builder {
    model: Document,
    live: BTreeMap<LiveSource, Slot>,
    captions: Vec<String>,
}

impl Builder {
    pub(crate) fn source(
        &mut self,
        live: LiveSource,
        caption: impl FnOnce() -> String,
    ) -> Result<Slot> {
        if let Some(&known) = self.live.get(&live) {
            return Ok(known);
        }
        ensure!(
            self.model.sources.len() < MAX_ROLES,
            "{}",
            t("model_package.limit")
        );
        self.model.sources.push(match live {
            LiveSource::Table(_) => SourceKind::Table,
            LiveSource::File(_) => SourceKind::NativeFile,
        });
        let slot = self.model.sources.len() as Slot;
        self.live.insert(live, slot);
        self.captions.push(caption());
        Ok(slot)
    }

    pub(crate) fn parameter(&mut self, kind: ParameterKind) -> Result<Slot> {
        ensure!(
            self.model.parameters.len() < MAX_PARAMETERS,
            "{}",
            t("model_package.limit")
        );
        self.model.parameters.push(kind);
        Ok(self.model.parameters.len() as Slot)
    }
}

fn acyclic(edges: &[Vec<usize>]) -> bool {
    fn visit(i: usize, edges: &[Vec<usize>], marks: &mut [u8]) -> bool {
        match marks[i] {
            2 => true,
            1 => false,
            _ => {
                marks[i] = 1;
                if !edges[i].iter().all(|&next| visit(next, edges, marks)) {
                    return false;
                }
                marks[i] = 2;
                true
            }
        }
    }
    let mut marks = vec![0; edges.len()];
    (0..edges.len()).all(|i| visit(i, edges, &mut marks))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Options {
    search: bool,
    formulas: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct Preview {
    text: Arc<str>,
    counts: [usize; 3],
    captions: Arc<[String]>,
}

fn prepare(app: &mut OctaApp, options: Options) -> Result<Preview> {
    ensure!(
        options.search || options.formulas,
        "{}",
        t("model_package.choose")
    );
    let mut b = Builder::default();
    if options.formulas {
        b.model.formulas = app.portable_related_model(&mut b)?;
    }
    if options.search {
        b.model.search = Some(app.portable_lead_model(&mut b)?);
    }
    let bytes = b.model.encode()?;
    Ok(Preview {
        text: String::from_utf8(bytes)?.into(),
        counts: [
            b.model.sources.len(),
            b.model.parameters.len(),
            b.model.formulas.len(),
        ],
        captions: b.captions.into(),
    })
}

fn write_new(path: &Path, preview: &Preview) -> Result<()> {
    ensure!(
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json")),
        "{}",
        t("model_package.extension")
    );
    ensure!(
        path.symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
        "{}",
        t("model_package.occupied")
    );
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(preview.text.as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path)
        .with_context(|| t("model_package.occupied"))?;
    Ok(())
}

#[derive(Clone)]
struct NameDraft {
    base: Preview,
    fields: Vec<ParameterField>,
    aliases: Vec<String>,
}

impl NameDraft {
    fn new(base: Preview) -> Result<Self> {
        let doc = Document::decode(base.text.as_bytes())?;
        let fields = doc.parameter_fields();
        ensure!(!fields.is_empty(), "{}", t("model_names.need_slots"));
        let aliases = fields.iter().map(|f| f.suggested.clone()).collect();
        Ok(Self {
            base,
            fields,
            aliases,
        })
    }

    fn preview(&self) -> Result<Preview> {
        let doc = Document::decode(self.base.text.as_bytes())?
            .with_parameter_names(self.aliases.clone())
            .with_context(|| t("model_names.invalid"))?;
        let mut preview = self.base.clone();
        preview.text = String::from_utf8(doc.encode()?)?.into();
        Ok(preview)
    }
}

#[derive(Clone)]
struct Panel {
    open: bool,
    focus: bool,
    options: Options,
    named: bool,
    name_draft: Option<NameDraft>,
    preview: Option<Preview>,
    notice: Option<(bool, String)>,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            open: false,
            focus: false,
            options: Options {
                search: true,
                formulas: false,
            },
            named: false,
            name_draft: None,
            preview: None,
            notice: None,
        }
    }
}

impl Panel {
    fn rebuild_preview(&mut self, app: &mut OctaApp) -> Result<Preview> {
        let base = prepare(app, self.options)?;
        if !self.named {
            return Ok(base);
        }
        if self
            .name_draft
            .as_ref()
            .is_none_or(|draft| draft.base != base)
        {
            self.name_draft = None;
            self.name_draft = Some(NameDraft::new(base)?);
        }
        self.name_draft.as_ref().context("No name draft")?.preview()
    }

    fn check_before_save(&self, app: &mut OctaApp, expected: &Preview) -> Result<()> {
        let base = prepare(app, self.options)?;
        let current = if self.named {
            let draft = self
                .name_draft
                .as_ref()
                .filter(|draft| draft.base == base)
                .with_context(|| t("model_package.changed"))?;
            draft.preview()?
        } else {
            base
        };
        ensure!(current == *expected, "{}", t("model_package.changed"));
        Ok(())
    }

    fn edit_names(&mut self, ui: &mut egui::Ui) {
        let Some(draft) = &mut self.name_draft else {
            return;
        };
        let mut changed = false;
        egui::CollapsingHeader::new(t("model_names.editor"))
            .default_open(true)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("named_parameter_edits")
                    .max_height(240.0)
                    .show(ui, |ui| {
                        for (field, alias) in draft.fields.iter().zip(&mut draft.aliases) {
                            ui.push_id(("parameter_alias", field.slot), |ui| {
                                control_row(ui, |ui| {
                                    ui.label(format!("{} ({})", field.purpose, field.kind.label()));
                                    changed |= control_text_edit(
                                        ui,
                                        180.0,
                                        egui::TextEdit::singleline(alias)
                                            .hint_text(&field.suggested)
                                            .char_limit(256),
                                    )
                                    .on_hover_text(t("model_names.alias_hint"))
                                    .changed();
                                });
                            });
                        }
                    });
            });
        if changed {
            self.preview = None;
            self.notice = None;
        }
    }

    fn show(&mut self, app: &mut OctaApp, ui: &mut egui::Ui) {
        ui.label(t("model_package.scope"));
        let before = (self.options, self.named);
        control_row(ui, |ui| {
            ui.checkbox(&mut self.options.search, t("model_package.search"));
            ui.checkbox(&mut self.options.formulas, t("model_package.formulas"));
            ui.checkbox(&mut self.named, t("model_names.enable"))
                .on_hover_text(t("model_names.enable_hint"));
        });
        if before != (self.options, self.named) {
            self.preview = None;
            self.name_draft = None;
            self.notice = None;
        }
        if self.named {
            self.edit_names(ui);
        }
        let mut save = false;
        control_row(ui, |ui| {
            let check = ui.add_enabled(
                self.options.search || self.options.formulas,
                egui::Button::new(t("model_package.preview")),
            );
            if self.focus {
                self.focus = false;
                check.request_focus();
            }
            if check.clicked() {
                self.preview = None;
                self.notice = None;
                match self.rebuild_preview(app) {
                    Ok(preview) => self.preview = Some(preview),
                    Err(error) => self.notice = Some((true, error.to_string())),
                }
            }
            save = ui
                .add_enabled(
                    self.preview.is_some(),
                    egui::Button::new(t("model_package.save")),
                )
                .on_disabled_hover_text(t("model_names.preview_again"))
                .clicked();
        });
        if save && let Some(expected) = &self.preview {
            match self.check_before_save(app, expected) {
                Ok(()) => {
                    if let Some(mut path) = rfd::FileDialog::new()
                        .add_filter("JSON", &["json"])
                        .set_file_name(if self.named {
                            "dbmaster-template.json"
                        } else {
                            "dbmaster-model.json"
                        })
                        .save_file()
                    {
                        if path.extension().is_none() {
                            path.set_extension("json");
                        }
                        self.notice = Some(match write_new(&path, expected) {
                            Ok(()) => (false, t("model_package.saved")),
                            Err(error) => (true, error.to_string()),
                        });
                    }
                }
                Err(error) => {
                    self.preview = None;
                    self.notice = Some((true, error.to_string()));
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
        if let Some(preview) = &self.preview {
            let [sources, parameters, formulas] = preview.counts;
            ui.label(format!(
                "{}: {sources} · {}: {parameters} · {}: {formulas}",
                t("model_package.sources"),
                t("model_package.parameters"),
                t("model_package.formulas"),
            ));
            ui.collapsing(t("model_package.local"), |ui| {
                for (i, label) in preview.captions.iter().enumerate() {
                    ui.small(format!("{} {}: {label}", t("model_package.role"), i + 1));
                }
            });
            ui.strong(t("model_package.contents"));
            egui::ScrollArea::both()
                .id_salt("portable_model_json")
                .max_height(280.0)
                .show(ui, |ui| {
                    let mut text: &str = &preview.text;
                    ui.add(
                        egui::TextEdit::multiline(&mut text)
                            .font(egui::TextStyle::Monospace)
                            .code_editor()
                            .desired_rows(12),
                    );
                });
        }
        if ui.button(t("common.close")).clicked() {
            self.open = false;
        }
    }
}

fn panel_id() -> egui::Id {
    egui::Id::new("portable_model_export")
}

impl OctaApp {
    pub(crate) fn open_model_package(&mut self, ctx: &egui::Context) {
        let formulas = self.tabs.iter().any(|tab| !tab.related_recipes.is_empty());
        ctx.data_mut(|d| {
            d.insert_temp(
                panel_id(),
                Panel {
                    open: true,
                    focus: true,
                    options: Options {
                        formulas,
                        search: self.lead_model_active() || !formulas,
                    },
                    ..Panel::default()
                },
            )
        });
    }

    pub(crate) fn render_model_package(&mut self, ctx: &egui::Context) {
        let Some(mut panel) = ctx.data_mut(|d| d.remove_temp::<Panel>(panel_id())) else {
            return;
        };
        if !panel.open {
            return;
        }
        let mut open = true;
        egui::Window::new(t("model_package.title"))
            .id(panel_id().with("window"))
            .open(&mut open)
            .default_width(620.0)
            .vscroll(true)
            .show(ctx, |ui| panel.show(self, ui));
        if open && panel.open {
            ctx.data_mut(|d| d.insert_temp(panel_id(), panel));
        }
    }
}

#[cfg(test)]
#[path = "model_package_tests.rs"]
mod tests;
