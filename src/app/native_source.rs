//! Physical DuckDB source proof shared by lead search and relationship review.

use std::{
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use anyhow::{Result, bail};
use dbmaster::data::DataTable;
#[cfg(any(unix, windows))]
use sha2::{Digest, Sha256};

#[derive(serde::Serialize, Clone, Debug, PartialEq, Eq, Hash)]
struct FileVersion {
    modified: SystemTime,
    length: u64,
    // Preserve the serialized lead-decision fingerprints from earlier builds.
    #[serde(skip_serializing)]
    created: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    #[cfg(windows)]
    identity: (u64, [u8; 16], i64),
}

impl FileVersion {
    #[cfg(unix)]
    fn read(path: &Path) -> std::io::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let stat = fs::metadata(path)?;
        Ok(Self {
            modified: stat.modified()?,
            length: stat.len(),
            identity: (stat.dev(), stat.ino(), stat.ctime(), stat.ctime_nsec()),
            created: stat.created().ok(),
        })
    }

    #[cfg(windows)]
    fn read(path: &Path) -> std::io::Result<Self> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_BASIC_INFO, FILE_ID_INFO, FileBasicInfo, FileIdInfo, GetFileInformationByHandleEx,
        };

        let file = fs::File::open(path)?;
        let stat = file.metadata()?;
        let mut id = FILE_ID_INFO::default();
        let mut basic = FILE_BASIC_INFO::default();
        let handle = file.as_raw_handle();
        // These two documented classes fill exactly the given repr(C) buffer
        // while the read-only handle remains live. Unsupported file systems
        // yield no proof, so the exact review cannot bind to those tabs.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileIdInfo,
                (&mut id as *mut FILE_ID_INFO).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            ) != 0
                && GetFileInformationByHandleEx(
                    handle,
                    FileBasicInfo,
                    (&mut basic as *mut FILE_BASIC_INFO).cast(),
                    size_of::<FILE_BASIC_INFO>() as u32,
                ) != 0
        };
        if !ok {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self {
            modified: stat.modified()?,
            length: stat.len(),
            created: stat.created().ok(),
            identity: (
                id.VolumeSerialNumber,
                id.FileId.Identifier,
                basic.ChangeTime,
            ),
        })
    }

    #[cfg(not(any(unix, windows)))]
    fn read(_path: &Path) -> std::io::Result<Self> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

/// A change to either the DB or its write-ahead log invalidates physical
/// row identifiers. Missing stamps disable the action, not the result.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct SourceVersion {
    database: FileVersion,
    wal: Option<FileVersion>,
}

impl SourceVersion {
    pub(crate) fn read(path: &Path) -> std::io::Result<Self> {
        let canonical = path.canonicalize()?;
        let database = FileVersion::read(&canonical)?;
        let mut wal = canonical.into_os_string();
        wal.push(".wal");
        let wal = match FileVersion::read(Path::new(&wal)) {
            Ok(stamp) => Some(stamp),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => return Err(err),
        };
        Ok(Self { database, wal })
    }

    /// Saving requires a physical file identity in addition to the size and
    /// timestamps. Unsupported platforms can still use session comparisons.
    pub(crate) fn decision_fingerprint(&self) -> Option<Vec<u8>> {
        cfg!(unix).then(|| serde_json::to_vec(self).ok()).flatten()
    }

    /// Stable local file binding independent of edits to content or WAL.
    /// Creation time also distinguishes an inode or file id reused after
    /// removal. The resolved local path is hashed rather than written out.
    #[cfg(any(unix, windows))]
    pub(crate) fn binding_id(&self, resolved: &Path) -> Option<String> {
        let created = self.database.created?;
        let mut digest = Sha256::new();
        let platform_id = (self.database.identity.0, self.database.identity.1);
        let platform = serde_json::to_vec(&(platform_id, created)).ok()?;
        let path = resolved.as_os_str().as_encoded_bytes();
        digest.update(b"dbmaster/native-relationship/source/v1");
        digest.update((path.len() as u64).to_le_bytes());
        digest.update(path);
        digest.update(platform);
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(64);
        for byte in digest.finalize() {
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 15)]));
        }
        Some(out)
    }

    #[cfg(not(any(unix, windows)))]
    pub(crate) fn binding_id(&self, _resolved: &Path) -> Option<String> {
        None
    }

    pub(crate) fn check(&self, path: &Path) -> Result<()> {
        if Self::read(path).ok().as_ref() != Some(self) {
            bail!("DuckDB source changed. Search again to open the original row.");
        }
        Ok(())
    }
}

pub(crate) fn open_native(
    path: PathBuf,
    table: String,
    column: String,
    rowid: i64,
    digest: String,
    version: SourceVersion,
) -> Result<(dbmaster::formats::large::LargeTable, DataTable, usize, usize)> {
    version.check(&path)?;
    let handle = dbmaster::formats::large::open_duckdb_table(&path, &table)?;
    let (page, row, col) = handle.locate_duckdb_row(rowid, &column, &digest, 100)?;
    version.check(&path)?;
    Ok((handle, page, row, col))
}
