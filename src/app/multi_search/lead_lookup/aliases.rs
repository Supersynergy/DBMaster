//! Local, explicit company equivalences. Colliding spellings never expand.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

use eframe::egui;
use dbmaster::ui::control_row::{control_line, control_row};
use dbmaster::{i18n::t, ui::settings::AppSettings};
use serde::{Deserialize, Serialize};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

const MAX_BOOK_BYTES: usize = 256 * 1024;
const MAX_GROUPS: usize = 1024;
const MAX_ALIASES: usize = 12;
const MAX_NAME_CHARS: usize = 128;
const MAX_NAME_BYTES: usize = MAX_NAME_CHARS * 4;
const FILE_NAME: &str = "lead-company-aliases.json";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Book {
    groups: BTreeMap<String, Group>,
    owners: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Decision {
    None,
    Conflict,
    Unique(Expansion),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Expansion {
    pub(super) canonical: String,
    pub(super) keys: Vec<String>,
    pub(super) blocked: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Group {
    canonical: String,
    aliases: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    groups: Vec<Group>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    Invalid,
    Limit,
    Stale,
}

impl Failure {
    fn message(self) -> String {
        t(match self {
            Self::Invalid => "lead_alias.invalid",
            Self::Limit => "lead_alias.limit",
            Self::Stale => "lead_alias.stale",
        })
    }
}

type Result<T> = std::result::Result<T, Failure>;

fn normalized(raw: &str) -> Option<String> {
    if raw.len() > MAX_NAME_BYTES
        || raw.chars().count() > MAX_NAME_CHARS
        || raw.chars().any(char::is_control)
        || raw.contains('@')
        || raw.contains("://")
        || raw
            .trim_start()
            .get(..4)
            .is_some_and(|s| s.eq_ignore_ascii_case("www."))
    {
        return None;
    }
    let mut key = String::new();
    let mut separator = false;
    for ch in raw
        .nfd()
        .filter(|ch| !is_combining_mark(*ch))
        .flat_map(char::to_lowercase)
    {
        if ch.is_alphabetic() || ch.is_numeric() {
            if separator && !key.is_empty() {
                key.push(' ');
            }
            key.push(ch);
            separator = false;
        } else {
            separator = true;
        }
    }
    (!key.is_empty()).then_some(key)
}

impl Book {
    fn validated(groups: Vec<Group>) -> Result<Self> {
        if groups.len() > MAX_GROUPS {
            return Err(Failure::Limit);
        }
        let mut book = Self::default();
        for group in groups {
            let key = normalized(&group.canonical).ok_or(Failure::Invalid)?;
            if group.aliases.len() > MAX_ALIASES {
                return Err(Failure::Limit);
            }
            if book.groups.contains_key(&key) {
                return Err(Failure::Invalid);
            }
            let mut keys = BTreeSet::from([key.clone()]);
            for alias in &group.aliases {
                let alias = normalized(alias).ok_or(Failure::Invalid)?;
                if !keys.insert(alias) {
                    return Err(Failure::Invalid);
                }
            }
            for alias in keys {
                book.owners.entry(alias).or_default().insert(key.clone());
            }
            book.groups.insert(key, group);
        }
        Ok(book)
    }

    pub(super) fn resolve(&self, raw: &str) -> Decision {
        let Some(key) = normalized(raw) else {
            return Decision::None;
        };
        let Some(owners) = self.owners.get(&key) else {
            return Decision::None;
        };
        if owners.len() != 1 {
            return Decision::Conflict;
        }
        let Some(owner) = owners.first() else {
            return Decision::None;
        };
        let group = &self.groups[owner];
        let mut keys = BTreeSet::new();
        let mut blocked = 0;
        for spelling in
            std::iter::once(owner.clone()).chain(group.aliases.iter().filter_map(|s| normalized(s)))
        {
            if spelling == key {
                continue;
            }
            if self.owners[&spelling].len() > 1 {
                blocked += 1;
            } else {
                keys.insert(spelling);
            }
        }
        Decision::Unique(Expansion {
            canonical: group.canonical.clone(),
            keys: keys.into_iter().collect(),
            blocked,
        })
    }

    fn conflicts(&self, group: &Group) -> Vec<String> {
        std::iter::once(&group.canonical)
            .chain(&group.aliases)
            .filter(|raw| {
                normalized(raw)
                    .is_some_and(|key| self.owners.get(&key).is_some_and(|owners| owners.len() > 1))
            })
            .cloned()
            .collect()
    }

    #[cfg(test)]
    pub(super) fn test_groups(groups: &[(&str, &[&str])]) -> Self {
        Self::validated(
            groups
                .iter()
                .map(|(canonical, aliases)| Group {
                    canonical: (*canonical).into(),
                    aliases: aliases.iter().map(|alias| (*alias).into()).collect(),
                })
                .collect(),
        )
        .expect("valid alias fixture")
    }
}

#[derive(Default)]
struct Snapshot {
    book: Book,
    preimage: Option<Vec<u8>>,
}

fn regular_file(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err(Failure::Invalid),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(Failure::Invalid),
    }
}

fn read(path: &Path) -> Result<Snapshot> {
    if !regular_file(path)? {
        return Ok(Snapshot::default());
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| {
            file.take((MAX_BOOK_BYTES + 1) as u64)
                .read_to_end(&mut bytes)
        })
        .map_err(|_| Failure::Invalid)?;
    if bytes.len() > MAX_BOOK_BYTES {
        return Err(Failure::Limit);
    }
    let document: Document = serde_json::from_slice(&bytes).map_err(|_| Failure::Invalid)?;
    if document.version != 1 {
        return Err(Failure::Invalid);
    }
    Ok(Snapshot {
        book: Book::validated(document.groups)?,
        preimage: Some(bytes),
    })
}

fn write(path: &Path, expected: Option<&[u8]>, book: Book) -> Result<Snapshot> {
    let parent = path.parent().ok_or(Failure::Invalid)?;
    let bytes = serde_json::to_vec_pretty(&Document {
        version: 1,
        groups: book.groups.values().cloned().collect(),
    })
    .map_err(|_| Failure::Invalid)?;
    if bytes.len() > MAX_BOOK_BYTES {
        return Err(Failure::Limit);
    }
    fs::create_dir_all(parent).map_err(|_| Failure::Invalid)?;
    let lock_path = path.with_extension("lock");
    regular_file(&lock_path)?;
    let mut opts = OpenOptions::new();
    opts.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let lock = opts.open(lock_path).map_err(|_| Failure::Invalid)?;
    lock.try_lock().map_err(|_| Failure::Stale)?;
    if read(path)?.preimage.as_deref() != expected {
        return Err(Failure::Stale);
    }
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|_| Failure::Invalid)?;
    temp.write_all(&bytes)
        .and_then(|_| temp.as_file().sync_all())
        .map_err(|_| Failure::Invalid)?;
    if read(path)?.preimage.as_deref() != expected {
        return Err(Failure::Stale);
    }
    if expected.is_some() {
        temp.persist(path).map_err(|_| Failure::Invalid)?;
    } else {
        temp.persist_noclobber(path).map_err(|error| {
            if error.error.kind() == std::io::ErrorKind::AlreadyExists {
                Failure::Stale
            } else {
                Failure::Invalid
            }
        })?;
    }
    Ok(Snapshot {
        book,
        preimage: Some(bytes),
    })
}

#[derive(Default)]
pub(super) struct Editor {
    pub(super) open: bool,
    path: Option<PathBuf>,
    attempted: bool,
    loaded: bool,
    current: Snapshot,
    selected: Option<String>,
    canonical: String,
    aliases: String,
    confirm_delete: bool,
    undo_delete: Option<Group>,
    notice: Option<std::result::Result<(), Failure>>,
}

impl Editor {
    #[cfg(test)]
    pub(super) fn set_test_book(&mut self, book: Book) {
        self.attempted = true;
        self.current.book = book;
    }

    pub(super) fn book(&self) -> &Book {
        &self.current.book
    }

    pub(super) fn init(&mut self) {
        if self.attempted {
            return;
        }
        self.attempted = true;
        self.path = AppSettings::config_dir().map(|dir| dir.join(FILE_NAME));
        self.reload();
    }

    fn reload(&mut self) {
        match self.path.as_deref().ok_or(Failure::Invalid).and_then(read) {
            Ok(snapshot) => {
                self.current = snapshot;
                self.loaded = true;
                self.notice = None;
                self.confirm_delete = false;
                let selected = self.selected.clone();
                self.select(selected.filter(|key| self.current.book.groups.contains_key(key)));
            }
            Err(error) => {
                self.current = Snapshot::default();
                self.loaded = false;
                self.notice = Some(Err(error));
            }
        }
    }

    fn select(&mut self, key: Option<String>) {
        self.confirm_delete = false;
        self.selected = key;
        if let Some(group) = self
            .selected
            .as_ref()
            .and_then(|key| self.current.book.groups.get(key))
        {
            self.canonical.clone_from(&group.canonical);
            self.aliases = group.aliases.join("\n");
        } else {
            self.canonical.clear();
            self.aliases.clear();
        }
    }

    fn save(&mut self, remove: Option<&str>, group: Option<Group>) -> Result<()> {
        if !self.loaded {
            return Err(Failure::Invalid);
        }
        let mut groups = self.current.book.groups.clone();
        let removed = remove.and_then(|key| groups.remove(key));
        let next = if let Some(group) = group {
            let key = normalized(&group.canonical).ok_or(Failure::Invalid)?;
            if groups.contains_key(&key) {
                return Err(Failure::Invalid);
            }
            groups.insert(key.clone(), group);
            Some(key)
        } else {
            None
        };
        let snapshot = write(
            self.path.as_deref().ok_or(Failure::Invalid)?,
            self.current.preimage.as_deref(),
            Book::validated(groups.into_values().collect())?,
        )?;
        self.current = snapshot;
        if next.is_none() {
            self.undo_delete = removed;
        }
        self.select(next);
        Ok(())
    }

    pub(super) fn show(&mut self, ctx: &egui::Context, de: bool) {
        if !self.open {
            return;
        }
        self.init();
        let mut open = true;
        let mut reload = false;
        let mut select = None;
        enum Action {
            Save,
            Delete,
            Undo,
        }
        let mut action = None;
        egui::Window::new(t("lead_alias.title"))
            .id(egui::Id::new("lead_company_alias_editor"))
            .default_width(420.0)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(t("lead_alias.scope"));
                ui.horizontal(|ui| {
                    let add = ui.add_enabled(self.loaded, egui::Button::new("+").small());
                    if add
                        .on_hover_text(super::label(de, "Neue Aliasgruppe", "New alias group"))
                        .clicked()
                    {
                        select = Some(None);
                    }
                    if ui
                        .small_button(if de { "Neu laden" } else { "Reload" })
                        .clicked()
                    {
                        reload = true;
                    }
                    if self.undo_delete.is_some()
                        && ui
                            .add_enabled(
                                self.loaded,
                                egui::Button::new(if de {
                                    "Löschen rückgängig machen"
                                } else {
                                    "Undo delete"
                                })
                                .small(),
                            )
                            .clicked()
                    {
                        action = Some(Action::Undo);
                    }
                });
                if self.current.book.groups.is_empty() {
                    ui.small(t("lead_alias.none"));
                }
                egui::ScrollArea::vertical()
                    .id_salt("lead_company_alias_groups")
                    .max_height(130.0)
                    .show(ui, |ui| {
                        for (key, group) in &self.current.book.groups {
                            let conflicting = self.current.book.conflicts(group);
                            let response = ui.selectable_label(
                                self.selected.as_ref() == Some(key),
                                &group.canonical,
                            );
                            if response.clicked() {
                                select = Some(Some(key.clone()));
                            }
                            if !conflicting.is_empty() {
                                ui.small(format!(
                                    "{}: {}",
                                    t("lead_alias.conflict"),
                                    conflicting.join(", ")
                                ));
                            }
                        }
                    });
                ui.add_enabled_ui(self.loaded, |ui| {
                    ui.label(t("lead_alias.canonical"));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.canonical)
                            .char_limit(MAX_NAME_CHARS)
                            .desired_width(f32::INFINITY),
                    );
                    ui.label(t("lead_alias.aliases"));
                    ui.add(
                        egui::TextEdit::multiline(&mut self.aliases)
                            .char_limit((MAX_NAME_CHARS + 1) * MAX_ALIASES)
                            .desired_rows(5)
                            .desired_width(f32::INFINITY),
                    );
                    control_row(ui, |ui| {
                        if ui.button(t("lead_alias.save")).clicked() {
                            action = Some(Action::Save);
                        }
                        if self.selected.is_some() && ui.button(t("lead_alias.delete")).clicked() {
                            self.confirm_delete = true;
                        }
                    });
                    if self.confirm_delete {
                        ui.label(t("lead_alias.confirm_delete"));
                        control_line(ui, |ui| {
                            if ui.button(t("lead_alias.delete")).clicked() {
                                action = Some(Action::Delete);
                            }
                            if ui.button(t("common.cancel")).clicked() {
                                self.confirm_delete = false;
                            }
                        });
                    }
                });
                match self.notice {
                    Some(Ok(())) => {
                        ui.small(t("lead_alias.saved"));
                    }
                    Some(Err(error)) => {
                        ui.colored_label(ui.visuals().error_fg_color, error.message());
                    }
                    None => {}
                }
            });
        self.open = open;
        if reload {
            self.reload();
            return;
        }
        if let Some(selection) = select {
            self.select(selection);
            self.notice = None;
            return;
        }
        let selected = self.selected.clone();
        if let Some(action) = action {
            let result = match action {
                Action::Save => {
                    let aliases = self
                        .aliases
                        .lines()
                        .filter(|line| !line.is_empty())
                        .map(str::to_owned)
                        .collect();
                    self.save(
                        selected.as_deref(),
                        Some(Group {
                            canonical: self.canonical.clone(),
                            aliases,
                        }),
                    )
                }
                Action::Delete => self.save(selected.as_deref(), None),
                Action::Undo => {
                    let result = self.save(None, self.undo_delete.clone());
                    if result.is_ok() {
                        self.undo_delete = None;
                    }
                    result
                }
            };
            self.notice = Some(result);
        }
    }
}

#[cfg(test)]
#[path = "aliases_tests.rs"]
mod tests;
