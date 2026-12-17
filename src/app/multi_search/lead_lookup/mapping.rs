//! Package-private field preferences and catalogue editor. File-backed rules
//! contain names only (never cell values); writes are opt-in and merge under a
//! lock. Scratch tables keep rules in this app session.

use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
};

use anyhow::{Context, Result, bail};
use eframe::egui;
use dbmaster::ui::settings::AppSettings;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use super::{
    CheckedNative, DuckBinding, NativeAliases, NativeBinding, NativeInputs, Role, SourceKey, label,
    open,
};
use crate::app::state::TabState;

const MAX_FILE: u64 = 512 * 1024;
const FILENAME: &str = "lead-fields.json";
const SPACE_FILE: &str = "lead-id-spaces.json";
const MAX_SPACE_CHARS: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) struct TableKey {
    path: PathBuf,
    schema: String,
    table: String,
}

impl TableKey {
    pub(super) fn native(path: &Path, schema: &str, table: &str) -> Self {
        Self {
            path: path.to_owned(),
            schema: schema.to_owned(),
            table: table.to_owned(),
        }
    }

    fn from_tab(tab: &TabState) -> Option<Self> {
        let path = PathBuf::from(tab.table.source_path.as_deref()?);
        let db = tab.table.db_meta.as_ref();
        Some(Self {
            path: path.canonicalize().unwrap_or(path),
            schema: db.and_then(|m| m.schema.clone()).unwrap_or_default(),
            table: db
                .map(|m| m.table_name.clone())
                .or_else(|| tab.sheet_name.clone())
                .unwrap_or_default(),
        })
    }

    fn caption(&self, de: bool) -> String {
        if self.table.is_empty() {
            label(de, "Dateitabelle", "File table").into()
        } else if self.schema.is_empty() {
            literal_caption(&self.table)
        } else {
            format!("{}.{}", literal_caption(&self.schema), literal_caption(&self.table))
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Rule {
    Ignore,
    Id,
    Email,
    Company,
    Person,
    City,
}

impl Rule {
    fn caption(self, de: bool) -> &'static str {
        match self {
            Self::Ignore => label(de, "Ignorieren", "Ignore"),
            Self::Id => "ID",
            Self::Email => label(de, "E-Mail", "Email"),
            Self::Company => label(de, "Firma", "Company"),
            Self::Person => label(de, "Person", "Person"),
            Self::City => label(de, "Ort (Kontext)", "City (context)"),
        }
    }

    pub(super) fn supported(self, ty: &str) -> bool {
        match self {
            Self::Ignore => true,
            Self::Id => Role::Id.supports(ty),
            _ => ty == "VARCHAR",
        }
    }
}

pub(super) type Rules = BTreeMap<String, Rule>;
pub(super) type Spaces = BTreeMap<String, String>;
type FileRules = BTreeMap<TableKey, Rules>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Mappings {
    files: FileRules,
    scratch: BTreeMap<u64, Rules>,
    imported_tabs: BTreeMap<u64, (Rules, Spaces)>,
    file_spaces: BTreeMap<TableKey, Spaces>,
    scratch_spaces: BTreeMap<u64, Spaces>,
}

impl Mappings {
    pub(super) fn decision_context(
        &self,
        native: &std::collections::BTreeSet<PathBuf>,
    ) -> Result<Vec<u8>> {
        let fields: Vec<_> = self
            .files
            .iter()
            .filter(|(key, _)| native.contains(&key.path))
            .collect();
        let spaces: Vec<_> = self
            .file_spaces
            .iter()
            .filter(|(key, _)| native.contains(&key.path))
            .collect();
        Ok(serde_json::to_vec(&(fields, spaces))?)
    }

    pub(super) fn import_tab(&mut self, id: u64, rules: Rules, spaces: Spaces) {
        self.imported_tabs.insert(id, (rules, spaces));
    }

    pub(super) fn import_native(&mut self, key: TableKey, rules: Rules, spaces: Spaces) {
        set(&mut self.files, key.clone(), rules);
        set(&mut self.file_spaces, key, spaces);
    }

    pub(super) fn portable_native_tables(
        &self,
        path: &Path,
    ) -> Vec<(Option<&Rules>, Option<&Spaces>)> {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_owned());
        let keys: std::collections::BTreeSet<_> = self
            .files
            .keys()
            .chain(self.file_spaces.keys())
            .filter(|key| key.path == canonical || key.path == path)
            .collect();
        keys.into_iter()
            .map(|key| (self.files.get(key), self.file_spaces.get(key)))
            .collect()
    }

    pub(super) fn native_rules(&self, path: &Path, schema: &str, table: &str) -> Option<&Rules> {
        self.files.get(&TableKey::native(path, schema, table))
    }

    pub(super) fn tab_rules(&self, tab: &TabState) -> Option<&Rules> {
        if let Some((rules, _)) = self.imported_tabs.get(&tab.id.0) {
            return Some(rules);
        }
        if let Some(key) = TableKey::from_tab(tab) {
            self.files.get(&key)
        } else {
            self.scratch.get(&tab.id.0)
        }
    }

    pub(super) fn native_spaces(&self, path: &Path, schema: &str, table: &str) -> Option<&Spaces> {
        self.file_spaces.get(&TableKey::native(path, schema, table))
    }

    pub(super) fn tab_spaces(&self, tab: &TabState) -> Option<&Spaces> {
        if let Some((_, spaces)) = self.imported_tabs.get(&tab.id.0) {
            return Some(spaces);
        }
        if let Some(key) = TableKey::from_tab(tab) {
            self.file_spaces.get(&key)
        } else {
            self.scratch_spaces.get(&tab.id.0)
        }
    }

    fn spaces(&self, key: &EditKey) -> Option<&Spaces> {
        match key {
            EditKey::File(key) => self.file_spaces.get(key),
            EditKey::Scratch(id) => self.scratch_spaces.get(id),
        }
    }

    fn commit_spaces(
        &mut self,
        location: Option<&Path>,
        key: &EditKey,
        base: &Spaces,
        mut values: Spaces,
    ) -> Result<()> {
        for value in values.values_mut() {
            *value = value.trim().to_owned();
            if value.chars().count() > MAX_SPACE_CHARS || value.chars().any(char::is_control) {
                bail!(
                    "ID namespaces must be at most {MAX_SPACE_CHARS} characters and contain no control characters."
                );
            }
        }
        values.retain(|_, value| !value.is_empty());
        match key {
            EditKey::Scratch(id) => set(&mut self.scratch_spaces, *id, values),
            EditKey::File(key) => {
                let location = location.context("No writable configuration location.")?;
                self.file_spaces =
                    save_data(&location.with_file_name(SPACE_FILE), key, base, values)?;
            }
        }
        Ok(())
    }

    fn rules(&self, key: &EditKey) -> Option<&Rules> {
        match key {
            EditKey::File(key) => self.files.get(key),
            EditKey::Scratch(id) => self.scratch.get(id),
        }
    }

    fn commit(
        &mut self,
        location: Option<&Path>,
        key: &EditKey,
        base: &Rules,
        rules: Rules,
    ) -> Result<()> {
        match key {
            EditKey::Scratch(id) => set(&mut self.scratch, *id, rules),
            EditKey::File(key) => {
                let location = location.context("No writable configuration location.")?;
                self.files = save_entry(location, key, base, rules)?;
            }
        }
        Ok(())
    }
}

pub(super) fn namespace(spaces: Option<&Spaces>, field: &str) -> Option<String> {
    let value = spaces?.get(field)?.trim();
    (!value.is_empty()
        && value.chars().count() <= MAX_SPACE_CHARS
        && !value.chars().any(char::is_control))
    .then(|| value.to_owned())
}

pub(super) fn explicit_rule(rules: Option<&Rules>, name: &str) -> Option<Rule> {
    rules.and_then(|r| r.get(name)).copied()
}

pub(super) fn role(rules: Option<&Rules>, name: &str, ty: &str) -> Option<Role> {
    match explicit_rule(rules, name) {
        None => Role::classify(name, ty),
        Some(rule) if rule.supported(ty) => match rule {
            Rule::Id => Some(Role::Id),
            Rule::Email => Some(Role::Email),
            Rule::Company => Some(Role::Company),
            Rule::Person => Some(Role::Person),
            Rule::Ignore | Rule::City => None,
        },
        Some(_) => None,
    }
}

fn city_label(name: &str) -> bool {
    let name: String = name
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    matches!(
        name.as_str(),
        "city" | "ort" | "stadt" | "town" | "locality" | "contactcity" | "companycity"
    )
}

/// (eligible, explicitly mapped). A manually assigned context column wins
/// over an automatic candidate; within each class, retain catalogue order.
pub(super) fn context_columns(
    rules: Option<&Rules>,
    name: &str,
    ty: &str,
) -> (Option<bool>, Option<bool>) {
    if ty != "VARCHAR" {
        return (None, None);
    }
    let choice = explicit_rule(rules, name);
    let company = (role(rules, name, ty) == Some(Role::Company)).then_some(choice.is_some());
    let city = match choice {
        Some(Rule::City) => Some(true),
        None if city_label(name) => Some(false),
        _ => None,
    };
    (company, city)
}

pub(super) fn person_context(rules: Option<&Rules>, name: &str, ty: &str) -> Option<bool> {
    if ty != "VARCHAR" {
        return None;
    }
    match explicit_rule(rules, name) {
        Some(Rule::Person) => Some(true),
        Some(_) => None,
        None => {
            let name: String = name
                .chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect();
            matches!(
                name.as_str(),
                "name"
                    | "fullname"
                    | "personname"
                    | "contactname"
                    | "kontaktname"
                    | "ansprechpartner"
            )
            .then_some(false)
        }
    }
}

pub(super) fn keep_context<T>(candidate: &mut Option<(bool, T)>, priority: Option<bool>, v: T) {
    if let Some(explicit) = priority
        && candidate
            .as_ref()
            .is_none_or(|(chosen, _)| explicit && !*chosen)
    {
        *candidate = Some((explicit, v));
    }
}

fn set<K: Ord, T: Default + PartialEq>(target: &mut BTreeMap<K, T>, key: K, value: T) {
    if value == T::default() {
        target.remove(&key);
    } else {
        target.insert(key, value);
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileData<T> {
    version: u32,
    entries: Vec<(TableKey, T)>,
}

fn read_file(path: &Path) -> Result<FileRules> {
    read_data(path)
}

fn read_data<T: DeserializeOwned>(path: &Path) -> Result<BTreeMap<TableKey, T>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(e).context("Reading lead field mappings"),
    };
    let mut bytes = Vec::new();
    file.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE {
        bail!("Lead field mappings exceed the configuration size limit.");
    }
    let data: FileData<T> =
        serde_json::from_slice(&bytes).context("Invalid lead field mappings; original kept")?;
    if data.version != 1 {
        bail!("Unsupported lead mapping version; original kept.");
    }
    let expected = data.entries.len();
    let map: BTreeMap<TableKey, T> = data.entries.into_iter().collect();
    if map.len() != expected {
        bail!("Duplicate source mappings; original kept.");
    }
    Ok(map)
}

fn save_entry(path: &Path, key: &TableKey, base: &Rules, rules: Rules) -> Result<FileRules> {
    save_data(path, key, base, rules)
}

fn save_data<T: Serialize + DeserializeOwned + Default + PartialEq + Clone>(
    path: &Path,
    key: &TableKey,
    base: &T,
    value: T,
) -> Result<BTreeMap<TableKey, T>> {
    let parent = path.parent().context("No lead configuration directory.")?;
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
        .context("Lead mappings are in use. Try again.")?;
    let mut current = read_data(path)?;
    if current.get(key).unwrap_or(&T::default()) != base {
        bail!("The settings for this table have changed. Reload the saved mappings before saving.");
    }
    set(&mut current, key.clone(), value);
    let bytes = serde_json::to_vec_pretty(&FileData {
        version: 1,
        entries: current
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    })?;
    if bytes.len() as u64 > MAX_FILE {
        bail!("Lead field mappings exceed the configuration size limit.");
    }
    // Tempfile is owner-only and never overwrites an unrelated temporary file.
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(&bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).context("Saving lead field mappings")?;
    Ok(current)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum EditKey {
    File(TableKey),
    Scratch(u64),
}

#[derive(Clone)]
struct Table {
    key: EditKey,
    name: String,
    fields: Vec<(String, String)>,
}

// The same explicit BASE TABLE inventory is used for the editor and search.
pub(super) const NATIVE_FIELDS: &str =
    "SELECT c.table_schema, c.table_name, c.column_name, c.data_type, c.is_generated
     FROM information_schema.columns c
     JOIN information_schema.tables t USING (table_catalog, table_schema, table_name)
     WHERE t.table_type = 'BASE TABLE' AND c.table_catalog = current_database()
       AND c.table_schema NOT IN ('information_schema', 'pg_catalog', 'temp')
     ORDER BY c.table_schema, c.table_name, c.ordinal_position";

type CatalogueRows = Vec<(TableKey, Vec<(String, String)>)>;

#[derive(Clone, PartialEq, Eq)]
struct CatalogueRequest {
    path: PathBuf,
    aliases: NativeAliases,
}

impl CatalogueRequest {
    fn new(path: &Path, aliases: &NativeAliases) -> Self {
        Self {
            path: path.to_owned(),
            aliases: aliases
                .get_key_value(path)
                .map(|(key, value)| BTreeMap::from([(key.clone(), value.clone())]))
                .unwrap_or_default(),
        }
    }

    fn read(self) -> Result<Catalogue> {
        let split = NativeInputs {
            paths: vec![self.path.clone()],
            native_aliases: self.aliases.clone(),
        }
        .split();
        let checked = if let Some(binding) = split.projected.into_values().next() {
            binding?
        } else if let Some(binding) = split.pinned_duckdb.into_values().next() {
            binding
        } else {
            anyhow::ensure!(split.duckdb.len() == 1, "Expected one catalogue source.");
            CheckedNative {
                source: NativeBinding::DuckDb(DuckBinding::capture(&self.path, None)?),
                aliases: Vec::new(),
            }
        };
        anyhow::ensure!(
            checked.unchanged(),
            "Source changed before reading its catalogue."
        );
        let rows = read_catalogue(&checked)?;
        let cat = Catalogue {
            request: self,
            checked,
            rows,
        };
        anyhow::ensure!(cat.fresh(), "Source changed while reading its catalogue.");
        Ok(cat)
    }
}

struct Catalogue {
    request: CatalogueRequest,
    checked: CheckedNative,
    rows: CatalogueRows,
}

impl Catalogue {
    fn fresh(&self) -> bool {
        self.checked.unchanged()
    }
}

pub(super) fn catalogue(path: &Path) -> Result<CatalogueRows> {
    Ok(CatalogueRequest::new(path, &NativeAliases::new())
        .read()?
        .rows)
}

fn read_catalogue(checked: &CheckedNative) -> Result<CatalogueRows> {
    let path = checked.canonical();
    let control = super::Control::default();
    let text_fields = |names: &[String]| {
        names
            .iter()
            .map(|name| (name.clone(), "VARCHAR".to_owned()))
            .collect()
    };
    match &checked.source {
        NativeBinding::Jsonl(binding) => Ok(vec![(
            TableKey::native(path, "", ""),
            text_fields(binding.fields(&control)?),
        )]),
        NativeBinding::Delimited(binding) => Ok(vec![(
            TableKey::native(path, "", ""),
            text_fields(binding.headers()),
        )]),
        NativeBinding::Parquet(binding) => binding.read(&control, |reader| {
            let fields = reader
                .columns()
                .iter()
                .map(|column| (column.name.clone(), column.mapping_type.into()))
                .collect();
            Ok(vec![(TableKey::native(path, "", ""), fields)])
        }),
        NativeBinding::Xlsx(binding) => binding.read(&control, |book| {
            const MAX_FIELDS: usize = 65_536;
            const MAX_LABEL_BYTES: usize = 16 * 1024 * 1024;
            let (mut count, mut bytes) = (0, 0);
            let mut out = Vec::new();
            for name in book.sheet_names().to_vec() {
                if let Some(sheet) = book.layout(&name, &control)? {
                    // A shared string can expand into many labels.
                    count += sheet.columns.len();
                    bytes +=
                        sheet.name.len() + sheet.columns.iter().map(String::len).sum::<usize>();
                    anyhow::ensure!(
                        count <= MAX_FIELDS && bytes <= MAX_LABEL_BYTES,
                        "Excel field catalogue exceeds its size limit."
                    );
                    out.push((
                        TableKey::native(path, "", &sheet.name),
                        text_fields(&sheet.columns),
                    ));
                }
            }
            Ok(out)
        }),
        NativeBinding::Sqlite(binding) => binding.read(&control, |db| {
            Ok(db
                .tables()
                .iter()
                .map(|table| {
                    (
                        TableKey::native(path, "main", &table.name),
                        text_fields(&table.columns),
                    )
                })
                .collect())
        }),
        NativeBinding::DuckDb(_) => {
            checked.duck_version()?;
            let conn = open(path)?;
            checked.duck_version()?;
            let mut stmt = conn.prepare(NATIVE_FIELDS)?;
            let mut rows = stmt.query([])?;
            let mut tables: BTreeMap<TableKey, Vec<(String, String)>> = BTreeMap::new();
            let (mut count, mut bytes) = (0, 0);
            while let Some(row) = rows.next()? {
                let schema: String = row.get(0)?;
                let table: String = row.get(1)?;
                let column: String = row.get(2)?;
                let ty: String = row.get(3)?;
                count += 1;
                bytes += schema.len() + table.len() + column.len() + ty.len();
                anyhow::ensure!(
                    count <= 65_536 && bytes <= 16 * 1024 * 1024,
                    "DuckDB field catalogue exceeds its size limit."
                );
                tables
                    .entry(TableKey::native(path, &schema, &table))
                    .or_default()
                    .push((column, ty));
            }
            Ok(tables.into_iter().collect())
        }
    }
}

pub(super) fn literal_caption(name: &str) -> String {
    if name.trim() != name || name.contains(['"', '.', '/']) || name.chars().any(char::is_control) {
        format!("{name:?}")
    } else {
        name.to_owned()
    }
}

fn scope_key(name: &str, literal: bool) -> String {
    if literal { name.to_owned() } else { name.trim().to_ascii_lowercase() }
}

fn unique_scope_fields(fields: &[(String, String)], literal: bool) -> Vec<String> {
    let mut counts = BTreeMap::new();
    for (name, _) in fields {
        *counts.entry(scope_key(name, literal)).or_insert(0_u32) += 1;
    }
    fields.iter().filter(|(name, _)| !name.trim().is_empty()
        && counts[&scope_key(name, literal)] == 1).map(|(name, _)| name.clone()).collect()
}

pub(super) struct ScopeChoice {
    pub(super) source: SourceKey,
    pub(super) schema: String,
    pub(super) table: String,
    pub(super) column: String,
    pub(super) append: bool,
    pub(super) binding: Option<CheckedNative>,
}

impl ScopeChoice {
    fn from_table(source: SourceKey, table: &Table, column: Option<&str>) -> Self {
        let (schema, table) = if let EditKey::File(key) = &table.key {
            (key.schema.clone(), key.table.clone())
        } else {
            (String::new(), String::new())
        };
        Self {
            source,
            schema,
            table,
            column: column.unwrap_or_default().into(),
            append: false,
            binding: None,
        }
    }

    fn exact_names(&self) -> bool {
        [&self.schema, &self.table, &self.column]
            .into_iter()
            .all(|name| name.trim() == name)
    }
}

pub(super) struct Editor {
    pub(super) mappings: Mappings,
    location: Option<PathBuf>,
    attempted: bool,
    source: Option<SourceKey>,
    cache: Option<Catalogue>,
    pending: Option<Receiver<Result<Catalogue>>>,
    selected: Option<EditKey>,
    scope_column: Option<String>,
    base: Rules,
    draft: Rules,
    space_base: Spaces,
    space_draft: Spaces,
    error: Option<String>,
    saved: bool,
    spaces_saved: bool,
}

impl Default for Editor {
    fn default() -> Self {
        Self::at(AppSettings::config_dir().map(|dir| dir.join(FILENAME)))
    }
}

impl Editor {
    pub(super) fn at(location: Option<PathBuf>) -> Self {
        Self {
            mappings: Mappings::default(),
            location,
            attempted: false,
            source: None,
            cache: None,
            pending: None,
            selected: None,
            scope_column: None,
            base: Rules::new(),
            draft: Rules::new(),
            space_base: Spaces::new(),
            space_draft: Spaces::new(),
            error: None,
            saved: false,
            spaces_saved: false,
        }
    }

    pub(super) fn init(&mut self) {
        if self.attempted {
            return;
        }
        self.attempted = true;
        if let Some(location) = &self.location {
            match read_file(location) {
                Ok(files) => self.mappings.files = files,
                Err(err) => self.error = Some(format!("{err:#}")),
            }
            match read_data(&location.with_file_name(SPACE_FILE)) {
                Ok(spaces) => self.mappings.file_spaces = spaces,
                Err(err) => self.error = Some(format!("{err:#}")),
            }
        }
    }

    fn editing(&self) -> bool {
        self.base != self.draft || self.space_base != self.space_draft
    }

    fn reload_saved(&mut self) -> Result<()> {
        if self.editing() {
            bail!("Discard the unsaved draft before reloading.");
        }
        let location = self
            .location
            .as_deref()
            .context("No configuration location.")?;
        let rules = read_file(location)?;
        let spaces = read_data(&location.with_file_name(SPACE_FILE))?;
        self.mappings.files = rules;
        self.mappings.file_spaces = spaces;
        self.error = None;
        self.reset_table(self.selected.clone());
        Ok(())
    }

    fn reset_table(&mut self, selection: Option<EditKey>) {
        self.base = selection
            .as_ref()
            .and_then(|key| self.mappings.rules(key))
            .cloned()
            .unwrap_or_default();
        self.draft = self.base.clone();
        self.space_base = selection
            .as_ref()
            .and_then(|key| self.mappings.spaces(key))
            .cloned()
            .unwrap_or_default();
        self.space_draft = self.space_base.clone();
        self.selected = selection;
        self.scope_column = None;
        self.saved = false;
        self.spaces_saved = false;
    }

    fn poll(&mut self) {
        let Some(rx) = &self.pending else { return };
        match rx.try_recv() {
            Ok(outcome) => {
                self.pending = None;
                match outcome {
                    Ok(catalogue) if catalogue.fresh() && !self.editing() => self.cache = Some(catalogue),
                    Ok(_) => {
                        self.error = Some("Source changed before delivering its catalogue.".into())
                    }
                    Err(err) => self.error = Some(format!("{err:#}")),
                }
            }
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                self.error = Some("Could not read the source catalogue.".into());
            }
            Err(TryRecvError::Empty) => {}
        }
    }

    fn start_catalogue(&mut self, input: CatalogueRequest, ctx: egui::Context) {
        if self.pending.is_some() || self.editing() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        match std::thread::Builder::new()
            .name("lead-field-catalogue".into())
            .spawn(move || {
                let _ = tx.send(input.read());
                ctx.request_repaint();
            }) {
            Ok(_) => self.pending = Some(rx),
            Err(err) => self.error = Some(err.to_string()),
        }
    }

    pub(super) fn render(
        &mut self,
        ui: &mut egui::Ui,
        de: bool,
        tabs: &[TabState],
        sources: &BTreeMap<SourceKey, (String, PathBuf)>,
        aliases: &NativeAliases,
        can_narrow: bool,
    ) -> Option<ScopeChoice> {
        self.poll();
        if let Some(error) = &self.error {
            ui.small(error);
        }
        if self.location.is_some()
            && ui
                .add_enabled(
                    !self.editing(),
                    egui::Button::new(label(
                        de,
                        "Gespeicherte Zuordnungen neu lesen",
                        "Reload saved mappings",
                    )),
                )
                .clicked()
            && let Err(error) = self.reload_saved()
        {
            self.error = Some(format!("{error:#}"));
        }
        let source_missing = self
            .source
            .as_ref()
            .is_none_or(|s| !sources.contains_key(s));
        if source_missing && self.editing() {
            ui.small(label(
                de,
                "Quelle geschlossen. Öffne sie wieder oder verwirf den Entwurf.",
                "Source closed. Reopen it or discard the draft.",
            ));
            if ui.button(label(de, "Verwerfen", "Discard")).clicked() {
                self.draft = self.base.clone();
                self.space_draft = self.space_base.clone();
            }
            return None;
        }
        if sources.is_empty() {
            return None;
        }
        if source_missing {
            self.source = sources.keys().next().cloned();
            self.reset_table(None);
        }
        let editing = self.editing();
        let old_source = self.source.clone();
        ui.add_enabled_ui(!editing, |ui| {
            egui::ComboBox::from_id_salt("lead_mapping_source")
                .selected_text(
                    self.source
                        .as_ref()
                        .and_then(|s| sources.get(s))
                        .map(|(name, _)| name.as_str())
                        .unwrap_or_default(),
                )
                .show_ui(ui, |ui| {
                    for (key, (name, path)) in sources {
                        ui.selectable_value(&mut self.source, Some(key.clone()), name)
                            .on_hover_text(path.display().to_string());
                    }
                });
        });
        if self.source != old_source {
            self.reset_table(None);
        }
        let tables = match &self.source {
            Some(SourceKey::Native(path)) => {
                let request = CatalogueRequest::new(path, aliases);
                let cached = self
                    .cache
                    .as_ref()
                    .filter(|catalogue| catalogue.request == request);
                let catalogue_fresh = cached.is_some_and(Catalogue::fresh);
                if self.pending.is_none() && !catalogue_fresh && (cached.is_some() || editing) {
                    ui.small(label(
                        de,
                        "Quelle geändert. Lade die Spalten neu.",
                        "Source changed. Reload its columns.",
                    ));
                    if editing && ui.button(label(de, "Verwerfen", "Discard")).clicked() {
                        self.draft = self.base.clone();
                        self.space_draft = self.space_base.clone();
                    }
                }
                let read = ui
                    .add_enabled(
                        self.pending.is_none() && !editing,
                        egui::Button::new(if cached.is_some() {
                            label(de, "Spalten neu laden", "Reload columns")
                        } else {
                            label(de, "Tabellen und Spalten laden", "Load tables and columns")
                        }),
                    )
                    .clicked();
                if self.pending.is_some() {
                    ui.spinner();
                }
                let tables = cached
                    .filter(|_| catalogue_fresh && self.pending.is_none())
                    .map(|catalogue| {
                        catalogue
                            .rows
                            .iter()
                            .map(|(k, fields)| Table {
                                key: EditKey::File(k.clone()),
                                name: k.caption(de),
                                fields: fields.clone(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if read {
                    self.error = None;
                    self.start_catalogue(request, ui.ctx().clone());
                    return None;
                }
                tables
            }
            Some(SourceKey::Loaded(id)) => tabs
                .iter()
                .filter(|t| t.id.0 == *id)
                .map(|t| Table {
                    key: TableKey::from_tab(t)
                        .map(EditKey::File)
                        .unwrap_or(EditKey::Scratch(*id)),
                    name: t.title_display(),
                    fields: t
                        .table
                        .columns
                        .iter()
                        .map(|col| (col.name.clone(), "VARCHAR".to_owned()))
                        .collect(),
                })
                .collect(),
            None => Vec::new(),
        };
        if tables.is_empty() {
            return None;
        }
        let old_table = self.selected.clone();
        if self
            .selected
            .as_ref()
            .is_none_or(|key| !tables.iter().any(|t| &t.key == key))
        {
            self.selected = tables.first().map(|t| t.key.clone());
        }
        if tables.len() > 1 {
            ui.add_enabled_ui(!editing, |ui| {
                egui::ComboBox::from_id_salt("lead_mapping_table")
                    .selected_text(
                        tables
                            .iter()
                            .find(|t| Some(&t.key) == self.selected.as_ref())
                            .map(|t| t.name.as_str())
                            .unwrap_or_default(),
                    )
                    .show_ui(ui, |ui| {
                        for t in &tables {
                            ui.selectable_value(&mut self.selected, Some(t.key.clone()), &t.name);
                        }
                    });
            });
        }
        if old_table != self.selected {
            self.reset_table(self.selected.clone());
        }
        let Some(table) = tables
            .iter()
            .find(|t| Some(&t.key) == self.selected.as_ref())
        else {
            return None;
        };
        let session = matches!(table.key, EditKey::Scratch(_));
        let source = self.source.as_ref()?.clone();
        let available = || match &source {
            SourceKey::Native(_) => self.cache.as_ref().is_some_and(Catalogue::fresh),
            SourceKey::Loaded(_) => true,
        };
        let narrow_label = dbmaster::i18n::t("lead_catalogue.use_scope");
        let narrow_hint = dbmaster::i18n::t("lead_catalogue.use_scope_hint");
        let mut count = BTreeMap::new();
        for (name, _) in &table.fields {
            *count.entry(name.as_str()).or_insert(0_u32) += 1;
        }
        // A native catalogue is bound to the selected source revision. Its
        // readers can distinguish distinct literal headers without guessing.
        // Live tabs retain the conservative collision check after edits.
        let unique_scope = unique_scope_fields(&table.fields, matches!(source, SourceKey::Native(_)));
        if self.scope_column.as_ref().is_some_and(|name| !unique_scope.contains(name)) {
            self.scope_column = None;
        }
        let mut scope_choice = None;
        dbmaster::ui::control_row::control_row(ui, |ui| {
            ui.label(label(de, "Fachspalte", "Identity column"));
            let all = dbmaster::i18n::t("lead_target.all");
            egui::ComboBox::from_id_salt("lead_mapping_scope_column")
                .selected_text(self.scope_column.as_deref().map_or_else(|| all.clone(), literal_caption))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.scope_column, None, &all);
                    for field in &unique_scope {
                        ui.selectable_value(&mut self.scope_column, Some(field.clone()), literal_caption(field));
                    }
                })
                .response
                .on_hover_text(&narrow_hint);
            let choice =
                ScopeChoice::from_table(source.clone(), table, self.scope_column.as_deref());
            let exact = choice.exact_names() && self.scope_column.as_ref().is_none_or(|selected|
                table.fields.iter().filter(|(name, _)|
                    name.trim().eq_ignore_ascii_case(selected)).take(2).count() == 1);
            if ui.add_enabled(can_narrow && exact, egui::Button::new(&narrow_label))
                .on_hover_text(&narrow_hint)
                .on_disabled_hover_text(if !can_narrow {
                    label(de, "Löse zuerst den festen Suchumfang.", "Detach the pinned scope first.")
                } else {
                    label(de, "Dieser Name ist im Textfilter nicht eindeutig. Füge stattdessen einen Bereich hinzu.",
                        "This name is ambiguous in a text filter. Add a search range instead.")
                })
                .clicked() && available()
            {
                scope_choice = Some(choice);
            } else if ui.add_enabled(can_narrow, egui::Button::new(dbmaster::i18n::t("lead_catalogue.add_range")))
                .on_hover_text(&narrow_hint)
                .on_disabled_hover_text(label(de, "Löse zuerst den festen Suchumfang.",
                    "Detach the pinned scope first."))
                .clicked() && available()
            {
                let mut choice = choice;
                choice.append = true;
                choice.binding = if matches!(source, SourceKey::Native(_)) {
                    self.cache.as_ref().map(|catalogue| catalogue.checked.clone())
                } else {
                    None
                };
                scope_choice = Some(choice);
            }
        });
        ui.small(if session {
            label(
                de,
                "Ohne Datei gelten Zuordnungen nur für diesen Tab.",
                "Without a file, mappings apply only to this tab.",
            )
        } else {
            label(
                de,
                "Speichert nur Feldnamen in DBMaster, nicht in der Quelldatei.",
                "Saves field names in DBMaster, not in the source file.",
            )
        });
        egui::ScrollArea::vertical()
            .id_salt("lead_mapping_fields")
            .max_height(136.0)
            .show(ui, |ui| {
                for (i, (name, ty)) in table.fields.iter().enumerate() {
                    ui.push_id(i, |ui| {
                        dbmaster::ui::control_row::control_line(ui, |ui| {
                            ui.label(name);
                            if count[name.as_str()] > 1 {
                                ui.small(label(de, "Spaltenname doppelt", "Duplicate column name"));
                                return;
                            }
                            let mut rule = self.draft.get(name).copied();
                            let previous = rule;
                            egui::ComboBox::from_id_salt("rule")
                                .selected_text(rule.map(|v| v.caption(de)).unwrap_or(label(
                                    de,
                                    "Automatik",
                                    "Automatic",
                                )))
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut rule,
                                        None,
                                        label(de, "Automatik", "Automatic"),
                                    );
                                    for v in [
                                        Rule::Id,
                                        Rule::Email,
                                        Rule::Company,
                                        Rule::Person,
                                        Rule::City,
                                        Rule::Ignore,
                                    ] {
                                        if v.supported(ty) {
                                            ui.selectable_value(&mut rule, Some(v), v.caption(de));
                                        }
                                    }
                                });
                            if rule != previous {
                                if let Some(rule) = rule {
                                    self.draft.insert(name.clone(), rule);
                                } else {
                                    self.draft.remove(name);
                                }
                                self.saved = false;
                            }
                        });
                    });
                }
            });
        let missing: Vec<_> = self
            .draft
            .keys()
            .filter(|name| !count.contains_key(name.as_str()))
            .cloned()
            .collect();
        for name in missing {
            ui.horizontal_wrapped(|ui| {
                ui.small(format!(
                    "{}: {name}",
                    label(de, "Spalte fehlt", "Column missing")
                ));
                if ui.small_button(label(de, "Entfernen", "Remove")).clicked() {
                    self.draft.remove(&name);
                    self.saved = false;
                }
            });
        }
        dbmaster::ui::control_row::control_line(ui, |ui| {
            if ui
                .button(label(de, "Automatik für alle", "Reset all to automatic"))
                .clicked()
            {
                self.draft.clear();
                self.saved = false;
            }
            if self.base != self.draft {
                if ui.button(label(de, "Verwerfen", "Discard")).clicked() {
                    self.draft = self.base.clone();
                    self.error = None;
                }
                if ui
                    .button(if session {
                        label(de, "Übernehmen", "Apply")
                    } else {
                        label(de, "Zuordnung speichern", "Save mapping")
                    })
                    .clicked()
                    && available()
                {
                    self.error = None;
                    match self.mappings.commit(
                        self.location.as_deref(),
                        &table.key,
                        &self.base,
                        self.draft.clone(),
                    ) {
                        Ok(()) => {
                            self.base = self.draft.clone();
                            self.saved = true;
                        }
                        Err(err) => self.error = Some(format!("{err:#}")),
                    }
                }
            }
            if self.saved {
                ui.small(label(
                    de,
                    "Gilt ab der nächsten Suche.",
                    "Applies to the next search.",
                ));
            }
        });
        ui.collapsing(
            label(de, "ID-Räume (optional)", "ID namespaces (optional)"),
            |ui| {
                ui.small(label(
                    de,
                    "Gleiche IDs werden nur mit genau gleichem ID-Raum zusammen angezeigt.",
                    "Equal IDs are compared only when their explicit namespace is identical.",
                ));
                if self.base != self.draft {
                    ui.small(label(
                        de,
                        "Zuerst die Feldzuordnung speichern oder verwerfen.",
                        "Save or discard field assignment edits first.",
                    ));
                    return;
                }
                let mut active = Vec::new();
                for (field, ty) in &table.fields {
                    if count[field.as_str()] == 1
                        && role(Some(&self.base), field, ty) == Some(Role::Id)
                    {
                        active.push(field);
                        let mut value = self.space_draft.get(field).cloned().unwrap_or_default();
                        dbmaster::ui::control_row::control_row(ui, |ui| {
                            ui.label(field);
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut value)
                                        .char_limit(MAX_SPACE_CHARS)
                                        .hint_text(label(de, "Kein ID-Raum", "No namespace")),
                                )
                                .changed()
                            {
                                if value.is_empty() {
                                    self.space_draft.remove(field);
                                } else {
                                    self.space_draft.insert(field.clone(), value);
                                }
                                self.spaces_saved = false;
                            }
                        });
                    }
                }
                let inactive: Vec<_> = self
                    .space_draft
                    .keys()
                    .filter(|field| !active.contains(field))
                    .cloned()
                    .collect();
                for field in inactive {
                    ui.horizontal_wrapped(|ui| {
                        ui.small(format!(
                            "{}: {field}",
                            label(de, "Inaktive ID-Spalte", "Inactive ID column")
                        ));
                        if ui.small_button(label(de, "Entfernen", "Remove")).clicked() {
                            self.space_draft.remove(&field);
                            self.spaces_saved = false;
                        }
                    });
                }
                if self.space_draft != self.space_base {
                    dbmaster::ui::control_row::control_line(ui, |ui| {
                        if ui.button(label(de, "Verwerfen", "Discard")).clicked() {
                            self.space_draft = self.space_base.clone();
                            self.error = None;
                        }
                        if ui
                            .button(if session {
                                label(de, "Übernehmen", "Apply")
                            } else {
                                label(de, "ID-Räume speichern", "Save namespaces")
                            })
                            .clicked()
                            && available()
                        {
                            self.error = None;
                            match self.mappings.commit_spaces(
                                self.location.as_deref(),
                                &table.key,
                                &self.space_base,
                                self.space_draft.clone(),
                            ) {
                                Ok(()) => {
                                    self.space_base = self
                                        .mappings
                                        .spaces(&table.key)
                                        .cloned()
                                        .unwrap_or_default();
                                    self.space_draft = self.space_base.clone();
                                    self.spaces_saved = true;
                                }
                                Err(error) => self.error = Some(format!("{error:#}")),
                            }
                        }
                    });
                }
                if self.spaces_saved {
                    ui.small(label(
                        de,
                        "Gilt ab der nächsten Suche.",
                        "Applies to the next search.",
                    ));
                }
            },
        );
        scope_choice
    }

    #[cfg(test)]
    pub(super) fn save_test_spaces(&mut self, key: TableKey, values: Spaces) -> Result<()> {
        self.init();
        let key = EditKey::File(key);
        let base = self.mappings.spaces(&key).cloned().unwrap_or_default();
        self.mappings
            .commit_spaces(self.location.as_deref(), &key, &base, values)
    }

    #[cfg(test)]
    pub(super) fn save_test_native(&mut self, key: TableKey, rules: Rules) -> Result<()> {
        self.commit_for_test(EditKey::File(key), rules)
    }

    #[cfg(test)]
    pub(super) fn save_test_tab(&mut self, tab: &TabState, rules: Rules) -> Result<()> {
        let key = TableKey::from_tab(tab)
            .map(EditKey::File)
            .unwrap_or(EditKey::Scratch(tab.id.0));
        self.commit_for_test(key, rules)
    }

    #[cfg(test)]
    fn commit_for_test(&mut self, key: EditKey, rules: Rules) -> Result<()> {
        self.init();
        let base = self.mappings.rules(&key).cloned().unwrap_or_default();
        self.mappings
            .commit(self.location.as_deref(), &key, &base, rules)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use duckdb::Connection;

    #[test]
    fn concurrent_mapping_saves_merge_disjoint_tables_and_reject_same_table_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILENAME);
        let a = TableKey::native(Path::new("/example/leads.duckdb"), "main", "a");
        let b = TableKey::native(Path::new("/example/leads.duckdb"), "main", "b");
        let assignment = BTreeMap::from([("ref".to_string(), Rule::Id)]);
        let mut first = Editor::at(Some(file.clone()));
        let mut second = Editor::at(Some(file.clone()));
        let mut stale = Editor::at(Some(file.clone()));
        first.init();
        second.init();
        stale.init();
        first
            .save_test_native(a.clone(), assignment.clone())
            .unwrap();
        second
            .save_test_native(b.clone(), assignment.clone())
            .unwrap();
        assert_eq!(read_file(&file).unwrap().len(), 2);
        let before = std::fs::read(&file).unwrap();
        assert!(
            stale
                .save_test_native(a.clone(), BTreeMap::from([("ref".into(), Rule::Person)]))
                .is_err()
        );
        assert_eq!(std::fs::read(&file).unwrap(), before);
        assert_eq!(read_file(&file).unwrap()[&a], assignment);
        assert_eq!(read_file(&file).unwrap()[&b], assignment);
        stale.reload_saved().unwrap();
        let recovered = BTreeMap::from([("ref".into(), Rule::Person)]);
        stale
            .save_test_native(a.clone(), recovered.clone())
            .unwrap();
        assert_eq!(read_file(&file).unwrap()[&a], recovered);
        second.save_test_native(b, BTreeMap::new()).unwrap();
        assert_eq!(read_file(&file).unwrap().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn direct_field_catalogue_uses_selected_alias_format_and_rejects_retargeting() {
        let dir = tempfile::tempdir().unwrap();
        let physical = dir.path().canonicalize().unwrap().join("record.bin");
        let alias = dir.path().join("contacts.TSV");
        let evil = dir.path().join("different.bin");
        fs::write(
            &physical,
            "Company\tReference\tAddress\nExample\t0007\tuser@example.invalid\n",
        )
        .unwrap();
        fs::write(&evil, "Other\tUnexpected\none\ttwo\n").unwrap();
        std::os::unix::fs::symlink(&physical, &alias).unwrap();
        let aliases = BTreeMap::from([(
            physical.clone(),
            (
                super::super::NativeKind::Delimited { tsv: true, codec: None },
                [alias.clone()].into(),
            ),
        )]);
        let request = CatalogueRequest::new(&physical, &aliases);
        let catalogue = request.clone().read().unwrap();
        assert_eq!(catalogue.rows.len(), 1);
        assert_eq!(catalogue.rows[0].0, TableKey::native(&physical, "", ""));
        assert_eq!(
            catalogue.rows[0]
                .1
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            ["Company", "Reference", "Address"]
        );

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut editor = Editor::at(None);
        editor.cache = Some(catalogue);
        let sources = BTreeMap::from([(
            SourceKey::Native(physical.clone()),
            ("contacts".into(), physical.clone()),
        )]);
        let mut frame = |events: Vec<egui::Event>| {
            let mut choice = None;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    choice = editor.render(ui, false, &[], &sources, &aliases, true);
                },
            );
            out.textures_delta.clear();
            (choice, out)
        };
        let (choice, out) = frame(vec![]);
        assert!(choice.is_none());
        let name = dbmaster::i18n::t("lead_catalogue.use_scope");
        let id = out
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find(|(_, n)| {
                n.role() == egui::accesskit::Role::Button && n.label() == Some(name.as_str())
            })
            .map(|(id, _)| *id)
            .expect("scope button in AccessKit");
        frame(vec![egui::Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Focus,
                target_tree: egui::accesskit::TreeId::ROOT,
                target_node: id,
                data: None,
            },
        )]);
        let enter = || egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let chosen = frame(vec![enter()]).0.expect("keyboard scope choice");
        assert_eq!(chosen.source, SourceKey::Native(physical.clone()));
        assert!(chosen.table.is_empty());
        fs::remove_file(&alias).unwrap();
        std::os::unix::fs::symlink(&evil, &alias).unwrap();
        assert!(
            frame(vec![enter()]).0.is_none(),
            "stale scope must not be offered"
        );
        drop(frame);
        assert!(!editor.cache.as_ref().unwrap().fresh());
        editor.draft.insert("Reference".into(), Rule::Id);
        editor.start_catalogue(request.clone(), ctx);
        assert!(editor.pending.is_none(), "must discard or save a draft before reloading");
        assert!(
            request.read().is_err(),
            "must not read the new alias target"
        );
    }

    #[test]
    fn padded_catalogue_range_is_distinct_and_can_be_added_by_keyboard() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().canonicalize().unwrap().join("literal.duckdb");
        super::super::Connection::open(&db).unwrap()
            .execute_batch(r#"CREATE TABLE " leads " (" id " VARCHAR, id VARCHAR)"#)
            .unwrap();
        let aliases = NativeAliases::new();
        let cache = CatalogueRequest::new(&db, &aliases).read().unwrap();
        let source = SourceKey::Native(db.clone());
        let sources = BTreeMap::from([(source.clone(), ("literal".into(), db.clone()))]);
        let mut editor = Editor::at(None);
        editor.source = Some(source.clone());
        editor.selected = Some(EditKey::File(cache.rows[0].0.clone()));
        editor.scope_column = Some(" id ".into());
        editor.cache = Some(cache);

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut frame = |events: Vec<egui::Event>| {
            let mut action = None;
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                action = editor.render(ui, false, &[], &sources, &aliases, true);
            });
            out.textures_delta.clear();
            (action, out)
        };
        let (choice, out) = frame(vec![]);
        assert!(choice.is_none());
        let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
        let add = dbmaster::i18n::t("lead_catalogue.add_range");
        let text = dbmaster::i18n::t("lead_catalogue.use_scope");
        assert!(nodes.iter().any(|(_, n)| {
            n.label() == Some(r#"" id ""#) || n.value() == Some(r#"" id ""#)
        }));
        assert!(nodes.iter().any(|(_, n)| n.label() == Some(text.as_str()) && n.is_disabled()));
        let target = nodes.iter().find(|(_, n)| n.label() == Some(add.as_str()) && !n.is_disabled())
            .expect("range action enabled").0;
        frame(vec![egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::Focus,
            target_tree: egui::accesskit::TreeId::ROOT,
            target_node: target,
            data: None,
        })]);
        let choice = frame(vec![egui::Event::Key {
            key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]).0.expect("keyboard adds a literal range");
        assert!(choice.append);
        assert_eq!(choice.source, source);
        assert_eq!(choice.table, " leads ");
        assert_eq!(choice.column, " id ");
        assert!(choice.binding.unwrap().unchanged());
    }

    #[test]
    fn scope_picker_omits_fields_not_unique_under_the_search_comparison() {
        let fields = ["ID", "id", " Name ", "name", "Address", " city "]
            .into_iter().map(|name| (name.into(), "VARCHAR".into())).collect::<Vec<_>>();
        assert_eq!(unique_scope_fields(&fields, false), ["Address", " city "]);
        assert_ne!(literal_caption(" id "), literal_caption(r#"" id ""#));
        assert_eq!(literal_caption("id"), "id");
        assert_eq!(
            unique_scope_fields(&fields, true),
            ["ID", "id", " Name ", "name", "Address", " city "]
        );
    }

    #[test]
    #[ignore = "opt-in read-only benchmark; prints field counts and timings only"]
    fn benchmark_real_bound_lead_catalogue() {
        let path = PathBuf::from(std::env::var_os("DBMASTER_BENCH_DUCKDB").unwrap())
            .canonicalize()
            .unwrap();
        let aliases = BTreeMap::from([(
            path.clone(),
            (super::super::NativeKind::DuckDb, [path.clone()].into()),
        )]);
        let start = std::time::Instant::now();
        let catalogue = CatalogueRequest::new(&path, &aliases).read().unwrap();
        let elapsed = start.elapsed().as_micros();
        let fields = catalogue
            .rows
            .iter()
            .find(|(key, _)| key.schema == "main" && key.table == "leads")
            .unwrap();
        for name in ["email", "id", "company_name", "raw_data"] {
            assert!(fields.1.iter().any(|(field, _)| field == name));
        }
        assert!(catalogue.fresh());
        println!(
            "bound_duckdb_catalogue tables={} lead_fields={} elapsed_us={elapsed}",
            catalogue.rows.len(),
            fields.1.len()
        );
    }

    #[test]
    fn native_field_catalogue_reads_actual_schema_and_rejects_incompatible_rules() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("actual.ddb");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE SCHEMA people; CREATE TABLE people.contacts (ref BIGINT, display_label VARCHAR);
             CREATE VIEW people.hidden AS SELECT * FROM people.contacts;"
        ).unwrap();
        drop(conn);
        let before = fs::read(&db).unwrap();
        let tables = catalogue(&db).unwrap();
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].0.schema, "people");
        assert_eq!(tables[0].0.table, "contacts");
        assert_eq!(
            tables[0].1,
            [
                ("ref".into(), "BIGINT".into()),
                ("display_label".into(), "VARCHAR".into())
            ]
        );
        let bad = BTreeMap::from([("ref".into(), Rule::Person)]);
        assert_eq!(role(Some(&bad), "ref", "BIGINT"), None);
        assert_eq!(fs::read(db).unwrap(), before);
    }
}

#[cfg(test)]
impl Mappings {
    pub(super) fn portable_fixture(&mut self, id: u64, private: &str) {
        self.scratch.insert(
            id,
            BTreeMap::from([("key".into(), Rule::Id), ("tag".into(), Rule::Ignore)]),
        );
        self.scratch_spaces
            .insert(id, BTreeMap::from([("key".into(), private.into())]));
    }
}
