use crate::data::num_parse::is_zero_padded_integer;
use crate::data::{CellValue, ColumnInfo, DataTable};
use crate::formats::FormatReader;
use anyhow::Result;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
};

#[path = "delimited_prefix.rs"]
mod delimited_prefix;

#[path = "delimited_text.rs"]
mod delimited_text;
use delimited_text::{TextEncoding, Utf16Reader};

pub(super) fn declared_separator(path: &Path) -> Option<u8> {
    let mut input = csv_input(path).ok()?;
    delimited_prefix::read_prefix(&mut input).ok()?.map(|(delimiter, _)| delimiter)
}

pub struct CsvReader;

impl FormatReader for CsvReader {
    fn name(&self) -> &str {
        "CSV"
    }

    fn extensions(&self) -> &[&str] {
        &["csv"]
    }

    fn supports_write(&self) -> bool {
        true
    }

    fn read_file(&self, path: &Path) -> Result<DataTable> {
        let delimiter = detect_delimiter(path).unwrap_or(b',');
        read_delimited(path, delimiter, "CSV")
    }

    fn write_file(&self, path: &Path, table: &DataTable) -> Result<()> {
        write_delimited(path, b',', table)
    }

    fn write_file_with_options(
        &self,
        path: &Path,
        table: &DataTable,
        opts: &crate::formats::write_options::WriteOptions,
    ) -> Result<()> {
        write_delimited_with(path, table, &opts.csv, b',')
    }
}

pub struct TsvReader;

impl FormatReader for TsvReader {
    fn name(&self) -> &str {
        "TSV"
    }

    fn extensions(&self) -> &[&str] {
        &["tsv", "tab"]
    }

    fn supports_write(&self) -> bool {
        true
    }

    fn read_file(&self, path: &Path) -> Result<DataTable> {
        read_delimited(path, b'\t', "TSV")
    }

    fn write_file(&self, path: &Path, table: &DataTable) -> Result<()> {
        write_delimited(path, b'\t', table)
    }

    fn write_file_with_options(
        &self,
        path: &Path,
        table: &DataTable,
        opts: &crate::formats::write_options::WriteOptions,
    ) -> Result<()> {
        write_delimited_with(path, table, &opts.csv, b'\t')
    }
}

/// Auto-detect the delimiter of a CSV file from its first lines. Reads at
/// most 1 MB, so a multi-gigabyte file costs what a small one does.
pub fn detect_delimiter(path: &Path) -> Option<u8> {
    const SNIFF_BYTES: usize = 1 << 20;
    let raw = read_prefix(path, SNIFF_BYTES)?;
    if let Some((delimiter, _)) = delimited_prefix::split_prefix(&raw) {
        return Some(delimiter);
    }
    let mut text = String::from_utf8_lossy(&raw).into_owned();
    // A full buffer most likely cut the last line short, and a short line
    // would break the consistency check below: leave it out.
    let cut = raw.len() == SNIFF_BYTES;
    if cut && let Some(at) = text.rfind('\n') {
        text.truncate(at);
    }
    detect_in(&text, cut)
}

/// The delimiter the first 20 records agree on.
///
/// Per candidate, `C` is its most common non-zero count per record. From
/// the first record holding `C` on, every record must hold `C` or none;
/// records **before** it may hold fewer, which is what a title block above
/// the real header looks like (`Report generated 03.10.2026`). At least two
/// records must hold `C` (a lone title line with a comma is not a table),
/// unless the text is a single line. Among the candidates that pass, the
/// one whose run starts earliest wins: the header is the first structured
/// record, while decimal commas only start in the data below it. Then the
/// larger `C`, then the order `,;|\t`.
///
/// Records are parsed, so a quoted cell holding line breaks (and the
/// delimiter) stays one record. When no candidate passes that way, the
/// count runs per physical line instead: a title line opening a quote it
/// never closes makes the parser swallow everything below it.
pub fn detect_delimiter_in(content: &str) -> Option<u8> {
    detect_in(content, false)
}

/// [`detect_delimiter_in`] for a sample that may have been `cut` short, so
/// its last record can be a quoted cell missing its end.
fn detect_in(content: &str, cut: bool) -> Option<u8> {
    let multiple_lines = content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .nth(1)
        .is_some();
    pick_delimiter(multiple_lines, |d| record_counts(content, d, cut))
        .or_else(|| pick_delimiter(multiple_lines, |d| line_counts(content, d)))
}

/// Delimiters per parsed record, first 20 records.
fn record_counts(content: &str, delim: u8, cut: bool) -> Vec<usize> {
    const RECORDS: usize = 20;
    let mut counts: Vec<usize> = csv::ReaderBuilder::new()
        .delimiter(delim)
        .has_headers(false)
        .flexible(true)
        .from_reader(content.as_bytes())
        .records()
        .map_while(Result::ok)
        .take(RECORDS + 1)
        .map(|r| r.len().saturating_sub(1))
        .collect();
    // The parser reached the end of a cut sample: its last record may be
    // short.
    if cut && counts.len() <= RECORDS {
        counts.pop();
    }
    counts.truncate(RECORDS);
    counts
}

/// Delimiters per physical line, first 20 lines.
fn line_counts(content: &str, delim: u8) -> Vec<usize> {
    content
        .lines()
        .take(20)
        .map(|l| l.matches(delim as char).count())
        .collect()
}

/// The rule of [`detect_delimiter_in`] over counts per record or per line.
fn pick_delimiter(multiple_lines: bool, counts_for: impl Fn(u8) -> Vec<usize>) -> Option<u8> {
    // (first record of the run, count per record, delimiter)
    let mut best: Option<(usize, usize, u8)> = None;
    for &delim in b",;|\t" {
        let counts = counts_for(delim);
        let Some(c) = most_common_nonzero(&counts) else {
            continue;
        };
        let Some(start) = counts.iter().position(|&n| n == c) else {
            continue;
        };
        let consistent = counts[..start].iter().all(|&n| n < c)
            && counts[start..].iter().all(|&n| n == c || n == 0);
        let agreeing = counts.iter().filter(|&&n| n == c).count();
        if !consistent || (agreeing < 2 && multiple_lines) {
            continue;
        }
        let better = match best {
            None => true,
            Some((s, bc, _)) => start < s || (start == s && c > bc),
        };
        if better {
            best = Some((start, c, delim));
        }
    }
    best.map(|(_, _, d)| d)
}

/// The most frequent non-zero value in `counts`; a tie goes to the larger.
fn most_common_nonzero(counts: &[usize]) -> Option<usize> {
    let mut freq: std::collections::BTreeMap<usize, usize> = std::collections::BTreeMap::new();
    for &n in counts.iter().filter(|&&n| n > 0) {
        *freq.entry(n).or_default() += 1;
    }
    freq.into_iter()
        .max_by_key(|&(n, f)| (f, n))
        .map(|(n, _)| n)
}

pub fn infer_cell_value(s: &str) -> CellValue {
    if s.is_empty() {
        return CellValue::Null;
    }
    if s.eq_ignore_ascii_case("true") {
        return CellValue::Bool(true);
    }
    if s.eq_ignore_ascii_case("false") {
        return CellValue::Bool(false);
    }
    if is_zero_padded_integer(s) {
        return CellValue::String(s.to_string());
    }
    if let Ok(i) = s.parse::<i64>() {
        return CellValue::Int(i);
    }
    // A plain decimal keeps every digit: past about 15 a float rounds it, so
    // `12345678901234567890.12` stays the text it was (the column is typed an
    // exact decimal, see `column_type_from_cells`).
    if let Some(number) = crate::data::decimal::number_cell(s) {
        return number;
    }
    if let Ok(f) = s.parse::<f64>() {
        return CellValue::Float(f);
    }
    // Every date and timestamp layout below holds a hyphen; most text does
    // not, and skips ten parse attempts.
    if !s.contains('-') {
        return CellValue::String(s.to_string());
    }
    if chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok() {
        return CellValue::Date(s.to_string());
    }
    if chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").is_ok()
        || chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S").is_ok()
        || chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f").is_ok()
        || chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f").is_ok()
    {
        return CellValue::DateTime(s.to_string());
    }
    // Timezone-aware timestamps (RFC3339, ISO8601 with offset)
    if chrono::DateTime::parse_from_rfc3339(s).is_ok()
        || chrono::DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%z").is_ok()
        || chrono::DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f%z").is_ok()
        || chrono::DateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%z").is_ok()
        || chrono::DateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f%z").is_ok()
    {
        return CellValue::DateTime(s.to_string());
    }
    CellValue::String(s.to_string())
}

/// Options for the repair-aware read path ([`read_delimited_opts`]). All
/// fields default to "do nothing", so the default options reproduce the
/// standard read (modulo decoding the file into memory).
#[derive(Debug, Clone, Default)]
pub struct ReadOptions {
    /// Decode the file with `from_utf8_lossy` (replacing invalid byte
    /// sequences) instead of failing on non-UTF-8 input.
    pub lossy_utf8: bool,
    /// Force a specific delimiter. `None` uses the caller's default.
    pub delimiter: Option<u8>,
    /// Strip a leading UTF-8 BOM and stray control characters (everything
    /// except tab / CR / LF) before parsing.
    pub strip_bom_controls: bool,
    /// Keep every field of ragged rows instead of dropping extras. When set,
    /// the table is widened to the longest record and overflow columns get
    /// synthetic names, so no value is lost; short rows pad with Null.
    pub preserve_ragged: bool,
}

/// A diagnosis of why a delimited file looks malformed, plus the
/// [`ReadOptions`] that would repair it. Produced by [`analyze_delimited`].
#[derive(Debug, Clone)]
pub struct RepairPlan {
    /// Human-readable issues to show the user (ASCII only for egui glyphs).
    pub issues: Vec<String>,
    /// Suggested options that address the detected issues.
    pub options: ReadOptions,
}

// The CSV parser uses logical offsets from the header. Chunk retries must
// translate SEEK_SET back to the physical file even after skipping metadata.
type Utf16File = Utf16Reader<File, fn() -> bool>;

enum CsvInput {
    Raw(File),
    Utf16(Box<Utf16File>),
}

impl Read for CsvInput {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Raw(file) => file.read(buf),
            Self::Utf16(text) => text.read(buf),
        }
    }
}

fn csv_input(path: &Path) -> io::Result<CsvInput> {
    let mut file = File::open(path)?;
    let encoding = TextEncoding::probe(&mut file)?;
    file.rewind()?;
    if encoding == TextEncoding::Utf8 {
        Ok(CsvInput::Raw(file))
    } else {
        Ok(CsvInput::Utf16(Box::new(Utf16Reader::new(file, encoding, (|| false) as fn() -> bool)?)))
    }
}

struct CsvBody {
    input: CsvInput,
    offset: u64,
}

impl CsvBody {
    fn seekable(&self) -> bool {
        matches!(self.input, CsvInput::Raw(_))
    }
}

impl Read for CsvBody {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.input.read(buf)
    }
}

impl Seek for CsvBody {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let start = |n: u64| self.offset.checked_add(n)
            .ok_or_else(|| io::Error::other("CSV seek offset overflow"));
        let physical = match from {
            SeekFrom::Start(n) => SeekFrom::Start(start(n)?),
            from => from,
        };
        let CsvInput::Raw(file) = &mut self.input else {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "Decoded CSV positions are not physical file offsets"));
        };
        file.seek(physical)?.checked_sub(self.offset)
            .ok_or_else(|| io::Error::other("CSV seek before the header"))
    }
}

fn streaming_reader(path: &Path, delimiter: u8) -> Result<csv::Reader<CsvBody>> {
    let mut input = csv_input(path)?;
    let offset = if let Some((declared, bytes)) = delimited_prefix::read_prefix(&mut input)? {
        anyhow::ensure!(declared == delimiter, "Declared delimiter differs from the selected delimiter.");
        bytes
    } else {
        0
    };
    match &mut input {
        CsvInput::Raw(file) => { file.seek(SeekFrom::Start(offset))?; }
        CsvInput::Utf16(_) => {
            input = csv_input(path)?;
            let mut prefix = [0; 10];
            input.read_exact(&mut prefix[..offset as usize])?;
        }
    }
    Ok(csv::ReaderBuilder::new().delimiter(delimiter).has_headers(true)
        .flexible(true).from_reader(CsvBody { input, offset }))
}

fn read_delimited(path: &Path, delimiter: u8, format_name: &str) -> Result<DataTable> {
    build_table_from_reader(streaming_reader(path, delimiter)?, path, format_name, false)
}

/// Strip a leading UTF-8 BOM and any control characters other than the
/// whitespace that delimited text legitimately uses (tab, CR, LF).
fn strip_bom_and_controls(s: &str) -> String {
    let s = s.strip_prefix('\u{feff}').unwrap_or(s);
    s.chars()
        .filter(|&c| !c.is_control() || c == '\t' || c == '\n' || c == '\r')
        .collect()
}

/// Repair-aware delimited read. Reads the whole file into memory (so it can
/// re-decode / clean it), applies `opts`, and parses. Used only by the
/// opt-in malformed-file repair flow - the normal path stays on the streaming
/// [`read_delimited`] so large healthy files don't balloon memory.
pub fn read_delimited_opts(
    path: &Path,
    default_delimiter: u8,
    format_name: &str,
    opts: &ReadOptions,
) -> Result<DataTable> {
    let mut raw = Vec::new();
    csv_input(path)?.read_to_end(&mut raw)?;
    let declared = delimited_prefix::split_prefix(&raw);
    if let Some((_, offset)) = declared {
        raw.drain(..offset as usize);
    }
    let mut content = if opts.lossy_utf8 {
        String::from_utf8_lossy(&raw).into_owned()
    } else {
        String::from_utf8(raw).map_err(|e| anyhow::anyhow!("invalid UTF-8: {e}"))?
    };
    if opts.strip_bom_controls {
        content = strip_bom_and_controls(&content);
    }
    let delimiter = opts.delimiter.or(declared.map(|(delimiter, _)| delimiter))
        .unwrap_or(default_delimiter);
    let rdr = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .has_headers(true)
        .flexible(true)
        .from_reader(content.as_bytes());
    build_table_from_reader(rdr, path, format_name, opts.preserve_ragged)
}

/// How many records the width check looks at.
const BODY_SAMPLE: usize = 50;

/// The table width: the header's, unless most sampled records have more
/// fields (a title line sat where the header should be); then the most
/// common record width. A few long rows keep the header width, as before.
fn body_width(header: usize, record_lens: &[usize]) -> usize {
    let wider = record_lens.iter().filter(|&&n| n > header).count();
    if wider * 2 > record_lens.len() {
        header.max(most_common_nonzero(record_lens).unwrap_or(0))
    } else {
        header
    }
}

fn record_to_row(
    record: &csv::StringRecord,
    width: usize,
    notes: &mut NumberNotes,
) -> Vec<CellValue> {
    (0..width)
        .map(|i| field_cell(record.get(i), i, notes))
        .collect()
}

/// What the text of each column's numbers said that their cells cannot: an
/// exponent (`1.5e3`, scientific data, the column stays a float).
#[derive(Default)]
struct NumberNotes {
    exponent: Vec<bool>,
}

impl NumberNotes {
    fn note(&mut self, col: usize, text: &str) {
        if self.exponent.len() <= col {
            self.exponent.resize(col + 1, false);
        }
        if text.bytes().any(|b| b | 0x20 == b'e') {
            self.exponent[col] = true;
        }
    }

    /// The column's type as the cells gave it, corrected by the text.
    fn settle(&self, col: usize, data_type: String) -> String {
        if crate::data::decimal::decimal_parts(&data_type).is_some()
            && self.exponent.get(col) == Some(&true)
        {
            return "Float64".to_string();
        }
        data_type
    }
}

/// One field's cell, its number noted in `notes`.
fn field_cell(field: Option<&str>, col: usize, notes: &mut NumberNotes) -> CellValue {
    let Some(text) = field else {
        return CellValue::Null;
    };
    let cell = infer_cell_value(text);
    let number = match &cell {
        CellValue::Float(_) => true,
        CellValue::String(s) => {
            !is_zero_padded_integer(s) && crate::data::decimal::Exact::parse(s).is_some()
        }
        _ => false,
    };
    if number {
        notes.note(col, text);
    }
    cell
}

/// Build a [`DataTable`] from any CSV reader. Shared by the streaming
/// ([`read_delimited`]) and repair ([`read_delimited_opts`]) paths so the
/// header / row / type-refinement logic lives in one place.
fn build_table_from_reader<R: std::io::Read>(
    mut rdr: csv::Reader<R>,
    path: &Path,
    format_name: &str,
    preserve_ragged: bool,
) -> Result<DataTable> {
    let headers: Vec<String> = rdr.headers()?.iter().map(|h| h.to_string()).collect();
    let header_count = headers.len();
    let max_rows = super::initial_load_rows();

    let mut rows: Vec<Vec<CellValue>> = Vec::new();
    let mut notes = NumberNotes::default();
    let mut truncated = false;
    // Column count: normally the header width. When preserving ragged rows we
    // first learn the widest record so overflow fields keep their own columns
    // instead of being dropped. Only the repair path sets `preserve_ragged`,
    // so the common streaming path keeps its row-by-row, lower-memory shape.
    let col_count = if preserve_ragged {
        let mut records: Vec<csv::StringRecord> = Vec::new();
        for result in rdr.records() {
            if records.len() >= max_rows {
                truncated = true;
                break;
            }
            records.push(result?);
        }
        let col_count = records
            .iter()
            .map(|r| r.len())
            .max()
            .unwrap_or(header_count)
            .max(header_count);
        for record in &records {
            let mut row: Vec<CellValue> = (0..col_count)
                .map(|i| field_cell(record.get(i), i, &mut notes))
                .collect();
            row.resize(col_count, CellValue::Null);
            rows.push(row);
        }
        col_count
    } else {
        // Peek at the first records: a title line above the real header
        // makes the header narrower than the data, and sizing rows to it
        // would cut every later field off.
        let mut records = rdr.records();
        let mut head: Vec<csv::StringRecord> = Vec::new();
        for result in records.by_ref().take(BODY_SAMPLE) {
            head.push(result?);
        }
        let lens: Vec<usize> = head.iter().map(|r| r.len()).collect();
        let width = body_width(header_count, &lens);
        for record in &head {
            if rows.len() >= max_rows {
                truncated = true;
                break;
            }
            rows.push(record_to_row(record, width, &mut notes));
        }
        if !truncated {
            for result in records {
                if rows.len() >= max_rows {
                    truncated = true;
                    break;
                }
                rows.push(record_to_row(&result?, width, &mut notes));
            }
        }
        width
    };

    // Build columns, adding synthetic names for any overflow beyond the header.
    let mut columns: Vec<ColumnInfo> = headers
        .iter()
        .map(|h| ColumnInfo {
            name: h.clone(),
            data_type: "Utf8".to_string(),
        })
        .collect();
    while columns.len() < col_count {
        let name = overflow_column_name(&columns, columns.len());
        columns.push(ColumnInfo {
            name,
            data_type: "Utf8".to_string(),
        });
    }
    // Overflow columns empty in every row are a trailing delimiter on each
    // data line (`1;2;3;`), not data: drop them so such files read as before.
    while columns.len() > header_count
        && rows
            .iter()
            .all(|r| matches!(r.last(), None | Some(CellValue::Null)))
    {
        columns.pop();
        for row in &mut rows {
            row.pop();
        }
    }

    // If truncated, signal that more rows are available without reading the rest
    let total_rows = if truncated {
        Some(usize::MAX) // sentinel: unknown total, more rows available
    } else {
        None
    };

    // Refine column types based on actual data
    let mut refined_columns = columns;
    for (col_idx, col) in refined_columns.iter_mut().enumerate() {
        col.data_type = notes.settle(
            col_idx,
            crate::data::column_type_from_cells(rows.iter().filter_map(|r| r.get(col_idx))),
        );
    }

    Ok(DataTable {
        columns: refined_columns,
        rows,
        source_path: Some(path.to_string_lossy().to_string()),
        format_name: Some(format_name.to_string()),
        total_rows,
        ..DataTable::empty()
    })
}

/// Inspect a delimited file for signs of malformation and, if any are found,
/// return a [`RepairPlan`] describing the issues and the [`ReadOptions`] that
/// would fix them. Returns `None` when the file looks healthy.
///
/// `default_delimiter` is the delimiter the normal reader would use (for CSV
/// that is the auto-detected one, for TSV it is the tab). Only a bounded
/// prefix is sampled so the check stays cheap even on large files.
pub fn analyze_delimited(path: &Path, default_delimiter: u8) -> Option<RepairPlan> {
    const SAMPLE_BYTES: usize = 256 * 1024;

    let raw = read_prefix(path, SAMPLE_BYTES)?;
    if raw.is_empty() {
        return None;
    }

    let mut issues: Vec<String> = Vec::new();
    let mut options = ReadOptions {
        delimiter: Some(default_delimiter),
        ..Default::default()
    };

    // Encoding: flag only a *genuine* invalid byte sequence, not a multi-byte
    // codepoint clipped by the sample boundary (error_len() is None for the
    // truncated-at-end case).
    let valid_prefix: &str = match std::str::from_utf8(&raw) {
        Ok(s) => s,
        Err(e) => {
            if e.error_len().is_some() {
                issues.push("Invalid character encoding (not valid UTF-8)".to_string());
                options.lossy_utf8 = true;
            }
            std::str::from_utf8(&raw[..e.valid_up_to()]).unwrap_or("")
        }
    };

    // A leading UTF-8 byte order mark is NOT a defect: spreadsheet programs
    // want it, Octa itself writes it on request, and the reader drops it from
    // the first header. Flagging it had every such file, Octa's own output
    // included, ask for a repair on every open.

    // Stray control characters (anything other than tab / CR / LF).
    if valid_prefix
        .chars()
        .any(|c| c.is_control() && c != '\t' && c != '\n' && c != '\r')
    {
        issues.push("Stray control characters".to_string());
        options.strip_bom_controls = true;
    }

    // Delimiter mismatch: a different, consistent delimiter fits better than
    // the one the reader would use (mainly relevant to TSV).
    if let Some(detected) = detect_delimiter(path)
        && detected != default_delimiter
    {
        issues.push(format!(
            "Delimiter looks like '{}', not '{}'",
            describe_delim(detected),
            describe_delim(default_delimiter)
        ));
        options.delimiter = Some(detected);
    }

    // Ragged rows: record field counts disagree with the header under the
    // chosen delimiter.
    let delim = options.delimiter.unwrap_or(default_delimiter);
    let offset = delimited_prefix::split_prefix(valid_prefix.as_bytes())
        .map_or(0, |(_, offset)| offset as usize);
    let body = &valid_prefix.as_bytes()[offset..];
    let mut rdr = csv::ReaderBuilder::new()
        .delimiter(delim)
        .has_headers(true)
        .flexible(true)
        .from_reader(body);
    let header_len = rdr.headers().map(|h| h.len()).unwrap_or(0);
    if header_len > 0 {
        let mut line = 1 + u64::from(offset > 0);
        let mut cursor = 0;
        let mut previous_cr = false;
        let ragged: Vec<u64> = rdr.records().take(200)
            .filter_map(|record| record.ok())
            .filter(|r| r.len() != header_len)
            .filter_map(|r| {
                let start = usize::try_from(r.position()?.byte()).ok()?;
                // The parser can leave an LF of CRLF for the following
                // record. Skip that and any blank physical lines before it.
                let next = start + body.get(start..)?.iter()
                    .take_while(|byte| matches!(byte, b'\r' | b'\n')).count();
                for &byte in body.get(cursor..next)? {
                    line += u64::from(byte == b'\r' || (byte == b'\n' && !previous_cr));
                    previous_cr = byte == b'\r';
                }
                cursor = next;
                Some(line)
            }).collect();
        if !ragged.is_empty() {
            issues.push(ragged_issue(header_len, &ragged));
            // Repair by widening the table so extra fields keep their own
            // columns rather than being silently dropped.
            options.preserve_ragged = true;
        }
    }

    if issues.is_empty() {
        None
    } else {
        Some(RepairPlan { issues, options })
    }
}

/// The ragged-rows issue with the lines to look at, so the user can find
/// them in the file: the expected field count, up to five line numbers
/// (1-based, as an editor counts them) and how many more there are.
fn ragged_issue(expected: usize, lines: &[u64]) -> String {
    const SHOWN: usize = 5;
    let listed: Vec<String> = lines.iter().take(SHOWN).map(u64::to_string).collect();
    let more = lines.len().saturating_sub(SHOWN);
    let tail = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    format!(
        "Rows have inconsistent column counts (expected {expected} fields): line {}{tail}",
        listed.join(", ")
    )
}

/// Read up to `max` bytes from the start of a file (best effort).
fn read_prefix(path: &Path, max: usize) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    csv_input(path).ok()?.take(max as u64).read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// Pick a name for an overflow column at `idx` (0-based) that does not collide
/// with any already-present column. Base name is 1-based ("column_4" for the
/// fourth column); a numeric suffix is appended on collision.
fn overflow_column_name(existing: &[ColumnInfo], idx: usize) -> String {
    let taken = |name: &str| existing.iter().any(|c| c.name == name);
    crate::data::unique_name(&format!("column_{}", idx + 1), taken)
}

/// Human label for a delimiter byte (ASCII only).
fn describe_delim(d: u8) -> String {
    match d {
        b'\t' => "tab".to_string(),
        b' ' => "space".to_string(),
        other => (other as char).to_string(),
    }
}

/// Load a chunk of CSV/TSV rows in the background.
/// Skips `skip_rows` data records, then reads up to `max_rows` records.
/// Pushes rows into `buffer` in batches. Sets `done` to true when finished.
/// Which slice of the file a chunk load should read.
///
/// Three bare `usize`s in a row is the shape where a call site can transpose
/// two and still compile: `skip_rows` and `max_rows` swapped would silently
/// read the wrong window of the file, and `num_cols` in the wrong slot would
/// reshape every row. Naming them at the call site is the point.
pub struct ChunkSpec {
    pub skip_rows: usize,
    pub max_rows: usize,
    pub num_cols: usize,
}

/// Where a background chunk load reports to. Always created and moved
/// together, so it travels as one argument.
pub struct ChunkSink {
    pub buffer: std::sync::Arc<std::sync::Mutex<Vec<Vec<CellValue>>>>,
    pub done: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub exhausted: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Where the last chunk stopped: records read, and the byte position of
    /// the next one. A chunk starting at that record count seeks there
    /// instead of parsing the file from the start again, which made every
    /// chunk slower than the one before. Kept per tab, across chunks.
    pub resume: ChunkResume,
}

/// See [`ChunkSink::resume`].
pub type ChunkResume = std::sync::Arc<std::sync::Mutex<Option<(usize, csv::Position)>>>;

pub fn load_csv_rows_chunk(
    path: &Path,
    delimiter: u8,
    spec: ChunkSpec,
    sink: ChunkSink,
) -> Result<()> {
    let ChunkSpec {
        skip_rows,
        max_rows,
        num_cols,
    } = spec;
    let ChunkSink {
        buffer,
        done,
        exhausted,
        resume,
    } = sink;
    let mut rdr = streaming_reader(path, delimiter)?;

    let mut record = csv::StringRecord::new();
    let seekable = rdr.get_ref().seekable();
    let resume_at = resume
        .lock()
        .ok()
        .and_then(|r| r.clone())
        .filter(|(records, _)| seekable && skip_rows > 0 && *records == skip_rows);
    if let Some((_, position)) = resume_at {
        rdr.seek(position)?;
    } else {
        // A reused record, so skipping allocates nothing per row.
        for _ in 0..skip_rows {
            if !rdr.read_record(&mut record)? {
                break;
            }
        }
    }

    let flush_threshold = 50_000;
    let mut batch_buf = Vec::with_capacity(flush_threshold);
    let mut loaded = 0usize;

    // The limit is checked before reading, so the position after the loop is
    // the start of the first record this chunk did not take.
    while loaded < max_rows && rdr.read_record(&mut record)? {
        let mut row: Vec<CellValue> = (0..num_cols)
            .map(|i| {
                record
                    .get(i)
                    .map(infer_cell_value)
                    .unwrap_or(CellValue::Null)
            })
            .collect();
        row.resize(num_cols, CellValue::Null);
        batch_buf.push(row);
        loaded += 1;

        if batch_buf.len() >= flush_threshold {
            if let Ok(mut buf) = buffer.lock() {
                buf.append(&mut batch_buf);
            }
            batch_buf = Vec::with_capacity(flush_threshold);
        }
    }

    // Flush remaining
    if !batch_buf.is_empty()
        && let Ok(mut buf) = buffer.lock()
    {
        buf.append(&mut batch_buf);
    }

    if let Ok(mut r) = resume.lock() {
        *r = seekable.then(|| (skip_rows + loaded, rdr.position().clone()));
    }
    if loaded < max_rows {
        exhausted.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

pub fn write_delimited(path: &Path, delimiter: u8, table: &DataTable) -> Result<()> {
    let opts = crate::formats::write_options::CsvOptions {
        delimiter,
        ..Default::default()
    };
    write_delimited_with(path, table, &opts, delimiter)
}

/// Options-aware delimited writer. `write_delimited` delegates here with the
/// defaults, so the two cannot drift.
///
/// `format_delimiter` is the separator the format itself implies (a tab for
/// TSV, the tab's own delimiter for CSV). It wins in two cases: whenever
/// `opts.delimiter` is still the default comma, and *always* for a TSV, whose
/// definition is the tab. Without that second rule a saved delimiter of `;`
/// wrote semicolons into a file named `.tsv`, which no TSV reader will parse
/// as the user intended. Someone wanting `;` wants a `.csv`.
pub fn write_delimited_with(
    path: &Path,
    table: &DataTable,
    opts: &crate::formats::write_options::CsvOptions,
    format_delimiter: u8,
) -> Result<()> {
    // Through a sibling temp + rename: a half-written CSV must not replace the
    // user's file (see `formats::write_atomically`).
    crate::formats::write_slices(
        path,
        &crate::formats::SliceFormat::Delimited {
            opts: opts.clone(),
            delimiter: format_delimiter,
        },
        &table.columns,
        [Ok(table)],
    )
}

// Keep the existing destination's encoding when rewriting it. A new
// destination still uses the configured UTF-8 output and optional BOM.
enum CsvOutput {
    Utf8(File),
    Utf16 { file: File, little_endian: bool, pending: Vec<u8> },
}

impl CsvOutput {
    fn open(path: &Path, original: &Path) -> io::Result<(Self, bool)> {
        let encoding = match File::open(original) {
            Ok(mut file) => TextEncoding::probe(&mut file)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => TextEncoding::Utf8,
            Err(error) => return Err(error),
        };
        let mut file = File::create(path)?;
        if encoding == TextEncoding::Utf8 {
            return Ok((Self::Utf8(file), false));
        }
        let little_endian = encoding == TextEncoding::Utf16Le;
        file.write_all(if little_endian { &[0xff, 0xfe] } else { &[0xfe, 0xff] })?;
        Ok((Self::Utf16 { file, little_endian, pending: Vec::new() }, true))
    }
}

impl Write for CsvOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let Self::Utf16 { file, little_endian, pending } = self else {
            let Self::Utf8(file) = self else { unreachable!() };
            return file.write(bytes);
        };
        if bytes.is_empty() { return Ok(0); }
        let n = bytes.len().min(8192);
        let mut input = std::mem::take(pending);
        input.extend_from_slice(&bytes[..n]);
        let valid = match std::str::from_utf8(&input) {
            Ok(_) => input.len(),
            Err(error) if error.error_len().is_none() => error.valid_up_to(),
            Err(error) => return Err(io::Error::new(io::ErrorKind::InvalidData, error)),
        };
        let text = std::str::from_utf8(&input[..valid])
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let mut encoded = Vec::with_capacity(text.len() * 2);
        for unit in text.encode_utf16() {
            encoded.extend_from_slice(&if *little_endian { unit.to_le_bytes() } else { unit.to_be_bytes() });
        }
        file.write_all(&encoded)?;
        input.drain(..valid);
        *pending = input;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Utf8(file) => file.flush(),
            Self::Utf16 { file, pending, .. } if pending.is_empty() => file.flush(),
            Self::Utf16 { .. } => Err(io::Error::new(io::ErrorKind::InvalidData, "Incomplete UTF-8 while writing UTF-16")),
        }
    }
}

/// The delimited half of [`write_slices`](crate::formats::write_slices): the
/// header, then the rows of each slice, straight into `path` (the caller owns
/// the temp and the rename).
pub(crate) fn write_delimited_slices<T: std::borrow::Borrow<DataTable>>(
    path: &Path,
    original: &Path,
    columns: &[ColumnInfo],
    slices: impl IntoIterator<Item = Result<T>>,
    opts: &crate::formats::write_options::CsvOptions,
    format_delimiter: u8,
) -> Result<()> {
    let delimiter = if format_delimiter == b'\t' || opts.delimiter == b',' {
        format_delimiter
    } else {
        opts.delimiter
    };
    let (output, has_utf16_bom) = CsvOutput::open(path, original)?;
    let opts = crate::formats::write_options::CsvOptions { bom: opts.bom && !has_utf16_bom, ..opts.clone() };
    let mut wtr = delimited_writer(output, &opts, delimiter)?;
    if opts.write_header {
        write_delimited_header(&mut wtr, columns)?;
    }
    for slice in slices {
        write_delimited_rows(&mut wtr, slice?.borrow(), opts.decimal_comma)?;
    }
    wtr.flush()?;
    Ok(())
}

/// The header and the first `rows` rows of `table` as `opts` would write them,
/// for the Save As dialog's preview. The byte order mark is left out: it is
/// invisible anyway.
pub fn preview_delimited(
    table: &DataTable,
    opts: &crate::formats::write_options::CsvOptions,
    rows: usize,
) -> String {
    let head = table.clone_with_rows(&(0..rows.min(table.row_count())).collect::<Vec<_>>());
    let opts = crate::formats::write_options::CsvOptions {
        bom: false,
        ..opts.clone()
    };
    let mut out = Vec::new();
    let written = (|| -> Result<()> {
        let mut wtr = delimited_writer(&mut out, &opts, opts.delimiter)?;
        if opts.write_header {
            write_delimited_header(&mut wtr, &head.columns)?;
        }
        write_delimited_rows(&mut wtr, &head, opts.decimal_comma)?;
        wtr.flush()?;
        Ok(())
    })();
    match written {
        Ok(()) => String::from_utf8_lossy(&out).into_owned(),
        Err(e) => format!("{e:#}"),
    }
}

/// A CSV writer over `out` with `opts` applied and, when `opts.bom` asks for
/// it, the UTF-8 byte order mark already written. Shared with the streaming
/// database export, which writes one batch at a time into the same writer.
pub(crate) fn delimited_writer<W: std::io::Write>(
    mut out: W,
    opts: &crate::formats::write_options::CsvOptions,
    delimiter: u8,
) -> Result<csv::Writer<W>> {
    use crate::formats::write_options::QuoteStyle;

    if opts.bom {
        out.write_all(b"\xEF\xBB\xBF")?;
    }
    Ok(csv::WriterBuilder::new()
        .delimiter(delimiter)
        .quote_style(match opts.quote_style {
            QuoteStyle::Necessary => csv::QuoteStyle::Necessary,
            QuoteStyle::Always => csv::QuoteStyle::Always,
            QuoteStyle::Never => csv::QuoteStyle::Never,
        })
        .terminator(if opts.crlf {
            csv::Terminator::CRLF
        } else {
            csv::Terminator::Any(b'\n')
        })
        .from_writer(out))
}

/// The header row: one field per column name.
pub(crate) fn write_delimited_header<W: std::io::Write>(
    wtr: &mut csv::Writer<W>,
    columns: &[ColumnInfo],
) -> Result<()> {
    wtr.write_record(columns.iter().map(|c| c.name.as_str()))?;
    Ok(())
}

/// Every row of `table`, in order.
pub(crate) fn write_delimited_rows<W: std::io::Write>(
    wtr: &mut csv::Writer<W>,
    table: &DataTable,
    decimal_comma: bool,
) -> Result<()> {
    let decimal: Vec<bool> = table
        .columns
        .iter()
        .map(|c| crate::data::decimal::decimal_parts(&c.data_type).is_some())
        .collect();
    for row_idx in 0..table.row_count() {
        let record: Vec<String> = (0..table.col_count())
            .map(|col_idx| {
                table
                    .get(row_idx, col_idx)
                    .map(|v| cell_text(v, decimal[col_idx], decimal_comma))
                    .unwrap_or_default()
            })
            .collect();
        wtr.write_record(&record)?;
    }
    Ok(())
}

/// One cell as CSV text. With `decimal_comma` a decimal number is written with
/// a comma (`1234,56`), the way a German or French spreadsheet program reads
/// it. Only real numbers change: a float, or the digits of a decimal column
/// (a number with more digits than a float holds). Text that merely looks like
/// a number is the user's own text and is written exactly as it is.
fn cell_text(cell: &CellValue, decimal_column: bool, decimal_comma: bool) -> String {
    match cell {
        CellValue::Float(_) if decimal_comma => cell.to_string().replacen('.', ",", 1),
        CellValue::String(s)
            if decimal_comma
                && decimal_column
                && crate::data::decimal::Exact::parse(s).is_some() =>
        {
            s.replacen('.', ",", 1)
        }
        _ => cell.to_string(),
    }
}
