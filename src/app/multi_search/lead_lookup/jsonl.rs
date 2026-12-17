//! Bounded original JSON Lines reader. Converting identifiers through f64,
//! sampling the schema, and skipping malformed rows would all silently change
//! the evidence supplied to the lead ranker.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use anyhow::{Result, ensure};
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};

use super::{Control, delimited::FileVersion};

const LINE_LIMIT: usize = 1024 * 1024;
const MAX_FIELDS: usize = 4096;
const MAX_KEY: usize = 512;
const MAX_DEPTH: usize = 8;
const INVALID: &str = "JSON Lines contains an invalid or oversized object, key or line.";
const STALE: &str = "JSON Lines source changed or is no longer readable. Search again.";

pub(super) fn candidate(path: &Path) -> bool {
    path.extension().is_some_and(|ext|
        ext.eq_ignore_ascii_case("jsonl") || ext.eq_ignore_ascii_case("ndjson"))
}

#[derive(Clone, Debug)]
pub(super) struct Binding {
    asked: PathBuf,
    canonical: PathBuf,
    version: FileVersion,
    fields: Arc<OnceLock<Vec<String>>>,
}

impl PartialEq for Binding {
    fn eq(&self, other: &Self) -> bool {
        self.asked == other.asked && self.canonical == other.canonical && self.version == other.version
    }
}
impl Eq for Binding {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Position {
    pub(super) start: u64,
    pub(super) len: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Cell {
    Null,
    Text(String),
    Integer(String),
    Unsupported(String),
}

type Cells = BTreeMap<String, Cell>;

struct Object(BTreeMap<String, Box<RawValue>>);

impl<'de> Deserialize<'de> for Object {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor;
        impl<'de> Visitor<'de> for ObjectVisitor {
            type Value = Object;
            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a JSON object with unique keys")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut source: A) -> Result<Object, A::Error> {
                let mut out = BTreeMap::new();
                while let Some((key, raw)) = source.next_entry::<String, Box<RawValue>>()? {
                    if key.is_empty() || key.len() > MAX_KEY || key.chars().any(char::is_control)
                        || out.len() >= MAX_FIELDS || out.insert(key, raw).is_some()
                    {
                        return Err(serde::de::Error::custom(INVALID));
                    }
                }
                Ok(Object(out))
            }
        }
        deserializer.deserialize_map(ObjectVisitor)
    }
}

fn flatten(body: &str, prefix: &str, depth: usize, cells: &mut Cells) -> Result<()> {
    ensure!(depth <= MAX_DEPTH, INVALID);
    let Object(fields) = serde_json::from_str(body).map_err(|_| anyhow::anyhow!(INVALID))?;
    for (key, raw) in fields {
        // Keep a literal dotted key distinct from the path through objects.
        let key = key.replace('\\', "\\\\").replace('.', "\\.");
        let name = if prefix.is_empty() { key } else { format!("{prefix}.{key}") };
        ensure!(name.len() <= MAX_KEY && cells.len() < MAX_FIELDS, INVALID);
        let token = raw.get().trim();
        if token.starts_with('{') {
            flatten(token, &name, depth + 1, cells)?;
            continue;
        }
        let cell = match token.as_bytes().first() {
            Some(b'"') => Cell::Text(serde_json::from_str(token).map_err(|_| anyhow::anyhow!(INVALID))?),
            Some(b'-' | b'0'..=b'9')
                if token.strip_prefix('-').unwrap_or(token).bytes().all(|b| b.is_ascii_digit()) =>
            {
                Cell::Integer(token.to_owned())
            }
            _ if token == "null" => Cell::Null,
            _ => Cell::Unsupported(token.to_owned()),
        };
        ensure!(cells.insert(name, cell).is_none(), INVALID);
    }
    Ok(())
}

fn parse(line: &[u8], first: bool) -> Result<Option<Cells>> {
    let line = if first { line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line) } else { line };
    let body = std::str::from_utf8(line).map_err(|_| anyhow::anyhow!(INVALID))?;
    if body.bytes().all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n')) {
        return Ok(None);
    }
    let mut cells = BTreeMap::new();
    flatten(body, "", 0, &mut cells)?;
    Ok(Some(cells))
}

pub(super) fn digest(line: &[u8]) -> [u8; 32] {
    Sha256::digest(line).into()
}

impl Binding {
    pub(super) fn capture(path: &Path, pinned: Option<&Path>) -> Result<Self> {
        let asked = std::path::absolute(path)?;
        let canonical = asked.canonicalize()?;
        ensure!(pinned.is_none_or(|path| path == canonical), STALE);
        let version = FileVersion::at(&canonical)?;
        let binding = Self { asked, canonical, version, fields: Arc::default() };
        ensure!(binding.unchanged(), STALE);
        Ok(binding)
    }

    pub(super) fn canonical(&self) -> &Path {
        &self.canonical
    }

    pub(super) fn unchanged(&self) -> bool {
        self.asked.canonicalize().as_ref().ok() == Some(&self.canonical)
            && FileVersion::at(&self.canonical).as_ref().ok() == Some(&self.version)
    }

    fn open(&self) -> Result<File> {
        ensure!(self.unchanged(), STALE);
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = options.open(&self.canonical)?;
        ensure!(self.version.matches_file(&file) && self.unchanged(), STALE);
        Ok(file)
    }

    fn check(&self, file: &File, control: &Control) -> Result<()> {
        ensure!(!control.stopped(), "JSON Lines search cancelled.");
        ensure!(self.version.matches_file(file) && self.unchanged(), STALE);
        Ok(())
    }

    fn records(
        &self,
        control: &Control,
        mut use_row: impl FnMut(usize, Position, &[u8], &Cells) -> Result<()>,
    ) -> Result<usize> {
        let file = self.open()?;
        self.check(&file, control)?;
        let mut reader = BufReader::with_capacity(64 * 1024, file);
        let mut buf = Vec::new();
        let mut byte = 0u64;
        let mut rows = 0;
        loop {
            ensure!(!control.stopped(), "JSON Lines search cancelled.");
            buf.clear();
            let len = (&mut reader).take((LINE_LIMIT + 1) as u64).read_until(b'\n', &mut buf)?;
            if len == 0 {
                break;
            }
            ensure!(len <= LINE_LIMIT, INVALID);
            let start = byte;
            byte += len as u64;
            if let Some(record) = parse(&buf, start == 0)? {
                use_row(rows, Position { start, len }, &buf, &record)?;
                rows += 1;
            }
        }
        self.check(reader.get_ref(), control)?;
        Ok(rows)
    }

    pub(super) fn fields(&self, control: &Control) -> Result<&[String]> {
        ensure!(!control.stopped() && self.unchanged(), STALE);
        if self.fields.get().is_none() {
            let mut keys = BTreeSet::new();
            self.records(control, |_, _, _, cells| {
                for key in cells.keys() {
                    if !keys.contains(key) {
                        ensure!(keys.len() < MAX_FIELDS, INVALID);
                        keys.insert(key.clone());
                    }
                }
                Ok(())
            })?;
            let _ = self.fields.set(keys.into_iter().collect());
        }
        Ok(self.fields.get().expect("verified JSON Lines layout"))
    }

    pub(super) fn visit(
        &self,
        control: &Control,
        columns: &[String],
        mut visit: impl FnMut(usize, &[Cell], Position, &[u8]) -> Result<()>,
    ) -> Result<usize> {
        let mut projected = Vec::with_capacity(columns.len());
        self.records(control, |ordinal, position, raw, row| {
            projected.clear();
            projected.extend(columns.iter().map(|name| row.get(name).cloned().unwrap_or(Cell::Null)));
            visit(ordinal, &projected, position, raw)
        })
    }

    pub(super) fn original(
        &self,
        control: &Control,
        position: Position,
        expected: &[u8; 32],
    ) -> Result<Cells> {
        let mut file = self.open()?;
        ensure!(position.len > 0 && position.len <= LINE_LIMIT
            && position.start.checked_add(position.len as u64).is_some_and(|end| end <= self.version.length),
            INVALID);
        if position.start > 0 {
            file.seek(SeekFrom::Start(position.start - 1))?;
            let mut separator = [0];
            file.read_exact(&mut separator)?;
            ensure!(separator[0] == b'\n', INVALID);
        }
        let mut raw = vec![0; position.len];
        file.read_exact(&mut raw)?;
        self.check(&file, control)?;
        ensure!(&digest(&raw) == expected, STALE);
        parse(&raw, position.start == 0)?.ok_or_else(|| anyhow::anyhow!(INVALID))
    }
}

#[cfg(test)]
#[path = "jsonl_tests.rs"]
mod tests;
