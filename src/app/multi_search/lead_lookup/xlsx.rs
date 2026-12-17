use super::Control;
use anyhow::{Result, anyhow, ensure};
use calamine::{DataRef, Reader as _, SheetType, Xlsx};
#[cfg(unix)]
use dbmaster::data::{CellValue, ColumnInfo, DataTable};
use quick_xml::{Reader as Xml, events::Event};
#[cfg(unix)]
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs::{File, Metadata, OpenOptions, symlink_metadata};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;
use zip::ZipArchive;

#[cfg(unix)]
#[path = "xlsx_formula_origins.rs"]
mod formula_origins;
#[cfg(unix)]
type PackageCheck = formula_origins::Catalog;
#[cfg(not(unix))]
type PackageCheck = ();

const INVALID: &str = "Excel-Quelle konnte nicht sicher gelesen werden";
const LIMIT: &str = "Excel-Quelle überschreitet eine sichere Lesegrenze";
const CHANGED: &str = "Excel-Quelle wurde ersetzt oder verändert";
const CANCELLED: &str = "Excel-Suche abgebrochen";
const EXTERNAL: &str = "Excel-Quelle enthält externe Paketbeziehungen";
const MIB: u64 = 1024 * 1024;
const MAX_ARCHIVE: u64 = 128 * MIB;
const MAX_PACKAGE: u64 = 768 * MIB;
const MAX_ENTRIES: usize = 4096;
const MAX_CELL_TEXT: usize = 32_767 * 4;
const MAX_INTEGER: i64 = 999_999_999_999_999;
#[cfg(unix)]
const MAX_PREVIEW_COLUMNS: usize = 128;
#[cfg(unix)]
const MAX_PREVIEW_BYTES: usize = MIB as usize;

pub(super) fn candidate(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsx") || ext.eq_ignore_ascii_case("xlsm"))
}

fn clean<T, E>(result: std::result::Result<T, E>) -> Result<T> {
    result.map_err(|_| anyhow!(INVALID))
}

fn running(control: &Control) -> Result<()> {
    ensure!(!control.stopped(), "{CANCELLED}");
    Ok(())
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
    fn new(meta: Metadata) -> Result<Self> {
        ensure!(meta.is_file(), "{INVALID}");
        Self::path_entry(meta)
    }

    fn path_entry(meta: Metadata) -> Result<Self> {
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
}

#[derive(Clone, Debug)]
pub(super) struct Binding {
    asked: PathBuf,
    canonical: PathBuf,
    stamp: Stamp,
    asked_stamp: Stamp,
    package_checked: Arc<OnceLock<PackageCheck>>,
}

impl PartialEq for Binding {
    fn eq(&self, other: &Self) -> bool {
        // Package validation is a read cache, not part of the file binding.
        self.asked == other.asked
            && self.canonical == other.canonical
            && self.stamp == other.stamp
            && self.asked_stamp == other.asked_stamp
    }
}

impl Eq for Binding {}

impl Binding {
    pub(super) fn capture(path: &Path) -> Result<Self> {
        let asked = std::path::absolute(path).map_err(|_| anyhow!(INVALID))?;
        let canonical = clean(asked.canonicalize())?;
        let stamp = Stamp::new(clean(symlink_metadata(&canonical))?)?;
        ensure!(stamp.len <= MAX_ARCHIVE, "{LIMIT}");
        let binding = Self {
            asked_stamp: Stamp::path_entry(clean(symlink_metadata(&asked))?)?,
            asked,
            canonical,
            stamp,
            package_checked: Arc::new(OnceLock::new()),
        };
        ensure!(binding.unchanged(), "{CHANGED}");
        Ok(binding)
    }

    pub(super) fn canonical(&self) -> &Path {
        &self.canonical
    }

    #[cfg(unix)]
    pub(super) fn decision_fingerprint(&self) -> Option<Vec<u8>> {
        serde_json::to_vec(&self.stamp).ok()
    }

    #[cfg(unix)]
    pub(super) fn same_version(&self, other: &Self) -> bool {
        self.canonical == other.canonical && self.stamp == other.stamp
    }

    #[cfg(unix)]
    pub(super) fn read_record(
        &self,
        control: &Control,
        sheet: &Sheet,
        physical_row: u32,
        logical_col: usize,
    ) -> Result<Record> {
        ensure!(sheet.stamp == self.stamp, "{CHANGED}");
        ensure!(self.package_checked.get().is_some(), "{INVALID}");
        self.read_inner(control, true, |reader| {
            reader.record(control, sheet, physical_row, logical_col)
        })
    }

    #[cfg(unix)]
    pub(super) fn literal_coordinate(&self, sheet: &Sheet, row: u32, logical_col: usize) -> bool {
        sheet.stamp == self.stamp
            && logical_col < sheet.columns.len()
            && self.package_checked.get().is_some_and(|check| {
                matches!(
                    check.kind(&sheet.name, row, sheet.left + logical_col as u32),
                    formula_origins::Kind::Literal
                )
            })
    }

    pub(super) fn unchanged(&self) -> bool {
        self.asked
            .canonicalize()
            .is_ok_and(|path| path == self.canonical)
            && symlink_metadata(&self.asked)
                .ok()
                .and_then(|meta| Stamp::path_entry(meta).ok())
                .is_some_and(|stamp| stamp == self.asked_stamp)
            && symlink_metadata(self.canonical())
                .ok()
                .and_then(|meta| Stamp::new(meta).ok())
                .is_some_and(|stamp| stamp == self.stamp)
    }

    pub(super) fn read<T>(
        &self,
        control: &Control,
        use_book: impl FnOnce(&mut Reader<'_>) -> Result<T>,
    ) -> Result<T> {
        // An immutable Unix binding can reuse the package scan across the
        // exact and similar phases. Weak stamps must still check each time.
        self.read_inner(control, cfg!(unix), use_book)
    }

    fn read_inner<T>(
        &self,
        control: &Control,
        reuse_preflight: bool,
        use_book: impl FnOnce(&mut Reader<'_>) -> Result<T>,
    ) -> Result<T> {
        running(control)?;
        ensure!(self.unchanged(), "{CHANGED}");
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            // Refuse a symlink/FIFO swapped in between the path check and open.
            options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
        }
        let file = clean(options.open(self.canonical()))?;
        let pinned = || {
            file.metadata()
                .ok()
                .and_then(|meta| Stamp::new(meta).ok())
                .is_some_and(|stamp| stamp == self.stamp)
                && self.unchanged()
        };
        ensure!(pinned(), "{CHANGED}");
        let result = (|| {
            let input = || {
                BufReader::new(Input {
                    file: &file,
                    control,
                    len: self.stamp.len,
                })
            };
            // The search fully checks package expansion and relationships.
            // A later original-row read reuses that certificate only on
            // this unchanged, physical workbook version. Do not inflate
            // every worksheet again just to open one row.
            let _checked =
                if let Some(checked) = self.package_checked.get().filter(|_| reuse_preflight) {
                    checked
                } else {
                    let certificate = preflight(input(), self.stamp.len, control)?;
                    ensure!(pinned(), "{CHANGED}");
                    self.package_checked.get_or_init(|| certificate)
                };
            clean((&file).rewind())?;
            let book = clean(Xlsx::new(input()))?;
            let mut seen = HashSet::new();
            for meta in book.sheets_metadata() {
                ensure!(
                    !meta.name.is_empty() && seen.insert(&meta.name),
                    "{INVALID}"
                );
            }
            let sheets = book
                .sheets_metadata()
                .iter()
                .filter(|sheet| sheet.typ == SheetType::WorkSheet)
                .map(|sheet| sheet.name.clone())
                .collect();
            running(control)?;
            use_book(&mut Reader {
                book,
                sheets,
                #[cfg(unix)]
                stamp: &self.stamp,
                #[cfg(unix)]
                formula_origins: _checked,
            })
        })();
        running(control)?;
        ensure!(pinned(), "{CHANGED}");
        result
    }
}

// Calamine and ZIP both use the same open file description; neither reopens a
// path. The byte view cannot grow and cancelled reads don't wait for an XML cell.
struct Input<'a> {
    file: &'a File,
    control: &'a Control,
    len: u64,
}

impl Read for Input<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        stopped_io(self.control)?;
        let pos = self.file.stream_position()?;
        let bytes = buf.len().min(self.len.saturating_sub(pos) as usize);
        self.file.read(&mut buf[..bytes])
    }
}

impl Seek for Input<'_> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        stopped_io(self.control)?;
        let offset = match pos {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
            SeekFrom::Current(n) => self.file.stream_position()?.checked_add_signed(n),
        }
        .filter(|&n| n <= self.len)
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        self.file.seek(SeekFrom::Start(offset))
    }
}

fn stopped_io(control: &Control) -> io::Result<()> {
    if control.stopped() {
        // Interrupted can be retried indefinitely by Read::read_exact.
        return Err(io::Error::other(CANCELLED));
    }
    Ok(())
}

// Bound the directory before ZIP allocates and walks its central entries.
// Within this package limit, a single-volume classic directory suffices.
fn directory(input: &mut (impl Read + Seek), len: u64) -> Result<(usize, u64)> {
    let tail_len = len.min(22 + u64::from(u16::MAX)) as usize;
    clean(input.seek(SeekFrom::Start(len - tail_len as u64)))?;
    let mut tail = vec![0; tail_len];
    clean(input.read_exact(&mut tail))?;
    let at = tail
        .windows(4)
        .rposition(|bytes| bytes == b"PK\x05\x06")
        .ok_or_else(|| anyhow!(INVALID))?;
    let end = &tail[at..];
    ensure!(end.len() >= 22, "{INVALID}");
    let short = |n| u16::from_le_bytes([end[n], end[n + 1]]);
    let word = |n| {
        u64::from(u32::from_le_bytes([
            end[n],
            end[n + 1],
            end[n + 2],
            end[n + 3],
        ]))
    };
    let count = usize::from(short(10));
    let start = word(16);
    ensure!(end.len() == 22 + usize::from(short(20)), "{INVALID}");
    ensure!(
        short(4) == 0 && short(6) == 0 && short(8) == short(10),
        "{INVALID}"
    );
    ensure!(
        count > 0 && count <= MAX_ENTRIES && word(12) <= 8 * MIB,
        "{LIMIT}"
    );
    ensure!(
        start + word(12) == len - tail_len as u64 + at as u64,
        "{INVALID}"
    );
    if at >= 20 {
        ensure!(&tail[at - 20..at - 16] != b"PK\x06\x07", "{LIMIT}");
    }
    clean(input.rewind())?;
    Ok((count, start))
}

#[cfg(unix)]
#[derive(Clone, Copy, Default)]
enum TagContext {
    #[default]
    Text,
    Tag,
    Quote(u8),
}

#[cfg(unix)]
impl TagContext {
    fn through(self, bytes: &[u8]) -> Self {
        // Raw '<' cannot occur inside a well-formed attribute value. The
        // latest opener is sufficient; scan only its local tag suffix.
        let (mut context, tail) = match bytes.iter().rposition(|&byte| byte == b'<') {
            Some(i) => (Self::Tag, &bytes[i + 1..]),
            None => (self, bytes),
        };
        for &byte in tail {
            context = match context {
                Self::Text => break,
                Self::Tag if byte == b'>' => Self::Text,
                Self::Tag if matches!(byte, b'\'' | b'"') => Self::Quote(byte),
                Self::Quote(quote) if byte == quote => Self::Tag,
                other => other,
            };
        }
        context
    }
}

#[cfg(unix)]
#[derive(Default)]
struct FormulaProbe {
    buffer: Vec<u8>,
    context: TagContext,
    pending_equals: bool,
}

#[cfg(unix)]
impl FormulaProbe {
    fn feed(&mut self, chunk: &[u8]) -> bool {
        static MARKERS: OnceLock<regex::bytes::Regex> = OnceLock::new();
        let markers = MARKERS.get_or_init(|| {
            regex::bytes::Regex::new(r"(?-u)[<:]f[ \t\r\n/>]|[ \t\r\n:][cv]m|\x00")
                .expect("static XML marker pattern")
        });
        if self.pending_equals
            && let Some(byte) = chunk.iter().copied().find(|byte| !xml_space(*byte))
        {
            if byte == b'=' {
                return true;
            }
            self.pending_equals = false;
        }
        self.buffer.extend_from_slice(chunk);
        for (i, marker) in markers.find_iter(&self.buffer).enumerate() {
            if i >= 1024 || marker.as_bytes().starts_with(b"<f") || marker.as_bytes() == b"\0" {
                return true;
            }
            if !matches!(
                self.context.through(&self.buffer[..marker.start()]),
                TagContext::Tag
            ) {
                continue;
            }
            if marker.as_bytes().starts_with(b":f") {
                return true;
            }
            // cm/vm must be attribute names, not units or text inside
            // an attribute value. XML whitespace may split name and '='.
            match self.buffer[marker.end()..]
                .iter()
                .copied()
                .find(|byte| !xml_space(*byte))
            {
                Some(b'=') => return true,
                None => self.pending_equals = true,
                _ => {}
            }
        }
        let keep = self.buffer.len().saturating_sub(2);
        self.context = self.context.through(&self.buffer[..keep]);
        self.buffer.drain(..keep);
        false
    }
}

#[cfg(unix)]
fn xml_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

fn preflight(mut input: BufReader<Input<'_>>, len: u64, control: &Control) -> Result<PackageCheck> {
    let (entries, start) = directory(&mut input, len)?;
    let mut zip = clean(ZipArchive::new(input))?;
    ensure!(
        zip.len() == entries && zip.offset() == 0 && zip.central_directory_start() == start,
        "{INVALID}"
    );
    ensure!(!clean(zip.has_overlapping_files())?, "{INVALID}");
    let mut seen = HashSet::new();
    let mut unpacked = 0u64;
    #[cfg(unix)]
    let mut suspect = std::collections::BTreeSet::new();
    let mut buf = [0; 64 * 1024];
    for index in 0..entries {
        running(control)?;
        let mut member = clean(zip.by_index(index))?;
        let name = clean(std::str::from_utf8(member.name_raw()))?.to_ascii_lowercase();
        ensure!(
            !name.is_empty()
                && name.len() <= 1024
                && !name.starts_with('/')
                && !name.contains(['\\', ':', '\0'])
                && !name.split('/').any(|part| matches!(part, "." | ".."))
                && seen.insert(name.clone()),
            "{INVALID}"
        );
        ensure!(!member.encrypted(), "{INVALID}");
        let worksheet = name.starts_with("xl/worksheets/")
            && name.ends_with(".xml")
            && !name["xl/worksheets/".len()..].contains('/');
        let cap = match name.as_str() {
            "xl/sharedstrings.xml" => 64 * MIB,
            _ if worksheet => 384 * MIB,
            s if s.ends_with(".rels") => MIB,
            s if s.ends_with(".xml") => 8 * MIB,
            _ => 32 * MIB,
        };
        let declared = member.size();
        ensure!(
            declared <= cap && declared <= MAX_PACKAGE - unpacked,
            "{LIMIT}"
        );
        let mut relationships = name.ends_with(".rels").then(Vec::new);
        let mut actual = 0;
        #[cfg(unix)]
        let mut formula_probe = FormulaProbe::default();
        #[cfg(unix)]
        let mut inspect_formula = worksheet;
        loop {
            running(control)?;
            let remaining = (cap - actual).min(MAX_PACKAGE - unpacked);
            let take = buf.len().min((remaining + 1) as usize);
            let read = clean(member.read(&mut buf[..take]))?;
            if read == 0 {
                break;
            }
            let bytes = read as u64;
            ensure!(bytes <= remaining, "{LIMIT}");
            #[cfg(unix)]
            if inspect_formula && formula_probe.feed(&buf[..read]) {
                suspect.insert(name.clone());
                inspect_formula = false;
            }
            actual += bytes;
            unpacked += bytes;
            if let Some(xml) = &mut relationships {
                xml.extend_from_slice(&buf[..read]);
            }
        }
        ensure!(actual == declared, "{INVALID}");
        if let Some(xml) = relationships {
            check_relationships(&name, &xml, control)?;
        }
    }
    ensure!(
        [
            "_rels/.rels",
            "xl/workbook.xml",
            "xl/_rels/workbook.xml.rels"
        ]
        .iter()
        .all(|name| seen.contains(*name)),
        "{INVALID}"
    );
    #[cfg(unix)]
    {
        let catalog = PackageCheck::build(&mut zip, &suspect, control);
        running(control)?;
        Ok(catalog)
    }
    #[cfg(not(unix))]
    Ok(())
}

fn check_relationships(name: &str, content: &[u8], control: &Control) -> Result<()> {
    let mut xml = Xml::from_reader(content);
    loop {
        running(control)?;
        match clean(xml.read_event())? {
            Event::Start(tag) | Event::Empty(tag)
                if tag.local_name().as_ref() == "Relationship" =>
            {
                let (mut role, mut target) = (None, None);
                let mut external = false;
                for attr in tag.attributes() {
                    let attr = clean(attr)?;
                    let value = clean(attr.normalized_value(quick_xml::XmlVersion::Implicit1_0))?;
                    match attr.key.local_name().as_ref() {
                        "TargetMode" => external |= value.eq_ignore_ascii_case("external"),
                        "Type" => role = Some(value),
                        "Target" => target = Some(value),
                        _ => {}
                    }
                }
                // Worksheet hyperlinks are inert cell decoration in this
                // reader. The sheet cell iterator does not resolve them.
                if external {
                    const LINKS: &[&str] = &[
                        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink",
                        "http://purl.oclc.org/ooxml/officeDocument/relationships/hyperlink",
                    ];
                    ensure!(
                        name.starts_with("xl/worksheets/_rels/")
                            && name.ends_with(".xml.rels")
                            && role.as_deref().is_some_and(|kind| LINKS.contains(&kind)),
                        "{EXTERNAL}"
                    );
                }
                // A custom officeDocument path could make Calamine load a sheet
                // as workbook metadata, bypassing the tighter metadata budget.
                if name == "_rels/.rels"
                    && role.is_some_and(|role| role.ends_with("/relationships/officeDocument"))
                {
                    ensure!(
                        target.is_some_and(|target| target
                            .trim_start_matches('/')
                            .eq_ignore_ascii_case("xl/workbook.xml")),
                        "{INVALID}"
                    );
                }
            }
            Event::DocType(_) => return Err(anyhow!(INVALID)),
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Sheet {
    pub(super) name: String,
    pub(super) columns: Vec<String>,
    header: u32,
    left: u32,
    #[cfg(unix)]
    stamp: Stamp,
}

pub(super) struct Reader<'a> {
    book: Xlsx<BufReader<Input<'a>>>,
    sheets: Vec<String>,
    #[cfg(unix)]
    stamp: &'a Stamp,
    #[cfg(unix)]
    formula_origins: &'a PackageCheck,
}

#[cfg(unix)]
#[derive(Debug)]
pub(super) struct Record {
    pub(super) table: DataTable,
    pub(super) column: usize,
    pub(super) witness: [u8; 32],
    pub(super) omitted: usize,
    pub(super) cached_formula: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Cell {
    Text(String),
    Integer(i64),
    Other,
    Unavailable,
}

#[cfg(unix)]
pub(super) fn digest(cell: &Cell, formula: bool) -> Option<[u8; 32]> {
    let mut sha = Sha256::new();
    sha.update(b"dbmaster-xlsx-cache-cell-v1");
    sha.update([u8::from(formula)]);
    match cell {
        Cell::Text(text) => {
            sha.update([1]);
            sha.update(text.as_bytes());
        }
        Cell::Integer(value) => {
            sha.update([2]);
            sha.update(value.to_le_bytes());
        }
        Cell::Other | Cell::Unavailable => return None,
    }
    Some(sha.finalize().into())
}

fn coordinate(last: &mut Option<(u32, u32)>, pos: (u32, u32)) -> Result<()> {
    ensure!(pos.0 < 1_048_576 && pos.1 < 16_384, "{INVALID}");
    ensure!(last.is_none_or(|last| last < pos), "{INVALID}");
    *last = Some(pos);
    Ok(())
}

fn kept_text(text: &str) -> Result<String> {
    ensure!(text.len() <= MAX_CELL_TEXT, "{LIMIT}");
    Ok(text.to_owned())
}

fn header_name(value: DataRef<'_>) -> Result<Option<String>> {
    Ok(match value {
        DataRef::String(s) => Some(kept_text(&s)?),
        DataRef::SharedString(s) => Some(kept_text(s)?),
        DataRef::Float(f) => Some(f.to_string()),
        DataRef::Int(i) => Some(i.to_string()),
        DataRef::Bool(b) => Some(b.to_string()),
        _ => None,
    })
}

fn projected(value: &DataRef<'_>, formula: bool) -> Result<Cell> {
    Ok(match value {
        DataRef::Empty if formula => Cell::Unavailable,
        DataRef::Error(_) => Cell::Unavailable,
        DataRef::String(s) if formula && s.is_empty() => Cell::Unavailable,
        DataRef::String(s) if !s.is_empty() => Cell::Text(kept_text(s)?),
        DataRef::SharedString(s) if !s.is_empty() => Cell::Text(kept_text(s)?),
        DataRef::Int(i) if (-MAX_INTEGER..=MAX_INTEGER).contains(i) => Cell::Integer(*i),
        DataRef::Float(f) if f.fract() == 0.0 && f.abs() <= MAX_INTEGER as f64 => {
            Cell::Integer(*f as i64)
        }
        _ => Cell::Other,
    })
}

impl Reader<'_> {
    pub(super) fn sheet_names(&self) -> &[String] {
        &self.sheets
    }

    pub(super) fn layout(&mut self, name: &str, control: &Control) -> Result<Option<Sheet>> {
        self.layout_inner(name, control, false)
    }

    /// The caller has proved that numbered fallback headers cannot enter
    /// the projection. A later data row can shift the layout's left bound
    /// and fallback names, but it cannot change the coordinates of named
    /// headers. Read the header only; visit still validates every row.
    pub(super) fn layout_named(&mut self, name: &str, control: &Control) -> Result<Option<Sheet>> {
        self.layout_inner(name, control, true)
    }

    fn layout_inner(
        &mut self,
        name: &str,
        control: &Control,
        named: bool,
    ) -> Result<Option<Sheet>> {
        ensure!(self.sheets.iter().any(|sheet| sheet == name), "{INVALID}");
        running(control)?;
        let mut reader = clean(self.book.worksheet_cells_reader(name))?;
        let mut last = None;
        let mut header = None;
        let (mut left, mut right) = (u32::MAX, 0);
        let mut headers = BTreeMap::new();
        let mut header_bytes = 0;
        loop {
            running(control)?;
            let Some(cell) = clean(reader.next_cell_with_formula_metadata())? else {
                break;
            };
            coordinate(&mut last, cell.pos)?;
            if named && header.is_some_and(|header| cell.pos.0 > header) {
                break;
            }
            if matches!(cell.value, DataRef::Empty) {
                continue;
            }
            let (row, column) = cell.pos;
            left = left.min(column);
            right = right.max(column);
            if *header.get_or_insert(row) == row
                && let Some(name) = header_name(cell.value)?
            {
                header_bytes += name.len() as u64;
                ensure!(header_bytes <= 8 * MIB, "{LIMIT}");
                headers.insert(column, name);
            }
        }
        Ok(header.map(|header| Sheet {
            name: name.to_owned(),
            columns: (left..=right)
                .enumerate()
                .map(|(i, column)| {
                    headers
                        .remove(&column)
                        .unwrap_or_else(|| format!("Column{}", i + 1))
                })
                .collect(),
            header,
            left,
            #[cfg(unix)]
            stamp: self.stamp.clone(),
        }))
    }

    #[cfg(any(test, not(unix)))]
    pub(super) fn visit(
        &mut self,
        sheet: &Sheet,
        columns: &[usize],
        control: &Control,
        mut emit: impl FnMut(usize, &[Cell]) -> Result<()>,
    ) -> Result<usize> {
        self.visit_with_kinds(sheet, columns, control, |row, cells, _| emit(row, cells))
    }

    pub(super) fn visit_with_kinds(
        &mut self,
        sheet: &Sheet,
        columns: &[usize],
        control: &Control,
        mut emit: impl FnMut(usize, &[Cell], &[bool]) -> Result<()>,
    ) -> Result<usize> {
        running(control)?;
        ensure!(self.sheets.contains(&sheet.name), "{INVALID}");
        let mut selected = columns
            .iter()
            .enumerate()
            .map(|(out, &logical)| {
                ensure!(logical < sheet.columns.len(), "{INVALID}");
                Ok((sheet.left + logical as u32, out))
            })
            .collect::<Result<Vec<_>>>()?;
        selected.sort_unstable();
        let mut reader = clean(self.book.worksheet_cells_reader(&sheet.name))?;
        let mut last = None;
        let mut row = None;
        let mut cells = vec![Cell::Other; columns.len()];
        let mut formulas = vec![false; columns.len()];
        let mut next = 0;
        let mut emitted = 0;
        let mut row_bytes = 0;
        let mut row_has_data = false;
        loop {
            running(control)?;
            let Some(cell) = clean(reader.next_cell_with_formula_metadata())? else {
                break;
            };
            coordinate(&mut last, cell.pos)?;
            let (physical, column) = cell.pos;
            if physical <= sheet.header {
                continue;
            }
            if row != Some(physical as usize) {
                if let Some(previous) = row.replace(physical as usize)
                    && row_has_data
                {
                    emit(previous, &cells, &formulas)?;
                    emitted += 1;
                    cells.fill(Cell::Other);
                    formulas.fill(false);
                }
                next = 0;
                row_bytes = 0;
                row_has_data = false;
            }
            row_has_data |= !matches!(cell.value, DataRef::Empty) || cell.formula.is_some();
            while next < selected.len() && selected[next].0 <= column {
                let (wanted, out) = selected[next];
                if wanted == column {
                    let formula = cell.formula.is_some();
                    #[cfg(unix)]
                    let formula = formula
                        || matches!(
                            self.formula_origins.kind(&sheet.name, physical, column),
                            formula_origins::Kind::Cache
                        );
                    let value = projected(&cell.value, formula)?;
                    if let Cell::Text(text) = &value {
                        row_bytes += text.len() as u64;
                        ensure!(row_bytes <= 8 * MIB, "{LIMIT}");
                    }
                    cells[out] = value;
                    formulas[out] = formula;
                }
                next += 1;
            }
        }
        if let Some(previous) = row
            && row_has_data
        {
            running(control)?;
            emit(previous, &cells, &formulas)?;
            emitted += 1;
        }
        Ok(emitted)
    }

    #[cfg(unix)]
    fn record(
        &mut self,
        control: &Control,
        sheet: &Sheet,
        physical_row: u32,
        target: usize,
    ) -> Result<Record> {
        ensure!(
            &sheet.stamp == self.stamp
                && physical_row > sheet.header
                && physical_row < 1_048_576
                && target < sheet.columns.len()
                && self.sheets.contains(&sheet.name),
            "{INVALID}"
        );
        let mut selection = vec![target];
        selection.extend(
            (0..sheet.columns.len())
                .filter(|&i| i != target)
                .take(MAX_PREVIEW_COLUMNS - 1),
        );
        selection.sort_unstable();
        let mut values = vec![Some(CellValue::Null); selection.len()];
        let mut budget = MAX_PREVIEW_BYTES - MAX_CELL_TEXT;
        let mut evidence = None;
        let mut reader = clean(self.book.worksheet_cells_reader(&sheet.name))?;
        let mut last = None;
        let mut headers = BTreeMap::new();
        let mut header_bytes = 0;
        let mut header_found = false;
        while let Some(cell) = {
            running(control)?;
            clean(reader.next_cell_with_formula_metadata())?
        } {
            coordinate(&mut last, cell.pos)?;
            let (row, column) = cell.pos;
            if row <= sheet.header {
                if !matches!(cell.value, DataRef::Empty) {
                    ensure!(row == sheet.header, "{INVALID}");
                    header_found = true;
                    if let Some(name) = header_name(cell.value)? {
                        header_bytes += name.len() as u64;
                        ensure!(header_bytes <= 8 * MIB, "{LIMIT}");
                        headers.insert(column, name);
                    }
                }
                continue;
            }
            if row < physical_row {
                continue;
            }
            if row > physical_row {
                break;
            }
            let Some(logical) = column.checked_sub(sheet.left).map(|pos| pos as usize) else {
                continue;
            };
            let Ok(index) = selection.binary_search(&logical) else {
                // All selected fields precede this cell on the target row.
                if selection.last().is_some_and(|last| logical > *last) {
                    break;
                }
                continue;
            };
            let formula = cell.formula.is_some()
                || matches!(
                    self.formula_origins.kind(&sheet.name, row, column),
                    formula_origins::Kind::Cache
                );
            let projected = match projected(&cell.value, formula) {
                Ok(projected) => projected,
                Err(_) if logical != target => {
                    // Oversized auxiliary text is not part of the proof.
                    values[index] = None;
                    if index + 1 == selection.len() {
                        break;
                    }
                    continue;
                }
                Err(error) => return Err(error),
            };
            if logical == target {
                let witness = digest(&projected, formula).ok_or_else(|| anyhow!(INVALID))?;
                evidence = Some((witness, formula));
            }
            let value = preview_cell(projected, &cell.value);
            values[index] = if let Some(value) = value {
                let bytes = match &value {
                    CellValue::String(text) => text.len(),
                    _ => size_of::<i64>(),
                };
                if logical == target {
                    Some(value)
                } else if bytes <= budget {
                    budget -= bytes;
                    Some(value)
                } else {
                    None
                }
            } else {
                None
            };
            if index + 1 == selection.len() {
                break;
            }
        }

        // A numbered layout's frozen left/width came from the complete
        // search on this exact workbook. Recheck the real header cells and
        // each generated name against those physical coordinates, without
        // scanning lower rows just to rediscover the used range.
        ensure!(header_found, "{INVALID}");
        for (index, expected) in sheet.columns.iter().enumerate() {
            let actual = headers.remove(&(sheet.left + index as u32));
            ensure!(
                actual.as_deref().map_or_else(
                    || *expected == format!("Column{}", index + 1),
                    |name| name == expected,
                ),
                "{INVALID}"
            );
        }
        ensure!(headers.is_empty(), "{INVALID}");
        let (witness, cached_formula) = evidence.ok_or_else(|| anyhow!(INVALID))?;
        let mut table = DataTable::empty();
        let mut row = Vec::new();
        let mut column = None;
        for (index, value) in selection.into_iter().zip(values) {
            let Some(value) = value else { continue };
            if index == target {
                column = Some(row.len());
            }
            let data_type = match value {
                CellValue::Int(_) => "Int64",
                CellValue::Float(_) => "Float64",
                CellValue::Bool(_) => "Boolean",
                _ => "Utf8",
            };
            table.columns.push(ColumnInfo {
                name: sheet.columns[index].clone(),
                data_type: data_type.into(),
            });
            row.push(value);
        }
        let omitted = sheet.columns.len() - row.len();
        table.rows.push(row);
        Ok(Record {
            table,
            column: column.ok_or_else(|| anyhow!(INVALID))?,
            witness,
            omitted,
            cached_formula,
        })
    }
}

#[cfg(unix)]
fn preview_cell(projected: Cell, raw: &DataRef<'_>) -> Option<CellValue> {
    match projected {
        Cell::Text(text) => Some(CellValue::String(text)),
        Cell::Integer(value) => Some(CellValue::Int(value)),
        Cell::Unavailable => None,
        Cell::Other => match raw {
            DataRef::Empty => Some(CellValue::Null),
            DataRef::String(s) if s.is_empty() => Some(CellValue::String(String::new())),
            DataRef::SharedString(s) if s.is_empty() => Some(CellValue::String(String::new())),
            DataRef::Bool(value) => Some(CellValue::Bool(*value)),
            DataRef::Float(value) if value.is_finite() && value.fract() != 0.0 => {
                Some(CellValue::Float(*value))
            }
            _ => None,
        },
    }
}

#[cfg(test)]
#[path = "xlsx_tests.rs"]
mod tests;
