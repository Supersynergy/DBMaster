use super::Control;
use anyhow::{Result, anyhow, ensure};
use dbmaster::data::{CellValue, ColumnInfo, DataTable};
use rusqlite::{
    Connection, OpenFlags,
    config::DbConfig,
    limits::Limit,
    params_from_iter,
    types::{Value, ValueRef},
};
use sha2::{Digest, Sha256};
use std::fs::{self, Metadata, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const MAGIC: &[u8; 16] = b"SQLite format 3\0";
const INVALID: &str = "SQLite-Quelle konnte nicht sicher gelesen werden";
const CHANGED: &str = "SQLite-Quelle wurde ersetzt oder verändert";
const CANCELLED: &str = "SQLite-Suche abgebrochen";
const MAX_TABLES: usize = 4096;
const MAX_SCHEMA_OBJECTS: usize = 16_384;
const MAX_COLUMN_NAMES: usize = 65_536;
const MAX_NAME_BYTES: usize = 4096;
const MAX_CATALOG_BYTES: usize = 8 * 1024 * 1024;
const MAX_LENGTH: i32 = 8 * 1024 * 1024;
const MAX_KEY_PARTS: usize = 32;
const MAX_KEY_BYTES: usize = 4096;
const MAX_RECORD_COLUMNS: usize = 512;
const MAX_RECORD_CELL_BYTES: usize = 256 * 1024;
const MAX_RECORD_BYTES: usize = 1024 * 1024;
const ROWID_ALIASES: [&str; 3] = ["rowid", "_rowid_", "oid"];

pub(super) fn candidate(path: &Path) -> bool {
    if let Some(ext) = path.extension().and_then(|ext| ext.to_str()) {
        match ext.to_ascii_lowercase().as_str() {
            "sqlite" | "sqlite3" | "db" => return true,
            "duckdb" | "ddb" => return false,
            _ => {}
        }
    }
    path.canonicalize().is_ok_and(|path| has_magic(&path))
}

fn has_magic(path: &Path) -> bool {
    if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        // A regular file can be replaced by a FIFO between metadata and open.
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let Ok(mut file) = options.open(path) else {
        return false;
    };
    let mut header = [0; 16];
    file.metadata().is_ok_and(|meta| meta.is_file())
        && file.read_exact(&mut header).is_ok()
        && &header == MAGIC
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
struct Stamp {
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    #[cfg(windows)]
    flags: (u64, u32),
}

impl Stamp {
    fn from_regular(meta: Metadata) -> Result<Self> {
        ensure!(meta.is_file(), "{INVALID}");
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt as _;
        #[cfg(windows)]
        use std::os::windows::fs::MetadataExt as _;
        Ok(Self {
            len: meta.len(),
            modified: clean(meta.modified())?,
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
            #[cfg(windows)]
            flags: (meta.creation_time(), meta.file_attributes()),
        })
    }

    fn optional(path: &Path) -> Result<Option<Self>> {
        match fs::symlink_metadata(path) {
            Ok(meta) => Ok(Some(Self::from_regular(meta)?)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(anyhow!("{INVALID}")),
        }
    }
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    name.into()
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
struct Version {
    db: Stamp,
    wal: Option<Stamp>,
    journal: Option<Stamp>,
}

impl Version {
    fn read(path: &Path) -> Result<Self> {
        // SHM can change under normal read-only WAL coordination; only check
        // its file type. WAL and rollback journal changes invalidate a binding.
        Stamp::optional(&sidecar(path, "-shm"))?;
        Ok(Self {
            db: Stamp::from_regular(clean(fs::symlink_metadata(path))?)?,
            // SQLite may create an empty WAL when a reader opens a
            // checkpointed database. Empty contains no committed frames.
            wal: Stamp::optional(&sidecar(path, "-wal"))?.filter(|stamp| stamp.len != 0),
            journal: Stamp::optional(&sidecar(path, "-journal"))?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Binding {
    asked: PathBuf,
    canonical: PathBuf,
    version: Version,
}

impl Binding {
    pub(super) fn capture(path: &Path) -> Result<Self> {
        Self::capture_pinned(path, None)
    }

    pub(super) fn capture_pinned(path: &Path, pinned: Option<&Path>) -> Result<Self> {
        let asked = if path.is_absolute() {
            path.to_owned()
        } else {
            clean(std::env::current_dir())?.join(path)
        };
        let canonical = clean(asked.canonicalize())?;
        ensure!(pinned.is_none_or(|path| path == canonical), "{CHANGED}");
        let version = Version::read(&canonical)?;
        let binding = Self {
            asked,
            canonical,
            version,
        };
        ensure!(has_magic(binding.canonical()), "{INVALID}");
        ensure!(binding.unchanged(), "{CHANGED}");
        Ok(binding)
    }

    pub(super) fn canonical(&self) -> &Path {
        &self.canonical
    }

    pub(super) fn same_version(&self, other: &Self) -> bool {
        self.canonical == other.canonical && self.version == other.version
    }

    pub(super) fn decision_fingerprint(&self) -> Option<Vec<u8>> {
        cfg!(unix)
            .then(|| serde_json::to_vec(&self.version).ok())
            .flatten()
    }

    pub(super) fn unchanged(&self) -> bool {
        self.asked
            .canonicalize()
            .is_ok_and(|path| path == self.canonical)
            && self
                .canonical
                .canonicalize()
                .is_ok_and(|path| path == self.canonical)
            && Version::read(&self.canonical).is_ok_and(|version| version == self.version)
    }

    pub(super) fn read_record(
        &self,
        control: &Control,
        table_name: &str,
        key: &RowKey,
        column: &str,
    ) -> Result<Record> {
        ensure!(cfg!(unix), "{INVALID}");
        self.read(control, |reader| reader.record(table_name, key, column))
    }

    pub(super) fn read<T>(
        &self,
        control: &Control,
        use_db: impl FnOnce(&Reader<'_>) -> Result<T>,
    ) -> Result<T> {
        active(control)?;
        ensure!(self.unchanged(), "{CHANGED}");
        // No URI interpretation, implicit create, immutable mode or disabled
        // locking. rusqlite preserves native Unix path bytes.
        let mut conn = clean(Connection::open_with_flags(
            &self.canonical,
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        ))?;
        ensure!(self.unchanged(), "{CHANGED}");
        clean(conn.busy_timeout(Duration::from_millis(100)))?;
        for (limit, cap) in [
            (Limit::SQLITE_LIMIT_LENGTH, MAX_LENGTH),
            (Limit::SQLITE_LIMIT_ATTACHED, 0),
            (Limit::SQLITE_LIMIT_SCHEMA, MAX_SCHEMA_OBJECTS as i32),
        ] {
            let existing = clean(conn.limit(limit))?;
            clean(conn.set_limit(limit, existing.min(cap)))?;
        }
        clean(conn.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;"))?;
        clean(conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false))?;
        clean(conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DML, false))?;
        clean(conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true))?;
        let tx = clean(conn.transaction())?;
        let tables = catalog(&tx, control)?;
        let result = use_db(&Reader { conn: &tx, tables })?;
        active(control)?;
        ensure!(self.unchanged(), "{CHANGED}");
        clean(tx.rollback())?;
        drop(conn);
        ensure!(self.unchanged(), "{CHANGED}");
        Ok(result)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Table {
    pub(super) name: String,
    pub(super) columns: Vec<String>,
    primary_index: Option<String>,
    identity: Option<Identity>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Identity {
    Rowid(&'static str),
    Primary(Vec<PrimaryPart>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PrimaryPart {
    column: usize,
    collation: &'static str,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct RowKey(StoredKey);

#[derive(Clone, PartialEq, Eq)]
enum StoredKey {
    Rowid(i64),
    Primary(Vec<KeyPart>),
}

#[derive(Clone, PartialEq, Eq)]
enum KeyPart {
    Integer(i64),
    Text(String),
}

impl std::fmt::Debug for RowKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("RowKey").finish_non_exhaustive()
    }
}

impl RowKey {
    pub(super) fn decision_digest(&self) -> [u8; 32] {
        let mut digest = Sha256::new();
        digest.update(b"dbmaster/lead-decision/sqlite-key/1");
        match &self.0 {
            StoredKey::Rowid(rowid) => {
                digest.update([0]);
                digest.update(rowid.to_le_bytes());
            }
            StoredKey::Primary(values) => {
                digest.update([1]);
                digest.update((values.len() as u64).to_le_bytes());
                for value in values {
                    match value {
                        KeyPart::Integer(value) => {
                            digest.update([0]);
                            digest.update(value.to_le_bytes());
                        }
                        KeyPart::Text(value) => {
                            digest.update([1]);
                            digest.update((value.len() as u64).to_le_bytes());
                            digest.update(value.as_bytes());
                        }
                    }
                }
            }
        }
        digest.finalize().into()
    }

    pub(super) fn byte_len(&self) -> usize {
        match &self.0 {
            StoredKey::Rowid(_) => size_of::<i64>(),
            StoredKey::Primary(values) => values
                .iter()
                .map(|value| {
                    size_of::<KeyPart>()
                        + match value {
                            KeyPart::Integer(_) => 0,
                            KeyPart::Text(text) => text.len(),
                        }
                })
                .sum(),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Locator<'a>(KeyRef<'a>);

#[derive(Clone, Copy)]
enum KeyRef<'a> {
    Rowid(i64),
    Primary(&'a [ValueRef<'a>]),
}

impl Locator<'_> {
    pub(super) fn key(self) -> Option<RowKey> {
        match self.0 {
            KeyRef::Rowid(rowid) => Some(RowKey(StoredKey::Rowid(rowid))),
            KeyRef::Primary(raw) => {
                let mut bytes = raw.len().checked_mul(size_of::<KeyPart>())?;
                let mut values = Vec::with_capacity(raw.len());
                for value in raw {
                    let part = match value {
                        ValueRef::Integer(value) => KeyPart::Integer(*value),
                        ValueRef::Text(raw) => {
                            bytes = bytes.checked_add(raw.len())?;
                            if bytes > MAX_KEY_BYTES {
                                return None;
                            }
                            KeyPart::Text(std::str::from_utf8(raw).ok()?.into())
                        }
                        _ => return None,
                    };
                    values.push(part);
                }
                (bytes <= MAX_KEY_BYTES).then_some(RowKey(StoredKey::Primary(values)))
            }
        }
    }
}

#[derive(Debug)]
pub(super) struct Record {
    pub(super) table: DataTable,
    pub(super) column: usize,
    pub(super) witness: [u8; 32],
}

pub(super) fn digest(raw: &str, integer: bool) -> [u8; 32] {
    let mut sha = Sha256::new();
    sha.update(b"dbmaster-sqlite-cell-v1");
    sha.update([u8::from(integer)]);
    sha.update(raw.as_bytes());
    sha.finalize().into()
}

pub(super) struct Reader<'a> {
    conn: &'a Connection,
    tables: Vec<Table>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Cell<'a> {
    Text(&'a str),
    Integer(i64),
    Other,
}

impl Reader<'_> {
    pub(super) fn tables(&self) -> &[Table] {
        &self.tables
    }

    pub(super) fn visit(
        &self,
        table: &Table,
        columns: &[String],
        control: &Control,
        mut emit: impl FnMut(usize, &[Cell<'_>]) -> Result<()>,
    ) -> Result<usize> {
        self.visit_impl(table, columns, control, false, |row, cells, _| {
            emit(row, cells)
        })
    }

    pub(super) fn visit_with_keys(
        &self,
        table: &Table,
        columns: &[String],
        control: &Control,
        emit: impl FnMut(usize, &[Cell<'_>], Option<Locator<'_>>) -> Result<()>,
    ) -> Result<usize> {
        self.visit_impl(table, columns, control, true, emit)
    }

    fn visit_impl(
        &self,
        table: &Table,
        columns: &[String],
        control: &Control,
        with_keys: bool,
        mut emit: impl FnMut(usize, &[Cell<'_>], Option<Locator<'_>>) -> Result<()>,
    ) -> Result<usize> {
        active(control)?;
        let index = self
            .tables
            .binary_search_by(|actual| actual.name.cmp(&table.name))
            .map_err(|_| anyhow!("{INVALID}"))?;
        ensure!(
            columns.len() <= self.tables[index].columns.len(),
            "{INVALID}"
        );
        let mut sql = String::from("SELECT ");
        if columns.is_empty() {
            sql.push('1');
        }
        for (index_in_projection, col) in columns.iter().enumerate() {
            ensure!(self.tables[index].columns.contains(col), "{INVALID}");
            if index_in_projection != 0 {
                sql.push(',');
            }
            sql.push_str(&quoted(col));
        }
        let actual = &self.tables[index];
        let identity = if with_keys && cfg!(unix) {
            actual.identity.as_ref()
        } else {
            None
        };
        let key_offset = columns.len().max(1);
        match identity {
            Some(Identity::Rowid(alias)) => {
                sql.push(',');
                sql.push_str(&quoted(alias));
            }
            Some(Identity::Primary(parts)) => {
                for part in parts {
                    sql.push(',');
                    sql.push_str(&quoted(&actual.columns[part.column]));
                }
            }
            None => {}
        }
        sql.push_str(" FROM main.");
        sql.push_str(&quoted(&table.name));
        // SQLite ignores NOT INDEXED for WITHOUT ROWID tables. Force their
        // primary B-tree so a covering index cannot change row identity.
        if let Some(primary) = &self.tables[index].primary_index {
            sql.push_str(" INDEXED BY ");
            sql.push_str(&quoted(primary));
        } else {
            sql.push_str(" NOT INDEXED");
        }
        let mut stmt = clean(self.conn.prepare(&sql))?;
        let mut rows = clean(stmt.query([]))?;
        let mut ordinal = 0usize;
        loop {
            active(control)?;
            let Some(row) = clean(rows.next())? else {
                break;
            };
            let mut cells = Vec::with_capacity(columns.len());
            for index in 0..columns.len() {
                cells.push(match clean(row.get_ref(index))? {
                    ValueRef::Text(value) => Cell::Text(clean(std::str::from_utf8(value))?),
                    ValueRef::Integer(value) => Cell::Integer(value),
                    _ => Cell::Other,
                });
            }
            let mut raw = [ValueRef::Null; MAX_KEY_PARTS];
            let key = match identity {
                Some(Identity::Rowid(_)) => match clean(row.get_ref(key_offset))? {
                    ValueRef::Integer(rowid) => Some(Locator(KeyRef::Rowid(rowid))),
                    _ => None,
                },
                Some(Identity::Primary(parts)) => {
                    let slice = &mut raw[..parts.len()];
                    for (i, dst) in slice.iter_mut().enumerate() {
                        *dst = clean(row.get_ref(key_offset + i))?;
                    }
                    Some(Locator(KeyRef::Primary(slice)))
                }
                None => None,
            };
            emit(ordinal, &cells, key)?;
            ordinal = ordinal.checked_add(1).ok_or_else(|| anyhow!("{INVALID}"))?;
        }
        Ok(ordinal)
    }

    fn record(&self, table_name: &str, key: &RowKey, column_name: &str) -> Result<Record> {
        let index = self
            .tables
            .binary_search_by(|table| table.name.as_str().cmp(table_name))
            .map_err(|_| anyhow!("{INVALID}"))?;
        let source = &self.tables[index];
        ensure!(source.columns.len() <= MAX_RECORD_COLUMNS, "{INVALID}");
        let column = source
            .columns
            .iter()
            .position(|name| name == column_name)
            .ok_or_else(|| anyhow!("{INVALID}"))?;
        let mut projection = source
            .columns
            .iter()
            .map(|name| quoted(name))
            .collect::<Vec<_>>();
        let mut predicates = Vec::new();
        let mut literal = Vec::new();
        let mut verifying = Vec::new();
        match (source.identity.as_ref(), &key.0) {
            (Some(Identity::Rowid(alias)), StoredKey::Rowid(rowid)) => {
                predicates.push(format!("{} = ?", quoted(alias)));
                literal.push(Value::Integer(*rowid));
                verifying.push(projection.len());
                projection.push(quoted(alias));
            }
            (Some(Identity::Primary(parts)), StoredKey::Primary(values))
                if parts.len() == values.len() =>
            {
                for (part, value) in parts.iter().zip(values) {
                    predicates.push(format!(
                        "{} COLLATE {} = ?",
                        &projection[part.column], part.collation
                    ));
                    literal.push(match value {
                        KeyPart::Integer(value) => Value::Integer(*value),
                        KeyPart::Text(value) => Value::Text(value.clone()),
                    });
                    verifying.push(part.column);
                }
            }
            _ => return Err(anyhow!("{INVALID}")),
        }
        let sql = format!(
            "SELECT {} FROM main.{}{} WHERE {} LIMIT 2",
            projection.join(","),
            quoted(&source.name),
            source
                .primary_index
                .as_ref()
                .map_or_else(String::new, |name| format!(" INDEXED BY {}", quoted(name))),
            predicates.join(" AND "),
        );
        let mut statement = clean(self.conn.prepare(&sql))?;
        let mut rows = clean(statement.query(params_from_iter(literal.iter())))?;
        let row = clean(rows.next())?.ok_or_else(|| anyhow!("{INVALID}"))?;
        for (index, expected) in verifying.into_iter().zip(&literal) {
            ensure!(
                match (clean(row.get_ref(index))?, expected) {
                    (ValueRef::Integer(actual), Value::Integer(expected)) => actual == *expected,
                    (ValueRef::Text(actual), Value::Text(expected)) =>
                        actual == expected.as_bytes(),
                    _ => false,
                },
                "{INVALID}"
            );
        }
        let mut table = DataTable::empty();
        let mut values = Vec::with_capacity(source.columns.len());
        let mut budget = MAX_RECORD_BYTES;
        let mut witness = None;
        for (i, name) in source.columns.iter().enumerate() {
            let raw = clean(row.get_ref(i))?;
            let bytes = match raw {
                ValueRef::Text(bytes) | ValueRef::Blob(bytes) => bytes.len(),
                _ => size_of::<i64>(),
            };
            ensure!(
                bytes <= MAX_RECORD_CELL_BYTES && bytes <= budget,
                "{INVALID}"
            );
            budget -= bytes;
            if i == column {
                witness = match raw {
                    ValueRef::Text(bytes) => {
                        Some(digest(clean(std::str::from_utf8(bytes))?, false))
                    }
                    ValueRef::Integer(value) => Some(digest(&value.to_string(), true)),
                    _ => None,
                };
            }
            let (data_type, value) = match raw {
                ValueRef::Null => ("Utf8", CellValue::Null),
                ValueRef::Integer(value) => ("Int64", CellValue::Int(value)),
                ValueRef::Real(value) => ("Float64", CellValue::Float(value)),
                ValueRef::Text(bytes) => match std::str::from_utf8(bytes) {
                    Ok(value) => ("Utf8", CellValue::String(value.to_owned())),
                    Err(_) => ("Binary", CellValue::Binary(bytes.to_vec())),
                },
                ValueRef::Blob(bytes) => ("Binary", CellValue::Binary(bytes.to_vec())),
            };
            table.columns.push(ColumnInfo {
                name: name.clone(),
                data_type: data_type.into(),
            });
            values.push(value);
        }
        let witness = witness.ok_or_else(|| anyhow!("{INVALID}"))?;
        ensure!(clean(rows.next())?.is_none(), "{INVALID}");
        table.rows.push(values);
        Ok(Record {
            table,
            column,
            witness,
        })
    }
}

fn catalog(conn: &Connection, control: &Control) -> Result<Vec<Table>> {
    // Limit enumeration of schema entries before collecting any table or
    // column names. A bounded count detects overflow instead of truncating.
    let count: i64 = clean(conn.query_row(
        "SELECT count(*) FROM (SELECT 1 FROM main.sqlite_schema LIMIT ?1)",
        [(MAX_SCHEMA_OBJECTS + 1) as i64],
        |row| row.get(0),
    ))?;
    ensure!(count <= MAX_SCHEMA_OBJECTS as i64, "{INVALID}");
    let mut stmt = clean(conn.prepare(
        "SELECT name, wr FROM pragma_table_list WHERE schema='main' AND type='table' \
         AND substr(name, 1, 7) COLLATE NOCASE <> 'sqlite_'",
    ))?;
    let mut rows = clean(stmt.query([]))?;
    let mut xinfo = clean(conn.prepare("SELECT name, hidden FROM pragma_table_xinfo(?1, 'main')"))?;
    let mut primary =
        clean(conn.prepare("SELECT name FROM pragma_index_list(?1, 'main') WHERE origin='pk'"))?;
    let mut index_info = clean(conn.prepare(
        "SELECT name, coll FROM pragma_index_xinfo(?1, 'main') WHERE key=1 ORDER BY seqno",
    ))?;
    let mut tables = Vec::new();
    let mut count = 0;
    let mut column_count = 0;
    let mut catalog_bytes = 0;
    while let Some(row) = clean(rows.next())? {
        active(control)?;
        count += 1;
        ensure!(count <= MAX_TABLES, "{INVALID}");
        let name = name_at(row, &mut catalog_bytes)?;
        let mut columns = Vec::new();
        let mut hidden_count = 0;
        let mut shadowed = [false; ROWID_ALIASES.len()];
        let mut xrows = clean(xinfo.query([&name]))?;
        while let Some(col) = clean(xrows.next())? {
            active(control)?;
            column_count += 1;
            ensure!(column_count <= MAX_COLUMN_NAMES, "{INVALID}");
            let hidden: i64 = clean(col.get(1))?;
            if let ValueRef::Text(raw) = clean(col.get_ref(0))? {
                for (alias, shadowed) in ROWID_ALIASES.iter().zip(&mut shadowed) {
                    *shadowed |= raw.eq_ignore_ascii_case(alias.as_bytes());
                }
            }
            if hidden == 0 {
                columns.push(name_at(col, &mut catalog_bytes)?);
            } else {
                hidden_count += 1;
            }
        }
        if name == "dbviewy_media"
            && hidden_count == 0
            && columns.len() == 3
            && ["id", "preview", "thumbnail"]
                .iter()
                .all(|reserved| columns.iter().any(|column| column == reserved))
        {
            continue;
        }
        let primary_index = if clean(row.get::<_, i64>(1))? == 1 {
            let mut rows = clean(primary.query([&name]))?;
            let pk = clean(rows.next())?.ok_or_else(|| anyhow!("{INVALID}"))?;
            let index = name_at(pk, &mut catalog_bytes)?;
            ensure!(clean(rows.next())?.is_none(), "{INVALID}");
            Some(index)
        } else {
            None
        };
        let identity = if cfg!(unix) {
            if let Some(index) = &primary_index {
                // A locator is optional; unsupported PK metadata must not
                // suppress the original search result or change scan order.
                primary_identity(&mut index_info, index, &columns)
                    .ok()
                    .flatten()
            } else {
                ROWID_ALIASES
                    .into_iter()
                    .zip(shadowed)
                    .find_map(|(alias, shadowed)| (!shadowed).then_some(Identity::Rowid(alias)))
            }
        } else {
            None
        };
        tables.push(Table {
            name,
            columns,
            primary_index,
            identity,
        });
    }
    tables.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Ok(tables)
}

fn primary_identity(
    statement: &mut rusqlite::Statement<'_>,
    index: &str,
    columns: &[String],
) -> Result<Option<Identity>> {
    let mut parts = Vec::<PrimaryPart>::new();
    let mut rows = clean(statement.query([index]))?;
    while let Some(row) = clean(rows.next())? {
        let name = clean(row.get_ref(0)).and_then(|value| clean(value.as_str()))?;
        let collation = clean(row.get_ref(1)).and_then(|value| clean(value.as_str()))?;
        let collation = ["BINARY", "NOCASE", "RTRIM"]
            .into_iter()
            .find(|candidate| candidate.eq_ignore_ascii_case(collation));
        let column = columns.iter().position(|column| column == name);
        let (Some(collation), Some(column)) = (collation, column) else {
            return Ok(None);
        };
        if parts.len() == MAX_KEY_PARTS || parts.iter().any(|part| part.column == column) {
            return Ok(None);
        }
        parts.push(PrimaryPart { column, collation });
    }
    Ok((!parts.is_empty()).then_some(Identity::Primary(parts)))
}

fn name_at(row: &rusqlite::Row<'_>, catalog_bytes: &mut usize) -> Result<String> {
    let name: &str = clean(row.get_ref(0)).and_then(|value| clean(value.as_str()))?;
    ensure!(
        name.len() <= MAX_NAME_BYTES && !name.contains('\0'),
        "{INVALID}"
    );
    *catalog_bytes += name.len();
    ensure!(*catalog_bytes <= MAX_CATALOG_BYTES, "{INVALID}");
    Ok(name.to_owned())
}

fn active(control: &Control) -> Result<()> {
    ensure!(!control.stopped(), "{CANCELLED}");
    Ok(())
}

fn clean<T, E>(result: std::result::Result<T, E>) -> Result<T> {
    result.map_err(|_| anyhow!("{INVALID}"))
}

fn quoted(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

#[cfg(test)]
#[path = "sqlite_tests.rs"]
mod tests;
