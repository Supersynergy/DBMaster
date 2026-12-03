//! Saved local native relationship descriptors. The file contains only opaque
//! source identities, catalogue identifiers and optional measured aggregates,
//! never paths or row evidence.

use std::{
    collections::HashSet,
    fs::{self, File, Metadata, OpenOptions},
    io::{Read, Write},
    path::Path,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

const VERSION_V1: u8 = 1;
const VERSION_V2: u8 = 2;
const MAX_BYTES: usize = 64 * 1024;
const MAX_COLUMNS: usize = 32;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Binding {
    endpoints: [Endpoint; 2],
    baseline: Option<[KeyProfile; 2]>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct KeyProfile {
    pub(super) rows: u64,
    pub(super) blank: u64,
    pub(super) distinct: u64,
    /// Number of distinct nonblank key tuples with at least two rows.
    pub(super) repeated: u64,
    pub(super) max_repetitions: u64,
}

impl KeyProfile {
    fn is_possible(self) -> bool {
        let Some(nonblank) = self.rows.checked_sub(self.blank) else {
            return false;
        };
        let Some(excess) = nonblank.checked_sub(self.distinct) else {
            return false;
        };
        if self.repeated == 0 {
            return excess == 0 && self.max_repetitions == u64::from(nonblank != 0);
        }
        if self.repeated > self.distinct || self.max_repetitions < 2 {
            return false;
        }
        // Every repeated group contributes one extra row, and at least
        // one contributes max_repetitions - 1. No group can exceed that.
        let groups = u128::from(self.repeated);
        let max_excess = u128::from(self.max_repetitions - 1);
        let excess = u128::from(excess);
        ((groups - 1 + max_excess)..=(groups * max_excess)).contains(&excess)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Endpoint {
    pub(super) source_id: String,
    pub(super) table: String,
    pub(super) columns: Vec<Column>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Column {
    pub(super) name: String,
    pub(super) sql_type: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wire<T> {
    version: u8,
    endpoints: T,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireV2<T, B> {
    version: u8,
    endpoints: T,
    baseline: B,
}

impl Binding {
    pub(super) fn new(mut endpoints: [Endpoint; 2]) -> Result<Self> {
        let width = endpoints[0].columns.len();
        ensure!(
            (1..=MAX_COLUMNS).contains(&width) && width == endpoints[1].columns.len(),
            "Native binding needs equally many key columns on both sides (1 to {MAX_COLUMNS})"
        );
        let mut budget = MAX_BYTES;
        for endpoint in &mut endpoints {
            ensure!(
                endpoint.source_id.len() == 64
                    && endpoint
                        .source_id
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit()),
                "Invalid native source identity"
            );
            endpoint.source_id.make_ascii_lowercase();
            charge_label(&endpoint.table, &mut budget)?;
            let mut seen = HashSet::new();
            for column in &endpoint.columns {
                charge_label(&column.name, &mut budget)?;
                ensure!(
                    !column.name.eq_ignore_ascii_case("rowid")
                        && seen.insert(column.name.to_ascii_lowercase()),
                    "Native binding contains a repeated or physical row column"
                );
                ensure!(
                    matches!(
                        column.sql_type.as_str(),
                        "VARCHAR"
                            | "BOOLEAN"
                            | "TINYINT"
                            | "SMALLINT"
                            | "INTEGER"
                            | "BIGINT"
                            | "HUGEINT"
                    ),
                    "Unsupported native binding key type"
                );
            }
        }
        ensure!(
            endpoints[0]
                .columns
                .iter()
                .zip(&endpoints[1].columns)
                .all(|(left, right)| left.sql_type == right.sql_type),
            "Native binding key column types must match in order"
        );

        let binding = Self {
            endpoints,
            baseline: None,
        };
        binding.json()?;
        Ok(binding)
    }

    pub(super) fn endpoints(&self) -> &[Endpoint; 2] {
        &self.endpoints
    }

    pub(super) fn baseline(&self) -> Option<&[KeyProfile; 2]> {
        self.baseline.as_ref()
    }

    pub(super) fn with_baseline(mut self, baseline: [KeyProfile; 2]) -> Result<Self> {
        ensure!(
            baseline.iter().all(|profile| profile.is_possible()),
            "Invalid native binding key profile"
        );
        self.baseline = Some(baseline);
        self.json()?;
        Ok(self)
    }

    pub(super) fn read(path: &Path) -> Result<Self> {
        let before = fs::symlink_metadata(path).context("Reading native binding metadata")?;
        regular_size(&before)?;
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // Do not block on a FIFO swapped in after the metadata check.
            options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = options.open(path).context("Opening native binding")?;
        let opened = file.metadata()?;
        regular_size(&opened)?;
        ensure!(
            same_stamp(&before, &opened)?,
            "Native binding changed while opening"
        );

        let mut reader = file.take((MAX_BYTES + 1) as u64);
        let mut bytes = Vec::new();
        reader
            .read_to_end(&mut bytes)
            .context("Reading native binding")?;
        ensure!(bytes.len() <= MAX_BYTES, "Native binding exceeds 64 KiB");
        let after = fs::symlink_metadata(path)?;
        let end = reader.get_ref().metadata()?;
        ensure!(
            same_stamp(&opened, &after)? && same_stamp(&opened, &end)?,
            "Native binding changed while reading"
        );
        // Derived Serde structs also accept positional JSON arrays. This
        // format permits objects only; decode the original bytes afterward
        // so duplicate JSON fields are still rejected by the derived schema.
        let shape: serde_json::Value =
            serde_json::from_slice(&bytes).context("Invalid native binding JSON")?;
        ensure!(
            shape.is_object()
                && shape["endpoints"].as_array().is_some_and(|endpoints| {
                    endpoints.iter().all(|endpoint| {
                        endpoint.is_object()
                            && endpoint["columns"].as_array().is_some_and(|columns| {
                                columns.iter().all(serde_json::Value::is_object)
                            })
                    })
                }),
            "Invalid native binding JSON object structure"
        );
        match shape["version"].as_u64() {
            Some(version) if version == u64::from(VERSION_V1) => {
                let wire: Wire<[Endpoint; 2]> =
                    serde_json::from_slice(&bytes).context("Invalid native binding JSON")?;
                Self::new(wire.endpoints)
            }
            Some(version) if version == u64::from(VERSION_V2) => {
                ensure!(
                    shape["baseline"].as_array().is_some_and(|profiles| {
                        profiles.iter().all(serde_json::Value::is_object)
                    }),
                    "Invalid native binding baseline object structure"
                );
                let wire: WireV2<[Endpoint; 2], [KeyProfile; 2]> =
                    serde_json::from_slice(&bytes).context("Invalid native binding JSON")?;
                Self::new(wire.endpoints)?.with_baseline(wire.baseline)
            }
            _ => anyhow::bail!("Unsupported native binding version"),
        }
    }

    pub(super) fn write_new(&self, path: &Path) -> Result<()> {
        let contents = self.json()?;
        let parent = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let name = path
            .file_name()
            .context("Native binding needs a file name")?;
        let parent = parent
            .canonicalize()
            .context("Opening native binding output directory")?;
        let target = parent.join(name);

        // A dangling symlink is an existing entry too. persist_noclobber
        // independently fences an entry created after this precheck.
        match fs::symlink_metadata(&target) {
            Ok(_) => anyhow::bail!("Native binding destination already exists"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("Checking native binding destination"),
        }
        #[cfg(unix)]
        let directory = File::open(&parent).context("Opening native binding output directory")?;
        let mut temp = tempfile::NamedTempFile::new_in(&parent)
            .context("Creating native binding temporary file")?;
        temp.write_all(&contents)
            .context("Writing native binding")?;
        temp.as_file()
            .sync_all()
            .context("Syncing native binding")?;
        temp.persist_noclobber(&target)
            .context("Saving native binding without replacing an existing entry")?;
        #[cfg(unix)]
        directory
            .sync_all()
            .context("Native binding was saved, but syncing its directory failed")?;
        Ok(())
    }

    fn json(&self) -> Result<Vec<u8>> {
        let mut json = if let Some(baseline) = &self.baseline {
            serde_json::to_vec(&WireV2 {
                version: VERSION_V2,
                endpoints: &self.endpoints,
                baseline,
            })?
        } else {
            serde_json::to_vec(&Wire {
                version: VERSION_V1,
                endpoints: &self.endpoints,
            })?
        };
        json.push(b'\n');
        ensure!(json.len() <= MAX_BYTES, "Native binding exceeds 64 KiB");
        Ok(json)
    }
}

fn charge_label(value: &str, budget: &mut usize) -> Result<()> {
    *budget = budget
        .checked_sub(value.len())
        .context("Native binding exceeds 64 KiB")?;
    ensure!(
        !value.trim().is_empty() && !value.contains('\0'),
        "Invalid native binding catalogue identifier"
    );
    Ok(())
}

fn regular_size(meta: &Metadata) -> Result<()> {
    ensure!(
        meta.is_file(),
        "Native binding must be a regular file, not a symlink"
    );
    ensure!(
        meta.len() <= MAX_BYTES as u64,
        "Native binding exceeds 64 KiB"
    );
    Ok(())
}

fn same_stamp(before: &Metadata, after: &Metadata) -> std::io::Result<bool> {
    if !after.is_file() || before.len() != after.len() || before.modified()? != after.modified()? {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok((
            before.dev(),
            before.ino(),
            before.ctime(),
            before.ctime_nsec(),
        ) == (after.dev(), after.ino(), after.ctime(), after.ctime_nsec()))
    }
    #[cfg(not(unix))]
    Ok(true)
}

#[cfg(test)]
#[path = "native_binding_tests.rs"]
mod tests;
