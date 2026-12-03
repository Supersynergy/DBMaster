//! Local decisions for a pair of proven native records and one search.
//! Persist opaque keys only; the journal cannot address or edit the sources.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    CheckedNative, FieldScope, Hit, NativeBinding, Snapshot, TabState, aliases, delimited, loaded,
    mapping, origin, sqlite,
};

const FILENAME: &str = "lead-decisions.json";
const MAX_ENTRIES: usize = 1024;
const MAX_BYTES: u64 = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Verdict {
    First,
    Second,
    Neither,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    pub(super) id: String,
    pub(super) verdict: Verdict,
    pub(super) saved_at: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u8,
    entries: Vec<Entry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DelimitedScope {
    pub(super) binding: Arc<delimited::Binding>,
    pub(super) tab: u64,
    pub(super) table: String,
    pub(super) config: Arc<[u8]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Source {
    DuckDb {
        path: PathBuf,
        version: origin::SourceVersion,
    },
    Projected(CheckedNative),
    Delimited(DelimitedScope),
}

impl Source {
    fn fresh(&self) -> bool {
        match self {
            Self::DuckDb { path, version } => {
                path.canonicalize().ok().as_ref() == Some(path) && version.check(path).is_ok()
            }
            Self::Projected(binding) => binding.unchanged(),
            Self::Delimited(scope) => scope.binding.unchanged(),
        }
    }

    fn fingerprint(&self, path: &Path) -> Option<[u8; 32]> {
        #[cfg(unix)]
        if let Self::Delimited(scope) = self {
            let stamp = scope.binding.decision_fingerprint()?;
            return Some(hash(
                b"dbmaster/lead-decision/source/delimited/1",
                [
                    path.as_os_str().as_encoded_bytes(),
                    stamp.as_slice(),
                    scope.config.as_ref(),
                ],
            ));
        }
        // Keep the exact previous domain and fields for existing journals.
        let (domain, stamp) = match self {
            Self::DuckDb { version, .. } => (
                "dbmaster/lead-decision/source/1".into(),
                version.decision_fingerprint()?,
            ),
            Self::Projected(binding) => {
                let source = Projected::from_binding(&binding.source)?;
                for alias in &binding.aliases {
                    if !source.same_version(Projected::from_binding(alias)?) {
                        return None;
                    }
                }
                (source.domain("source"), source.fingerprint()?)
            }
            Self::Delimited(_) => return None,
        };
        Some(hash(
            domain.as_bytes(),
            [path.as_os_str().as_encoded_bytes(), stamp.as_slice()],
        ))
    }
}

#[derive(Clone, Copy)]
enum Projected<'a> {
    Sqlite(&'a sqlite::Binding),
    #[cfg(unix)]
    Delimited(&'a delimited::Binding),
    #[cfg(unix)]
    Parquet(&'a super::parquet_source::Binding),
    #[cfg(unix)]
    Xlsx(&'a super::xlsx::Binding),
}

impl<'a> Projected<'a> {
    fn from_binding(binding: &'a NativeBinding) -> Option<Self> {
        match binding {
            NativeBinding::DuckDb(_) | NativeBinding::Jsonl(_) => None,
            NativeBinding::Sqlite(binding) => Some(Self::Sqlite(binding)),
            #[cfg(unix)]
            NativeBinding::Delimited(binding) => Some(Self::Delimited(binding)),
            #[cfg(unix)]
            NativeBinding::Parquet(binding) => Some(Self::Parquet(binding)),
            #[cfg(unix)]
            NativeBinding::Xlsx(binding) => Some(Self::Xlsx(binding)),
            #[cfg(not(unix))]
            _ => None,
        }
    }

    fn same_version(self, other: Self) -> bool {
        match (self, other) {
            (Self::Sqlite(a), Self::Sqlite(b)) => a.same_version(b),
            #[cfg(unix)]
            (Self::Delimited(a), Self::Delimited(b)) => a.same_version(b),
            #[cfg(unix)]
            (Self::Parquet(a), Self::Parquet(b)) => a.same_version(b),
            #[cfg(unix)]
            (Self::Xlsx(a), Self::Xlsx(b)) => a.same_version(b),
            #[cfg(unix)]
            _ => false,
        }
    }

    fn canonical(self) -> &'a Path {
        match self {
            Self::Sqlite(binding) => binding.canonical(),
            #[cfg(unix)]
            Self::Delimited(binding) => binding.canonical(),
            #[cfg(unix)]
            Self::Parquet(binding) => binding.canonical(),
            #[cfg(unix)]
            Self::Xlsx(binding) => binding.canonical(),
        }
    }

    fn fingerprint(self) -> Option<Vec<u8>> {
        match self {
            Self::Sqlite(binding) => binding.decision_fingerprint(),
            #[cfg(unix)]
            Self::Delimited(binding) => binding.decision_fingerprint(),
            #[cfg(unix)]
            Self::Parquet(binding) => binding.decision_fingerprint(),
            #[cfg(unix)]
            Self::Xlsx(binding) => binding.decision_fingerprint(),
        }
    }

    fn domain(self, kind: &str) -> String {
        let format = match self {
            Self::Sqlite(_) => "sqlite",
            #[cfg(unix)]
            Self::Delimited(_) => "delimited",
            #[cfg(unix)]
            Self::Parquet(_) => "parquet",
            #[cfg(unix)]
            Self::Xlsx(_) => "xlsx",
        };
        format!("dbmaster/lead-decision/{kind}/{format}/1")
    }
}

/// The exact native search, including paths that produced no candidates.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SearchContext {
    key: [u8; 32],
    sources: Arc<[Source]>,
}

impl SearchContext {
    #[cfg(test)]
    pub(super) fn capture(
        paths: &BTreeSet<PathBuf>,
        query: &str,
        scope: &FieldScope,
        mappings: &mapping::Mappings,
        alias: Option<&aliases::Expansion>,
    ) -> Option<Self> {
        Self::capture_native(
            paths,
            &BTreeMap::new(),
            Vec::new(),
            query,
            scope,
            mappings,
            alias,
        )
    }

    pub(super) fn capture_native(
        paths: &BTreeSet<PathBuf>,
        projected: &BTreeMap<PathBuf, Result<CheckedNative>>,
        delimited: Vec<DelimitedScope>,
        query: &str,
        scope: &FieldScope,
        mappings: &mapping::Mappings,
        alias: Option<&aliases::Expansion>,
    ) -> Option<Self> {
        let n = paths.len() + projected.len() + delimited.len();
        if !cfg!(unix) || n == 0 || n > 64 {
            return None;
        }
        let mut delimited: BTreeMap<_, _> = delimited
            .into_iter()
            .map(|file| (file.binding.canonical().to_owned(), file))
            .collect();
        let all: BTreeSet<_> = paths
            .iter()
            .chain(projected.keys())
            .chain(delimited.keys())
            .cloned()
            .collect();
        if all.len() != n {
            return None;
        }
        let fields = serde_json::to_vec(scope).ok()?;
        let mapping = mappings.decision_context(&all).ok()?;
        let expansion =
            serde_json::to_vec(&alias.map(|a| (&a.canonical, &a.keys, a.blocked))).ok()?;
        let mut sources = Vec::with_capacity(all.len());
        let mut stamps = Vec::with_capacity(all.len());
        for path in all {
            let source = if let Some(file) = delimited.remove(&path) {
                Source::Delimited(file)
            } else if let Some(binding) = projected.get(&path) {
                let binding = binding.as_ref().ok()?;
                if binding.canonical() != path {
                    return None;
                }
                Source::Projected(binding.clone())
            } else {
                Source::DuckDb {
                    version: origin::SourceVersion::read(&path).ok()?,
                    path: path.clone(),
                }
            };
            stamps.push(source.fingerprint(&path)?);
            sources.push(source);
        }
        let key = hash(
            b"dbmaster/lead-decision/search/1",
            [
                // Different literal ID inputs must not share a decision key.
                query.as_bytes(),
                fields.as_slice(),
                mapping.as_slice(),
                expansion.as_slice(),
            ]
            .into_iter()
            .chain(stamps.iter().map(<[u8; 32]>::as_slice)),
        );
        Some(Self {
            key,
            sources: sources.into(),
        })
    }

    pub(super) fn fresh(&self) -> bool {
        self.sources.iter().all(Source::fresh)
    }

    pub(super) fn covered(&self, snapshot: &Snapshot) -> bool {
        self.sources.iter().all(|source| match source {
            Source::Delimited(file) => snapshot.loaded.get(&file.tab).is_some_and(|state| {
                state.covered
                    && !state.changed
                    && !state.partial
                    && state.omitted == 0
                    && state.missing_details.is_empty()
            }),
            _ => true,
        })
    }

    pub(super) fn tabs_current(&self, tabs: &[TabState], targets: &[loaded::Target]) -> bool {
        self.sources.iter().all(|source| match source {
            Source::Delimited(file) => targets
                .iter()
                .find(|target| target.id() == file.tab)
                .is_some_and(|target| target.verifies_batch(file.tab, tabs)),
            _ => true,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Pair {
    pub(super) id: String,
    pub(super) reversed: bool,
    context: SearchContext,
}

impl Pair {
    pub(super) fn prove(a: &[&Hit], b: &[&Hit], context: &SearchContext) -> Option<Self> {
        if !context.fresh() {
            return None;
        }
        let (left_row, left_key) = record(a, context)?;
        let (right_row, right_key) = record(b, context)?;
        if left_key == right_key || left_row == right_row {
            return None;
        }
        let reversed = left_key > right_key;
        let (first, second) = if reversed {
            (right_key, left_key)
        } else {
            (left_key, right_key)
        };
        let pair_key = hash(
            b"dbmaster/lead-decision/pair/1",
            [context.key.as_slice(), first.as_slice(), second.as_slice()],
        );
        Some(Self {
            id: hex(&pair_key),
            reversed,
            context: context.clone(),
        })
    }

    pub(super) fn fresh(&self) -> bool {
        self.context.fresh()
    }
}

fn hash<'a>(domain: &[u8], parts: impl IntoIterator<Item = &'a [u8]>) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(domain);
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part);
    }
    hash.finalize().into()
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(text, "{b:02x}").expect("writing to a String");
    }
    text
}

fn native(hit: &Hit) -> Option<(i64, &str, &origin::SourceVersion)> {
    if hit.tab.is_some() {
        return None; // Never treat potentially edited loaded data as portable.
    }
    let origin::Anchor::Native {
        rowid,
        digest,
        version,
    } = hit.origin.as_ref()?
    else {
        return None;
    };
    Some((*rowid, digest, version))
}

fn record(proofs: &[&Hit], context: &SearchContext) -> Option<([u8; 32], [u8; 32])> {
    let head = proofs.first()?;
    if !matches!(head.origin, Some(origin::Anchor::Native { .. })) {
        return projected_record(proofs, context);
    }
    let (rowid, _, version) = native(head)?;
    let source = Source::DuckDb {
        path: head.path.clone(),
        version: version.clone(),
    };
    if !context.sources.contains(&source) {
        return None;
    }
    let mut evidence = Vec::with_capacity(proofs.len());
    for hit in proofs {
        let (other_row, digest, other_version) = native(hit)?;
        if hit.path != head.path
            || hit.table != head.table
            || other_row != rowid
            || other_version != version
        {
            return None;
        }
        // Keep the column and ID namespace, not just the raw-cell digest.
        // Changes to the search evidence conservatively invalidate the key.
        evidence.push(hash(
            b"dbmaster/lead-decision/proof/1",
            [
                hit.column.as_bytes(),
                hit.namespace.as_deref().unwrap_or("").as_bytes(),
                digest.as_bytes(),
                &[hit.role as u8],
            ],
        ));
    }
    evidence.sort_unstable();
    evidence.dedup();
    let version = version.decision_fingerprint()?;
    let rowid_bytes = rowid.to_le_bytes();
    let identity = [
        head.path.as_os_str().as_encoded_bytes(),
        head.table.as_bytes(),
        rowid_bytes.as_slice(),
        version.as_slice(),
    ];
    let row = hash(b"dbmaster/lead-decision/row/duckdb/1", identity);
    let key = hash(
        b"dbmaster/lead-decision/record/1",
        identity
            .into_iter()
            .chain(evidence.iter().map(<[u8; 32]>::as_slice)),
    );
    Some((row, key))
}

struct Witness<'a> {
    source: Projected<'a>,
    locator: Vec<u8>,
    cell: &'a [u8; 32],
}

fn witness(hit: &Hit) -> Option<Witness<'_>> {
    let (source, locator, cell) = match hit.origin.as_ref()? {
        #[cfg(unix)]
        origin::Anchor::Delimited(proof) if hit.tab.is_some() => {
            let (binding, locator, cell) = proof.decision_evidence();
            (Projected::Delimited(binding), locator.to_vec(), cell)
        }
        _ if hit.tab.is_some() => return None,
        origin::Anchor::Sqlite(proof) => {
            let (binding, locator, cell) = proof.decision_evidence();
            (Projected::Sqlite(binding), locator.to_vec(), cell)
        }
        #[cfg(unix)]
        origin::Anchor::Parquet(proof) => {
            let (binding, pos, cell) = proof.decision_evidence();
            let mut locator = (pos.group as u64).to_le_bytes().to_vec();
            locator.extend((pos.offset as u64).to_le_bytes());
            (Projected::Parquet(binding), locator, cell)
        }
        #[cfg(unix)]
        origin::Anchor::Xlsx(proof) => {
            let (binding, sheet, row, cell) = proof.decision_evidence();
            // The table name in a hit is display metadata. Require the exact
            // workbook sheet and use the physical row, not the scan ordinal.
            if sheet != hit.table {
                return None;
            }
            (Projected::Xlsx(binding), row.to_le_bytes().to_vec(), cell)
        }
        _ => return None,
    };
    (source.canonical() == hit.path).then_some(Witness {
        source,
        locator,
        cell,
    })
}

fn projected_record(proofs: &[&Hit], context: &SearchContext) -> Option<([u8; 32], [u8; 32])> {
    let head = proofs.first()?;
    let first = witness(head)?;
    if !context.sources.iter().any(|source| match source {
        Source::Projected(expected) => Projected::from_binding(&expected.source)
            .is_some_and(|source| source.same_version(first.source)),
        #[cfg(unix)]
        Source::Delimited(file) => {
            head.tab == Some(file.tab)
                && head.table == file.table
                && Projected::Delimited(&file.binding).same_version(first.source)
        }
        _ => false,
    }) {
        return None;
    }
    let domain = first.source.domain("proof");
    let mut evidence = Vec::with_capacity(proofs.len());
    for hit in proofs {
        let proof = witness(hit)?;
        if hit.path != head.path
            || hit.table != head.table
            || hit.tab != head.tab
            || proof.locator != first.locator
            || !proof.source.same_version(first.source)
        {
            return None;
        }
        evidence.push(hash(
            domain.as_bytes(),
            [
                hit.column.as_bytes(),
                hit.namespace.as_deref().unwrap_or("").as_bytes(),
                proof.cell.as_slice(),
                &[hit.role as u8],
            ],
        ));
    }
    evidence.sort_unstable();
    evidence.dedup();
    let stamp = first.source.fingerprint()?;
    let row = hash(
        first.source.domain("row").as_bytes(),
        [
            head.path.as_os_str().as_encoded_bytes(),
            head.table.as_bytes(),
            first.locator.as_slice(),
            stamp.as_slice(),
        ],
    );
    let key = hash(
        first.source.domain("record").as_bytes(),
        std::iter::once(row.as_slice()).chain(evidence.iter().map(<[u8; 32]>::as_slice)),
    );
    Some((row, key))
}

type Entries = BTreeMap<String, Entry>;

fn regular(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => anyhow::bail!("Decision journal is not a regular file."),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}

fn read(path: &Path) -> Result<Entries> {
    if !regular(path)? {
        return Ok(Entries::new());
    }
    let mut bytes = vec![];
    File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_BYTES,
        "Decision journal exceeds its size limit."
    );
    let doc: Document = serde_json::from_slice(&bytes)?;
    ensure!(
        doc.version == 1 && doc.entries.len() <= MAX_ENTRIES,
        "Unsupported decision journal."
    );
    let mut entries = Entries::new();
    for entry in doc.entries {
        ensure!(
            entry.id.len() == 64
                && entry
                    .id
                    .bytes()
                    .all(|n| n.is_ascii_digit() || (b'a'..=b'f').contains(&n)),
            "Invalid decision identifier."
        );
        ensure!(
            entry.saved_at >= 0
                && chrono::DateTime::from_timestamp_millis(entry.saved_at).is_some(),
            "Invalid decision timestamp."
        );
        ensure!(
            entries.insert(entry.id.clone(), entry).is_none(),
            "Duplicate decision."
        );
    }
    Ok(entries)
}

fn change(
    path: &Path,
    id: &str,
    expected: Option<&Entry>,
    value: Option<Verdict>,
) -> Result<Entries> {
    let parent = path
        .parent()
        .context("No decision configuration directory.")?;
    fs::create_dir_all(parent)?;
    let lock_path = path.with_extension("lock");
    regular(&lock_path)?;
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let lock = options.open(lock_path)?;
    lock.try_lock().context("Decision journal is busy.")?;
    let mut current = read(path)?;
    ensure!(
        current.get(id) == expected,
        "The decision changed. Reload the journal."
    );
    if let Some(verdict) = value {
        current.insert(
            id.to_owned(),
            Entry {
                id: id.to_owned(),
                verdict,
                saved_at: chrono::Utc::now().timestamp_millis(),
            },
        );
    } else {
        current.remove(id);
    }
    ensure!(current.len() <= MAX_ENTRIES, "Decision journal is full.");
    let data = serde_json::to_vec_pretty(&Document {
        version: 1,
        entries: current.values().cloned().collect(),
    })?;
    ensure!(data.len() as u64 <= MAX_BYTES, "Decision journal is full.");
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(&data)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).context("Saving decisions")?;
    Ok(current)
}

pub(super) struct Store {
    path: Option<PathBuf>,
    entries: Entries,
    pub(super) available: bool,
}

impl Store {
    pub(super) fn at(dir: Option<PathBuf>) -> Self {
        let mut store = Self {
            path: dir.map(|dir| dir.join(FILENAME)),
            entries: Entries::new(),
            available: false,
        };
        store.reload();
        store
    }

    pub(super) fn reload(&mut self) {
        self.available = false;
        self.entries.clear();
        if let Some(entries) = self.path.as_deref().and_then(|path| read(path).ok()) {
            self.available = true;
            self.entries = entries;
        }
    }

    pub(super) fn get(&self, id: &str) -> Option<Verdict> {
        self.entries.get(id).map(|entry| entry.verdict)
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.values()
    }

    pub(super) fn save(&mut self, pair: &Pair, verdict: Verdict) -> bool {
        pair.fresh() && self.change(&pair.id, Some(verdict))
    }

    pub(super) fn remove(&mut self, id: &str) -> bool {
        if self.entries.contains_key(id) {
            self.change(id, None)
        } else {
            false
        }
    }

    fn change(&mut self, id: &str, value: Option<Verdict>) -> bool {
        if !self.available {
            return false;
        }
        let Some(path) = self.path.as_deref() else {
            return false;
        };
        match change(path, id, self.entries.get(id), value) {
            Ok(entries) => {
                self.entries = entries;
                true
            }
            Err(_) => {
                self.available = false;
                self.entries.clear();
                false
            }
        }
    }
}

#[cfg(test)]
#[path = "decisions_tests.rs"]
mod tests;

#[cfg(all(test, unix))]
pub(super) use tests::projected_decision_workbook;
