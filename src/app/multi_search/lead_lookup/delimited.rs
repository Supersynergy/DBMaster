use std::{
    cell::Cell,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    rc::Rc,
    time::SystemTime,
};

use anyhow::{Result, bail, ensure};
use dbmaster::formats::compression::{self, Codec};
#[cfg(unix)]
use dbmaster::data::{CellValue, ColumnInfo, DataTable};
#[cfg(unix)]
use sha2::{Digest, Sha256};

use super::Control;

#[path = "../../../formats/delimited_prefix.rs"]
mod delimited_prefix;

#[path = "../../../formats/delimited_text.rs"]
mod delimited_text;
use delimited_text::{TextEncoding, Utf16Reader};


const BUFFER_BYTES: usize = 8 * 1024;
const RECORD_BYTES: usize = 1024 * 1024;
#[cfg(unix)]
const MAX_PREVIEW_BYTES: usize = 256 * 1024;
#[cfg(unix)]
const MAX_PREVIEW_CELL_BYTES: usize = 64 * 1024;
#[cfg(unix)]
const MAX_PREVIEW_COLUMNS: usize = 128;
const CHANGED: &str = "Delimited source changed or is no longer readable.";
const INVALID: &str = "Delimited source contains an invalid or oversized record.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Position {
    // Parser boundaries, not a counted newline or a loaded-row ordinal.
    start: u64,
    end: u64,
}

#[cfg(unix)]
impl Position {
    pub(super) fn decision_locator(self) -> [u8; 16] {
        let mut bytes = [0; 16];
        bytes[..8].copy_from_slice(&self.start.to_le_bytes());
        bytes[8..].copy_from_slice(&self.end.to_le_bytes());
        bytes
    }
}

#[cfg(unix)]
#[derive(Debug)]
pub(super) struct Record {
    pub(super) table: DataTable,
    pub(super) column: usize,
    pub(super) witness: [u8; 32],
    pub(super) omitted: usize,
}

#[cfg(unix)]
pub(super) fn digest(raw: &str) -> [u8; 32] {
    let mut sha = Sha256::new();
    sha.update(b"dbmaster-delimited-cell-v1");
    sha.update(raw.as_bytes());
    sha.finalize().into()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Binding {
    asked: PathBuf,
    canonical: PathBuf,
    version: FileVersion,
    delimiter: u8,
    header_offset: u64,
    headers: Vec<String>,
    codec: Option<Codec>,
    encoding: TextEncoding,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(super) struct FileVersion {
    pub(super) length: u64,
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
    #[cfg(windows)]
    created: SystemTime,
}

impl FileVersion {
    fn new(stat: Metadata) -> io::Result<Self> {
        if !stat.is_file() {
            return Err(io::Error::other("Not a regular file"));
        }
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Ok(Self {
            length: stat.len(),
            modified: stat.modified()?,
            #[cfg(unix)]
            identity: (stat.dev(), stat.ino(), stat.ctime(), stat.ctime_nsec()),
            #[cfg(windows)]
            created: stat.created()?,
        })
    }

    pub(super) fn at(path: &Path) -> io::Result<Self> {
        // The canonical path itself must not have become a symbolic link.
        Self::new(fs::symlink_metadata(path)?)
    }

    pub(super) fn matches_file(&self, file: &File) -> bool {
        file.metadata().and_then(Self::new).as_ref().ok() == Some(self)
    }
}

impl Binding {
    pub(super) fn capture(path: &Path, delimiter: u8, headers: Vec<String>) -> Result<Self> {
        ensure!(
            matches!(delimiter, b',' | b';' | b'\t' | b'|') && !headers.is_empty(),
            "Invalid delimited source configuration."
        );
        let mut binding = Self::bind(path, delimiter, headers)?;
        let control = Control::default();
        let mut file = binding.open_verified()?;
        binding.probe_encoding(&mut file, &control)?;
        let mut transformed = binding.open_text(&file, &control)?;
        let mut text: &mut dyn Read = transformed.as_deref_mut().unwrap_or(&mut file);
        if let Some((declared, offset)) = delimited_prefix::read_prefix(&mut text)? {
            ensure!(declared == delimiter, "Declared delimiter differs from the open tab.");
            binding.header_offset = offset;
        }
        ensure!(binding.version.matches_file(&file) && binding.unchanged(), CHANGED);
        Ok(binding)
    }

    fn bind(path: &Path, delimiter: u8, headers: Vec<String>) -> Result<Self> {
        let asked = std::path::absolute(path).map_err(|_| anyhow::anyhow!(CHANGED))?;
        let canonical = asked.canonicalize().map_err(|_| anyhow::anyhow!(CHANGED))?;
        let version = FileVersion::at(&canonical).map_err(|_| anyhow::anyhow!(CHANGED))?;
        Ok(Self {
            asked,
            canonical,
            version,
            delimiter,
            header_offset: 0,
            headers,
            codec: None,
            encoding: TextEncoding::Utf8,
        })
    }

    #[cfg(test)]
    pub(super) fn detect(path: &Path, tsv: bool, pinned: Option<&Path>) -> Result<Self> {
        Self::detect_codec(path, tsv, pinned, compression::detect_codec(path), &Control::default())
    }

    pub(super) fn detect_codec(path: &Path, tsv: bool, pinned: Option<&Path>, codec: Option<Codec>, control: &Control) -> Result<Self> {
        ensure_running(control)?;
        let mut binding = Self::bind(path, if tsv { b'\t' } else { b',' }, Vec::new())?;
        ensure!(
            pinned.is_none_or(|path| path == binding.canonical()),
            CHANGED
        );
        binding.codec = codec;
        let mut file = binding.open_verified()?;
        binding.probe_encoding(&mut file, control)?;
        let declared = {
            let mut transformed = binding.open_text(&file, control)?;
            let mut text: &mut dyn Read = transformed.as_deref_mut().unwrap_or(&mut file);
            delimited_prefix::read_prefix(&mut text)?
        };
        if let Some((delimiter, offset)) = declared {
            ensure!(!tsv || delimiter == b'\t', "Declared separator is not a tab in this TSV file.");
            binding.delimiter = delimiter;
            binding.header_offset = offset;
        } else if !tsv {
            file.seek(SeekFrom::Start(0))?;
            let mut prefix = Vec::new();
            let mut transformed = binding.open_text(&file, control)?;
            let text: &mut dyn Read = transformed.as_deref_mut().unwrap_or(&mut file);
            text.take(RECORD_BYTES as u64).read_to_end(&mut prefix)?;
            ensure!(
                binding.version.matches_file(&file) && binding.unchanged(),
                CHANGED
            );
            if prefix.len() == RECORD_BYTES
                && let Some(last) = prefix.iter().rposition(|b| *b == b'\n')
            {
                prefix.truncate(last);
            }
            let prefix = String::from_utf8_lossy(&prefix);
            binding.delimiter = dbmaster::formats::csv_reader::detect_delimiter_in(
                prefix.trim_start_matches('\u{feff}'),
            )
            .unwrap_or(b',');
        }
        ensure!(binding.version.matches_file(&file) && binding.unchanged(), CHANGED);
        drop(file);
        let mut reader = binding.open_reader(control)?;
        let header = reader.headers().map_err(|_| anyhow::anyhow!(INVALID))?;
        ensure!(!header.is_empty() && header.len() <= 4096, INVALID);
        binding.headers = header.iter().map(str::to_owned).collect();
        ensure!(reader.position().byte() <= RECORD_BYTES as u64, INVALID);
        ensure!(
            binding.version.matches_file(&reader.get_ref().file) && binding.unchanged(),
            CHANGED
        );
        Ok(binding)
    }

    pub(super) fn headers(&self) -> &[String] {
        &self.headers
    }

    pub(super) fn canonical(&self) -> &Path {
        &self.canonical
    }

    #[cfg(unix)]
    pub(super) fn asked(&self) -> &Path {
        &self.asked
    }

    #[cfg(unix)]
    pub(super) fn matches_configuration<'a>(
        &self,
        delimiter: Option<u8>,
        headers: impl Iterator<Item = &'a str>,
    ) -> bool {
        delimiter.is_none_or(|delimiter| self.delimiter == delimiter)
            && headers.eq(self.headers.iter().map(String::as_str))
    }

    #[cfg(unix)]
    pub(super) fn decision_fingerprint(&self) -> Option<Vec<u8>> {
        if self.encoding != TextEncoding::Utf8 {
            serde_json::to_vec(&(&self.version, self.delimiter, &self.headers, self.header_offset,
                self.codec.map(Codec::label), match self.encoding {
                    TextEncoding::Utf16Le => "utf16-le",
                    TextEncoding::Utf16Be => "utf16-be",
                    TextEncoding::Utf8 => unreachable!(),
                })).ok()
        } else if let Some(codec) = self.codec {
            serde_json::to_vec(&(&self.version, self.delimiter, &self.headers, self.header_offset, codec.label())).ok()
        } else if self.header_offset == 0 {
            serde_json::to_vec(&(&self.version, self.delimiter, &self.headers)).ok()
        } else {
            serde_json::to_vec(&(&self.version, self.delimiter, &self.headers, self.header_offset)).ok()
        }
    }

    #[cfg(unix)]
    pub(super) fn same_version(&self, other: &Self) -> bool {
        self.canonical == other.canonical
            && self.version == other.version
            && self.delimiter == other.delimiter
            && self.header_offset == other.header_offset
            && self.headers == other.headers
            && self.codec == other.codec
            && self.encoding == other.encoding
    }

    pub(super) fn unchanged(&self) -> bool {
        self.asked.canonicalize().as_ref().ok() == Some(&self.canonical)
            && FileVersion::at(&self.canonical).as_ref().ok() == Some(&self.version)
    }

    fn open_verified(&self) -> Result<File> {
        ensure!(self.unchanged(), CHANGED);
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // Do not follow a replacement link or block if a FIFO wins the
            // stat/open race. FD identity is checked before any read.
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let file = options
            .open(&self.canonical)
            .map_err(|_| anyhow::anyhow!(CHANGED))?;
        ensure!(
            self.version.matches_file(&file) && self.unchanged(),
            CHANGED
        );
        Ok(file)
    }

    #[cfg(any(test, not(unix)))]
    pub(super) fn visit(
        &self,
        control: &Control,
        mut visit: impl FnMut(usize, &csv::StringRecord) -> Result<()>,
    ) -> Result<usize> {
        self.visit_with_positions(control, |ordinal, record, _| visit(ordinal, record))
    }

    pub(super) fn visit_with_positions(
        &self,
        control: &Control,
        mut visit: impl FnMut(usize, &csv::StringRecord, Position) -> Result<()>,
    ) -> Result<usize> {
        let mut reader = self.reader_with_header(control)?;

        let mut record = csv::StringRecord::new();
        let mut rows = 0;
        loop {
            ensure_running(control)?;
            let position = self.read_next(&mut reader, &mut record)?;
            ensure_running(control)?;
            let Some(position) = position else { break };
            visit(rows, &record, position)?;
            rows += 1;
        }
        self.check_file(&reader.get_ref().file, control)?;
        Ok(rows)
    }

    fn transforms_bytes(&self) -> bool {
        self.codec.is_some() || self.encoding != TextEncoding::Utf8
    }

    fn probe_encoding(&mut self, file: &mut File, control: &Control) -> Result<()> {
        self.encoding = if let Some(codec) = self.codec {
            TextEncoding::probe(&mut Decoded::open(file, codec, control)?)?
        } else {
            TextEncoding::probe(file)?
        };
        file.seek(SeekFrom::Start(0))?;
        Ok(())
    }

    fn open_text<'a>(&self, file: &File, control: &'a Control) -> Result<Option<Box<dyn Read + 'a>>> {
        let input: Box<dyn Read + 'a> = match self.codec {
            Some(codec) => Box::new(Decoded::open(file, codec, control)?),
            None if self.encoding == TextEncoding::Utf8 => return Ok(None),
            None => Box::new(file.try_clone()?),
        };
        if self.encoding == TextEncoding::Utf8 {
            Ok(Some(input))
        } else {
            Ok(Some(Box::new(Utf16Reader::new(input, self.encoding, move || control.stopped())?)))
        }
    }

    fn read_next(&self, reader: &mut csv::Reader<RecordReader<'_>>, record: &mut csv::StringRecord) -> Result<Option<Position>> {
        let start = reader.position().byte();
        // Keep a bounded record even when the decoder or CSV parser reads ahead.
        reader.get_mut().left = RECORD_BYTES + 1;
        let found = reader.read_record(record).map_err(|error| {
            if self.transforms_bytes() {
                // A csv error can include the source cell. Report only IO errors from the decoder.
                match error.kind() {
                    csv::ErrorKind::Io(error) => anyhow::anyhow!("Delimited source could not be decoded: {error}"),
                    _ => anyhow::anyhow!(INVALID),
                }
            } else {
                anyhow::anyhow!(INVALID)
            }
        })?;
        let position = Position {
            start: self.header_offset + start,
            end: self.header_offset + reader.position().byte(),
        };
        ensure!(position.end - position.start <= RECORD_BYTES as u64, INVALID);
        Ok(found.then_some(position))
    }

    #[cfg(unix)]
    pub(super) fn read_record(
        &self,
        control: &Control,
        position: Position,
        column: &str,
    ) -> Result<Record> {
        let mut matches = self
            .headers
            .iter()
            .enumerate()
            .filter(|(_, header)| *header == column);
        let (target, _) = matches.next().ok_or_else(|| anyhow::anyhow!(INVALID))?;
        ensure!(matches.next().is_none(), INVALID);
        let mut record = csv::StringRecord::new();

        let mut header_reader = self.reader_with_header(control)?;
        let header_end = self.header_offset + header_reader.position().byte();
        let size = position
            .end
            .checked_sub(position.start)
            .filter(|size| *size > 0 && *size <= RECORD_BYTES as u64)
            .ok_or_else(|| anyhow::anyhow!(INVALID))?;
        ensure!(position.start >= header_end, INVALID);
        if self.transforms_bytes() {
            // Positions count decoded UTF-8 bytes, not on-disk bytes. Replay
            // parser boundaries from the verified header without a temp file.
            loop {
                ensure_running(control)?;
                let actual = self.read_next(&mut header_reader, &mut record)?
                    .ok_or_else(|| anyhow::anyhow!(INVALID))?;
                if actual == position {
                    let result = self.preview_record(&record, target)?;
                    self.check_file(&header_reader.get_ref().file, control)?;
                    return Ok(result);
                }
                ensure!(actual.end <= position.start, INVALID);
            }
        }
        ensure!(position.end <= self.version.length, INVALID);
        let mut file = header_reader.into_inner().file;
        self.check_file(&file, control)?;

        // The parser may leave the LF of CRLF for the following call, so
        // either newline byte can be the preceding terminator. At true EOF
        // a final record need not end in a newline at all.
        check_terminator(&mut file, position.start)?;
        if position.end != self.version.length {
            check_terminator(&mut file, position.end)?;
        }
        file.seek(SeekFrom::Start(position.start))
            .map_err(|_| anyhow::anyhow!(INVALID))?;

        let mut reader = csv::ReaderBuilder::new()
            .delimiter(self.delimiter)
            .has_headers(false)
            .buffer_capacity(BUFFER_BYTES)
            .from_reader(RecordReader {
                file,
                decoded: None,
                left: RECORD_BYTES + 1,
                range_left: Some(size),
                delimiter: self.delimiter,
                quote: QuoteState::FieldStart,
                bom_prefix: 3,
                prefix_newline: true,
            });
        let result = reader
            .read_record(&mut record)
            .map_err(|_| anyhow::anyhow!(INVALID));
        self.check_file(&reader.get_ref().file, control)?;
        ensure!(
            result? && reader.position().byte() == size + 1 && record.len() == self.headers.len(),
            INVALID
        );

        let result = self.preview_record(&record, target)?;
        self.check_file(&reader.get_ref().file, control)?;
        Ok(result)
    }

    #[cfg(unix)]
    fn preview_record(&self, record: &csv::StringRecord, target: usize) -> Result<Record> {
        let raw = record.get(target).ok_or_else(|| anyhow::anyhow!(INVALID))?;
        ensure!(raw.len() <= MAX_PREVIEW_CELL_BYTES, INVALID);
        let mut budget = MAX_PREVIEW_BYTES - raw.len();
        let witness = digest(raw);
        let mut table = DataTable::empty();
        let mut row = Vec::new();
        let mut column = None;
        for (index, (name, value)) in self.headers.iter().zip(record).enumerate() {
            if index == target {
                column = Some(row.len());
            } else {
                // Reserve one slot for the matching field, wherever it is
                // in the actual file.
                let spaces = MAX_PREVIEW_COLUMNS - usize::from(column.is_none());
                if row.len() >= spaces
                    || value.len() > MAX_PREVIEW_CELL_BYTES
                    || value.len() > budget
                {
                    continue;
                }
                budget -= value.len();
            }
            table.columns.push(ColumnInfo {
                name: name.clone(),
                data_type: "Utf8".into(),
            });
            row.push(CellValue::String(value.to_owned()));
        }
        let omitted = self.headers.len() - row.len();
        table.rows.push(row);
        Ok(Record {
            table,
            column: column.ok_or_else(|| anyhow::anyhow!(INVALID))?,
            witness,
            omitted,
        })
    }

    fn open_reader<'a>(&self, control: &'a Control) -> Result<csv::Reader<RecordReader<'a>>> {
        let mut file = self.open_verified()?;
        let mut decoded = self.open_text(&file, control)?;
        if self.header_offset > 0 {
            if let Some(decoded) = &mut decoded {
                let mut prefix = [0; 10];
                decoded.read_exact(&mut prefix[..self.header_offset as usize])?;
            } else {
                file.seek(SeekFrom::Start(self.header_offset))?;
            }
        }
        Ok(csv::ReaderBuilder::new()
            .delimiter(self.delimiter)
            .has_headers(true)
            .buffer_capacity(BUFFER_BYTES)
            .from_reader(RecordReader {
                file,
                decoded,
                left: RECORD_BYTES + 1,
                range_left: None,
                delimiter: self.delimiter,
                quote: QuoteState::FieldStart,
                bom_prefix: 0,
                prefix_newline: false,
            }))
    }

    fn reader_with_header<'a>(&self, control: &'a Control) -> Result<csv::Reader<RecordReader<'a>>> {
        ensure_running(control)?;
        let mut reader = self.open_reader(control)?;
        ensure_running(control)?;
        let actual = reader.headers().map_err(|_| anyhow::anyhow!(INVALID))?;
        ensure!(
            actual.iter().eq(self.headers.iter().map(String::as_str)),
            "Delimited source headers do not match."
        );
        ensure!(reader.position().byte() <= RECORD_BYTES as u64, INVALID);
        Ok(reader)
    }

    fn check_file(&self, file: &File, control: &Control) -> Result<()> {
        ensure!(self.version.matches_file(file) && self.unchanged(), CHANGED);
        ensure_running(control)
    }
}

#[cfg(unix)]
fn check_terminator(file: &mut File, after: u64) -> Result<()> {
    let before = after
        .checked_sub(1)
        .ok_or_else(|| anyhow::anyhow!(INVALID))?;
    let mut byte = [0];
    file.seek(SeekFrom::Start(before))
        .and_then(|_| file.read_exact(&mut byte))
        .map_err(|_| anyhow::anyhow!(INVALID))?;
    ensure!(matches!(byte[0], b'\r' | b'\n'), INVALID);
    Ok(())
}

fn ensure_running(control: &Control) -> Result<()> {
    if control.stopped() {
        bail!("Delimited source search stopped.");
    }
    Ok(())
}

// Even a catalogue probe without an interactive cancel action must not
// consume an unbounded run of empty members / skippable frames.
const MAX_INPUT_PER_DECODE: usize = 8 * 1024 * 1024;

struct CompressedInput<'a, R> {
    inner: R,
    control: &'a Control,
    allowance: Rc<Cell<usize>>,
}

impl<R: Read> Read for CompressedInput<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() { return Ok(0); }
        if self.control.stopped() {
            return Err(io::Error::other("Delimited source search stopped"));
        }
        let limit = self.allowance.get();
        if limit == 0 {
            return Err(io::Error::other("Too much compressed data without enough output"));
        }
        let capacity = limit.min(buf.len());
        let n = self.inner.read(&mut buf[..capacity])?;
        self.allowance.set(limit - n);
        Ok(n)
    }
}

struct Decoded<'a> {
    reader: Box<dyn Read + 'a>,
    remaining: u64,
    input_allowance: Rc<Cell<usize>>,
}

impl<'a> Decoded<'a> {
    fn open(verified: &File, codec: Codec, control: &'a Control) -> io::Result<Self> {
        let input_allowance = Rc::new(Cell::new(MAX_INPUT_PER_DECODE));
        let file = CompressedInput { inner: verified.try_clone()?, control, allowance: Rc::clone(&input_allowance) };
        let reader: Box<dyn Read + 'a> = match codec {
            Codec::Gzip => Box::new(flate2::bufread::MultiGzDecoder::new(io::BufReader::new(file))),
            Codec::Zstd => {
                let mut reader = zstd::stream::read::Decoder::new(file)?;
                // Bound the codec's allocation independently of the output cap.
                reader.window_log_max(27)?;
                Box::new(reader)
            }
        };
        Ok(Self { reader, remaining: compression::max_decompressed(), input_allowance })
    }
}

impl Read for Decoded<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        self.input_allowance.set(MAX_INPUT_PER_DECODE);
        if self.remaining == 0 {
            return match self.reader.read(&mut [0])? {
                0 => Ok(0),
                _ => Err(io::Error::other("Decompressed size exceeds the cap (Settings > Performance)")),
            };
        }
        let capacity = usize::try_from(self.remaining).unwrap_or(usize::MAX).min(buf.len());
        let n = self.reader.read(&mut buf[..capacity])?;
        self.remaining -= n as u64;
        Ok(n)
    }
}

struct RecordReader<'a> {
    file: File,
    decoded: Option<Box<dyn Read + 'a>>,
    left: usize,
    range_left: Option<u64>,
    delimiter: u8,
    quote: QuoteState,
    bom_prefix: usize,
    prefix_newline: bool,
}

#[derive(Clone, Copy)]
enum QuoteState {
    FieldStart,
    Unquoted,
    Quoted,
    AfterQuote,
}

impl RecordReader<'_> {
    fn track_quotes(&mut self, mut bytes: &[u8]) {
        use QuoteState::{AfterQuote, FieldStart, Quoted, Unquoted};

        // Skip a leading BOM only in the quote tracker. Handle a split
        // or rejected prefix without losing the first ordinary byte.
        const BOM: &[u8] = b"\xef\xbb\xbf";
        while let Some(&next) = BOM.get(self.bom_prefix) {
            let Some((&byte, rest)) = bytes.split_first() else {
                return;
            };
            if byte == next {
                self.bom_prefix += 1;
                bytes = rest;
            } else {
                if self.bom_prefix != 0 {
                    self.quote = Unquoted;
                }
                self.bom_prefix = BOM.len();
            }
        }

        // Without quotes, an open quoted field stays open. Otherwise just
        // the last byte decides whether the next byte starts a field.
        // Small blocks keep this shortcut useful in mixed quoted records.
        for block in bytes.chunks(128) {
            if !block.contains(&b'"') {
                if !matches!(self.quote, Quoted) {
                    self.quote = match block.last().copied() {
                        Some(last) if last == self.delimiter || matches!(last, b'\r' | b'\n') => {
                            FieldStart
                        }
                        Some(_) => Unquoted,
                        None => self.quote,
                    };
                }
                continue;
            }

            // Match csv's dialect for field boundaries and doubled quotes.
            for &byte in block {
                self.quote = match self.quote {
                    FieldStart if byte == b'"' => Quoted,
                    Quoted if byte == b'"' => AfterQuote,
                    AfterQuote if byte == b'"' => Quoted,
                    Quoted => Quoted,
                    _ if byte == self.delimiter || matches!(byte, b'\r' | b'\n') => FieldStart,
                    _ => Unquoted,
                };
            }
        }
    }
}

impl Read for RecordReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if std::mem::take(&mut self.prefix_newline) {
            // csv strips a BOM from the start of each new reader. Present a
            // skipped empty line first so a literal U+FEFF at the data row's
            // start remains part of its field like it was in the full scan.
            buf[0] = b'\n';
            return Ok(1);
        }
        if self.left == 0 {
            return Err(io::Error::other("Delimited record exceeds read allowance"));
        }
        let capacity = self.left.min(buf.len());
        let capacity = self
            .range_left
            .map_or(capacity, |left| capacity.min(left as usize));
        let read = if let Some(decoded) = &mut self.decoded {
            decoded.read(&mut buf[..capacity])?
        } else {
            self.file.read(&mut buf[..capacity])?
        };
        self.left -= read;
        if let Some(left) = &mut self.range_left {
            *left -= read as u64;
        }
        if read == 0 && matches!(self.quote, QuoteState::Quoted) {
            // csv otherwise accepts EOF as an implicit closing quote and can
            // report a single row after swallowing subsequent physical lines.
            return Err(io::Error::other("Unclosed delimited field"));
        }
        self.track_quotes(&buf[..read]);
        Ok(read)
    }
}

#[cfg(test)]
#[path = "delimited_tests.rs"]
mod tests;
