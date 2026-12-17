//! Saved requests, not saved results. A template refers to open file sources
//! by canonical path and, for loaded files, stable relation/sheet identity.
//! A missing or ambiguous binding cannot silently broaden a search.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use eframe::egui;
use dbmaster::ui::settings::AppSettings;
use serde::{Deserialize, Serialize};

use super::{FieldScope, Hit, Query, ResultFilter, SourceKey, label};
use crate::app::state::TabState;

const FILENAME: &str = "lead-search-presets.json";
const MAX_DISK_BYTES: u64 = 512 * 1024;
const MAX_TEMPLATES: usize = 128;
const MAX_SOURCES: usize = 128;
const MAX_NAME_CHARS: usize = 80;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Order {
    #[default]
    Rank,
    Source,
    Company,
}

impl Order {
    pub(super) fn title(self, de: bool) -> &'static str {
        match self {
            Self::Rank => label(de, "Treffergüte", "Match quality"),
            Self::Source => label(de, "Quelle", "Source"),
            Self::Company => label(de, "Firma", "Company"),
        }
    }

    /// Keep exact identifiers first and exact name hits ahead of similar
    /// hits. Alternative sorts reorder retained results within those bands.
    pub(super) fn sort<'a, T>(self, rows: &mut [(T, Vec<&'a Hit>)]) {
        if self == Self::Rank {
            return;
        }
        let company = |hit: &'a Hit| -> Option<&'a str> {
            hit.context.company.as_ref().map(|(_, v)| v.as_str())
        };
        rows.sort_by(|(_, a), (_, b)| {
            let (a, b) = (a[0], b[0]);
            a.rank_band().cmp(&b.rank_band()).then_with(|| match self {
                Self::Rank => std::cmp::Ordering::Equal,
                Self::Source => a.path.cmp(&b.path).then_with(|| a.table.cmp(&b.table)),
                Self::Company => {
                    let (a, b) = (company(a), company(b));
                    a.is_none().cmp(&b.is_none()).then_with(|| a.cmp(&b))
                }
            })
        });
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Relation {
    File,
    Sheet(String),
    Table {
        schema: Option<String>,
        table: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Binding {
    Native(PathBuf),
    Loaded { path: PathBuf, relation: Relation },
}

impl Binding {
    fn path(&self) -> &Path {
        match self {
            Self::Native(path) | Self::Loaded { path, .. } => path,
        }
    }

    fn caption(&self) -> String {
        let path = self.path().display();
        match self {
            Self::Loaded {
                relation: Relation::Sheet(name),
                ..
            } => format!("{path} · {name}"),
            Self::Loaded {
                relation: Relation::Table { schema, table },
                ..
            } => {
                if let Some(schema) = schema {
                    format!("{path} · {schema}.{table}")
                } else {
                    format!("{path} · {table}")
                }
            }
            Self::Native(_)
            | Self::Loaded {
                relation: Relation::File,
                ..
            } => path.to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Scope {
    sources: BTreeSet<Binding>,
}

#[derive(Default)]
pub(super) struct Resolution {
    pub(super) selected: BTreeSet<SourceKey>,
    pub(super) native_paths: Vec<PathBuf>,
    pub(super) missing: Vec<String>,
    pub(super) ambiguous: Vec<String>,
}

impl Resolution {
    pub(super) fn ready(&self) -> bool {
        !self.selected.is_empty() && self.missing.is_empty() && self.ambiguous.is_empty()
    }

    pub(super) fn render_issues(&self, ui: &mut egui::Ui, de: bool) {
        for name in &self.missing {
            ui.small(format!(
                "{}: {name}",
                label(de, "Quelle nicht geöffnet", "Source not open")
            ));
        }
        for name in &self.ambiguous {
            ui.small(format!(
                "{}: {name}",
                label(de, "Mehrere passende Tabs", "Multiple matching tabs")
            ));
        }
    }
}

/// Constructed only when the preset controls are open or a frozen scope is
/// active. Canonicalizing a path never opens that data source in DBMaster.
pub(super) struct Catalogue {
    bindings: BTreeMap<SourceKey, Option<Binding>>,
}

impl Catalogue {
    pub(super) fn new(tabs: &[TabState], sources: &BTreeMap<SourceKey, (String, PathBuf)>) -> Self {
        let canonical = |path: &Path| path.canonicalize().ok().filter(|p| p.is_file());
        let bindings = sources
            .keys()
            .map(|key| {
                let binding = match key {
                    SourceKey::Native(path) => canonical(path).map(Binding::Native),
                    SourceKey::Loaded(id) => {
                        tabs.iter().find(|tab| tab.id.0 == *id).and_then(|tab| {
                            if tab.cloud_origin.is_some() || tab.compressed_origin.is_some() {
                                return None;
                            }
                            let (opened_as, target, _) = tab.lead_file_binding.as_ref()?;
                            let current = Path::new(tab.table.source_path.as_deref()?);
                            if current != opened_as || canonical(current).as_ref() != Some(target) {
                                return None;
                            }
                            let path = target.clone();
                            let relation = if let Some(meta) = &tab.table.db_meta {
                                Relation::Table {
                                    schema: meta.schema.clone(),
                                    table: meta.table_name.clone(),
                                }
                            } else if let Some(sheet) = &tab.sheet_name {
                                Relation::Sheet(sheet.clone())
                            } else {
                                Relation::File
                            };
                            Some(Binding::Loaded { path, relation })
                        })
                    }
                };
                (key.clone(), binding)
            })
            .collect();
        Self { bindings }
    }

    pub(super) fn capture(&self, selected: &BTreeSet<SourceKey>) -> Result<Scope> {
        if selected.is_empty() || selected.len() > MAX_SOURCES {
            bail!("Select between 1 and {MAX_SOURCES} sources to save.");
        }
        let sources = selected
            .iter()
            .map(|key| {
                self.bindings
                    .get(key)
                    .and_then(Option::as_ref)
                    .cloned()
                    .context("A selected tab has no verified local source. Reload or deselect it before saving.")
            })
            .collect::<Result<BTreeSet<_>>>()?;
        let scope = Scope { sources };
        if !self.resolve(&scope).ready() {
            bail!(
                "A selected source matches multiple open tabs. Close duplicate views before saving."
            );
        }
        Ok(scope)
    }

    pub(super) fn resolve(&self, scope: &Scope) -> Resolution {
        let mut result = Resolution::default();
        for wanted in &scope.sources {
            let mut candidates = self
                .bindings
                .iter()
                .filter(|(_, binding)| binding.as_ref() == Some(wanted))
                .map(|(key, _)| key);
            if let Some(key) = candidates.next() {
                if matches!(wanted, Binding::Loaded { .. }) && candidates.next().is_some() {
                    result.ambiguous.push(wanted.caption());
                } else {
                    // Native aliases refer to the same canonical DB; one
                    // alias is enough and cannot broaden the file scope.
                    result.selected.insert(key.clone());
                    if let Binding::Native(path) = wanted {
                        result.native_paths.push(path.clone());
                    }
                }
            } else {
                result.missing.push(wanted.caption());
            }
        }
        result
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Search {
    pub(super) query: String,
    pub(super) fields: FieldScope,
    pub(super) filter: ResultFilter,
    pub(super) order: Order,
    pub(super) scope: Scope,
}

impl Search {
    fn validate(&self) -> Result<()> {
        Query::for_scope(&self.query, &self.fields)?;
        if self.scope.sources.is_empty()
            || self.scope.sources.len() > MAX_SOURCES
            || self
                .scope
                .sources
                .iter()
                .any(|source| !source.path().is_absolute())
        {
            bail!("The template does not have a valid file scope.");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Template {
    pub(super) name: String,
    pub(super) search: Search,
}

type Entries = BTreeMap<String, Template>;

fn key(name: &str) -> Result<String> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        bail!("Use a name of 1–{MAX_NAME_CHARS} characters without control characters.");
    }
    Ok(name.to_lowercase())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    templates: Vec<Template>,
}

fn read(path: &Path) -> Result<Entries> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Entries::new()),
        Err(e) => return Err(e).context("Reading saved lead searches"),
    };
    let mut bytes = Vec::new();
    file.take(MAX_DISK_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_DISK_BYTES {
        bail!("Saved lead searches exceed the local configuration size limit.");
    }
    let store: Document =
        serde_json::from_slice(&bytes).context("Invalid saved lead searches; original retained")?;
    if store.version != 1 || store.templates.len() > MAX_TEMPLATES {
        bail!("Unsupported saved-search version or size; original retained.");
    }
    let mut entries = Entries::new();
    for template in store.templates {
        template.search.validate()?;
        if entries.insert(key(&template.name)?, template).is_some() {
            bail!("Duplicate search names; original retained.");
        }
    }
    Ok(entries)
}

/// Compare just the affected entry under an advisory lock, so another app
/// instance can write an unrelated template without losing either update.
fn write(
    path: &Path,
    key: &str,
    expected: Option<&Template>,
    value: Option<Template>,
) -> Result<Entries> {
    let parent = path.parent().context("No configuration directory.")?;
    fs::create_dir_all(parent)?;
    let mut opts = OpenOptions::new();
    opts.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let lock = opts.open(path.with_extension("lock"))?;
    lock.try_lock()
        .context("Saved searches are in use. Try again.")?;
    let mut current = read(path)?;
    if current.get(key) != expected {
        bail!("This name already exists or was changed. Reload the templates and try again.");
    }
    if let Some(template) = value {
        current.insert(key.to_owned(), template);
    } else {
        current.remove(key);
    }
    if current.len() > MAX_TEMPLATES {
        bail!("At most {MAX_TEMPLATES} searches can be saved.");
    }
    let data = serde_json::to_vec_pretty(&Document {
        version: 1,
        templates: current.values().cloned().collect(),
    })?;
    if data.len() as u64 > MAX_DISK_BYTES {
        bail!("Saved lead searches exceed the local configuration size limit.");
    }
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(&data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).context("Saving lead searches")?;
    Ok(current)
}

pub(super) enum Action {
    Apply(Template, bool),
    Save {
        name: String,
        replaces: Option<Template>,
    },
}

pub(super) struct Editor {
    path: Option<PathBuf>,
    entries: Entries,
    loaded: bool,
    pub(super) open: bool,
    selected: Option<String>,
    name: String,
    pending_delete: Option<Template>,
    error: Option<String>,
}

impl Default for Editor {
    fn default() -> Self {
        Self::at(AppSettings::config_dir().map(|dir| dir.join(FILENAME)))
    }
}

impl Editor {
    pub(super) fn at(path: Option<PathBuf>) -> Self {
        Self {
            path,
            entries: Entries::new(),
            loaded: false,
            open: false,
            selected: None,
            name: String::new(),
            pending_delete: None,
            error: None,
        }
    }

    fn reload(&mut self) -> Result<()> {
        self.entries = read(
            self.path
                .as_deref()
                .context("No configuration directory.")?,
        )?;
        self.error = None;
        self.pending_delete = None;
        Ok(())
    }

    pub(super) fn save(
        &mut self,
        name: String,
        search: Search,
        replaces: Option<Template>,
    ) -> Result<()> {
        let slug = key(&name)?;
        search.validate()?;
        let path = self
            .path
            .as_deref()
            .context("No configuration directory.")?;
        let value = Template {
            name: name.trim().to_owned(),
            search,
        };
        self.entries = write(path, &slug, replaces.as_ref(), Some(value))?;
        self.selected = Some(slug);
        self.loaded = true;
        self.error = None;
        Ok(())
    }

    pub(super) fn report(&mut self, error: anyhow::Error) {
        self.error = Some(format!("{error:#}"));
    }

    fn remove(&mut self, entry: &Template) -> Result<()> {
        let slug = key(&entry.name)?;
        let path = self
            .path
            .as_deref()
            .context("No configuration directory.")?;
        self.entries = write(path, &slug, Some(entry), None)?;
        self.selected = None;
        self.error = None;
        Ok(())
    }

    pub(super) fn window(
        &mut self,
        ctx: &egui::Context,
        de: bool,
        running: bool,
        sources: &Catalogue,
    ) -> Option<Action> {
        if !self.open {
            return None;
        }
        if !self.loaded {
            self.loaded = true;
            if let Err(error) = self.reload() {
                self.report(error);
            }
        }
        let mut open = self.open;
        let mut action = None;
        egui::Window::new(label(de, "Suchvorlagen", "Saved searches"))
            .id(egui::Id::new("lead_search_presets"))
            .default_width(510.0)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.small(label(de,
                    "Speichert Suchbegriffe und Quellen nur lokal. Treffer und Zellwerte werden nicht gespeichert.",
                    "Saves terms and sources locally. Search results and cell data are not stored."));
                if let Some(error) = &self.error {
                    ui.small(error);
                }
                dbmaster::ui::control_row::control_row(ui, |ui| {
                    if ui.button(label(de, "Neu lesen", "Reload")).clicked()
                        && let Err(error) = self.reload()
                    {
                        self.report(error);
                    }
                    egui::ComboBox::from_id_salt("saved_lead_selector")
                        .selected_text(self.selected.as_ref().and_then(|id| self.entries.get(id))
                            .map(|entry| entry.name.as_str())
                            .unwrap_or(label(de, "Vorlage wählen", "Choose a template")))
                        .show_ui(ui, |ui| {
                            for (id, entry) in &self.entries {
                                ui.selectable_value(&mut self.selected, Some(id.clone()), &entry.name);
                            }
                        });
                });
                if let Some(selected) = self.selected.as_ref().and_then(|id| self.entries.get(id)).cloned() {
                    let resolved = sources.resolve(&selected.search.scope);
                    egui::ScrollArea::vertical().id_salt("saved_lead_scope_errors").max_height(100.0)
                        .show(ui, |ui| resolved.render_issues(ui, de));
                    dbmaster::ui::control_row::control_row(ui, |ui| {
                        if ui.add_enabled(!running, egui::Button::new(label(de, "Übernehmen", "Apply"))).clicked() {
                            action = Some(Action::Apply(selected.clone(), false));
                        }
                        if ui.add_enabled(!running && resolved.ready(), egui::Button::new(label(de, "Ausführen", "Run"))).clicked() {
                            action = Some(Action::Apply(selected.clone(), true));
                        }
                        if ui.button(label(de, "Mit aktueller Suche ersetzen", "Replace with current search")).clicked() {
                            action = Some(Action::Save { name: selected.name.clone(), replaces: Some(selected.clone()) });
                        }
                        if ui.small_button(label(de, "Löschen …", "Delete…")).clicked() {
                            self.pending_delete = Some(selected);
                        }
                    });
                }
                if let Some(target) = self.pending_delete.clone() {
                    dbmaster::ui::control_row::control_row(ui, |ui| {
                        ui.label(format!("{} «{}»?", label(de, "Nur Vorlage löschen", "Delete only template"), target.name));
                        if ui.button(label(de, "Löschen bestätigen", "Confirm delete")).clicked() {
                            self.pending_delete = None;
                            if let Err(error) = self.remove(&target) { self.report(error); }
                        } else if ui.button(label(de, "Abbrechen", "Cancel")).clicked() {
                            self.pending_delete = None;
                        }
                    });
                }
                ui.separator();
                dbmaster::ui::control_row::control_line(ui, |ui| {
                    ui.add(egui::TextEdit::singleline(&mut self.name).char_limit(MAX_NAME_CHARS)
                        .hint_text(label(de, "Name der neuen Vorlage", "Name of new template")));
                    if ui.button(label(de, "Aktuelle Suche speichern", "Save current search")).clicked() {
                        action = Some(Action::Save { name: self.name.clone(), replaces: None });
                    }
                });
            });
        self.open = open;
        action
    }

    #[cfg(test)]
    pub(super) fn get(&mut self, name: &str) -> Result<Template> {
        self.reload()?;
        self.entries
            .get(&key(name)?)
            .cloned()
            .context("No such saved search")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::multi_search::lead_lookup::details::Facet;

    #[test]
    fn legacy_template_defaults_to_all_and_explicit_target_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("templates.json");
        let mut template = Template {
            name: "Lookup".into(),
            search: Search {
                query: "Acme".into(),
                fields: FieldScope::default(),
                filter: ResultFilter::All,
                order: Order::Rank,
                scope: Scope {
                    sources: BTreeSet::from([Binding::Native(dir.path().join("leads.duckdb"))]),
                },
            },
        };
        write(&path, "lookup", None, Some(template.clone())).unwrap();
        let legacy = std::fs::read_to_string(&path).unwrap();
        assert!(!legacy.contains("\"target\""));
        let previous = read(&path).unwrap();
        assert_eq!(previous["lookup"].search.fields.target, None);

        template.search.fields.target = Some(Facet::Company);
        write(
            &path,
            "lookup",
            previous.get("lookup"),
            Some(template.clone()),
        )
        .unwrap();
        let restored = read(&path).unwrap();
        assert_eq!(restored["lookup"], template);
        assert_eq!(
            restored["lookup"].search.fields.target,
            Some(Facet::Company)
        );
    }
}
