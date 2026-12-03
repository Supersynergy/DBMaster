use std::{collections::VecDeque, path::Path, sync::Arc};

use super::{MAX_HITS, origin::SourceVersion};

const MAX_ENTRIES: usize = 48;
const MAX_CANDIDATES_PER_ENTRY: usize = 2 * MAX_HITS;
const MAX_VALUE_BYTES: usize = 1024;
const MAX_DIGEST_BYTES: usize = 64;
const MAX_PATH_BYTES: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Candidate {
    pub(super) value: String,
    pub(super) distance: u32,
    pub(super) quality: u32,
    pub(super) alias_match: bool,
    pub(super) rowid: Option<i64>,
    pub(super) digest: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Key {
    path: Option<blake3::Hash>,
    version: SourceVersion,
    request: blake3::Hash,
}

impl Key {
    pub(super) fn new(path: &Path, version: &SourceVersion, sql: &str, normalized: &str) -> Self {
        let path = path.as_os_str().as_encoded_bytes();
        let mut request = blake3::Hasher::new();
        for field in [sql.as_bytes(), normalized.as_bytes()] {
            request.update(&(field.len() as u64).to_le_bytes());
            request.update(field);
        }
        Self {
            path: (path.len() <= MAX_PATH_BYTES).then(|| blake3::hash(path)),
            version: version.clone(),
            request: request.finalize(),
        }
    }

    pub(super) fn with_aliases(mut self, keys: &[String]) -> Self {
        let mut stamp = blake3::Hasher::new();
        stamp.update(b"dbmaster.lead.aliases.v1");
        stamp.update(self.request.as_bytes());
        for key in keys {
            stamp.update(&(key.len() as u64).to_le_bytes());
            stamp.update(key.as_bytes());
        }
        self.request = stamp.finalize();
        self
    }
}

/// In-memory LRU, oldest first. The caller validates file versions and
/// only publishes completed, error-free candidate scans.
#[derive(Default)]
pub(super) struct Cache {
    entries: VecDeque<(Key, Arc<[Candidate]>)>,
}

impl Cache {
    pub(super) fn get(&mut self, key: &Key) -> Option<Arc<[Candidate]>> {
        let index = self.entries.iter().position(|(stored, _)| stored == key)?;
        let entry = self.entries.remove(index)?;
        let rows = Arc::clone(&entry.1);
        self.entries.push_back(entry);
        Some(rows)
    }

    pub(super) fn insert(&mut self, key: Key, rows: Arc<[Candidate]>) {
        if key.path.is_none() {
            return;
        }
        self.entries.retain(|(stored, _)| {
            stored.path != key.path || (stored.version == key.version && stored != &key)
        });
        if rows.len() > MAX_CANDIDATES_PER_ENTRY
            || rows.iter().any(|row| {
                row.value.capacity() > MAX_VALUE_BYTES
                    || row
                        .digest
                        .as_ref()
                        .is_some_and(|digest| digest.capacity() > MAX_DIGEST_BYTES)
            })
        {
            return;
        }
        if self.entries.len() == MAX_ENTRIES {
            self.entries.pop_front();
        }
        self.entries.push_back((key, rows));
    }

    pub(super) fn absorb(&mut self, pending: Cache) {
        for (key, rows) in pending.entries {
            self.insert(key, rows);
        }
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}
