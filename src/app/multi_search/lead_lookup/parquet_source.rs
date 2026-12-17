use super::Control;
use anyhow::{Result, anyhow, ensure};
use arrow::array::*;
use arrow::datatypes::*;
use dbmaster::data::{CellValue, ColumnInfo, DataTable};
use parquet::DecodeResult;
use parquet::arrow::ProjectionMask;
use parquet::arrow::arrow_reader::{ArrowReaderMetadata, ArrowReaderOptions};
use parquet::arrow::push_decoder::ParquetPushDecoderBuilder;
use parquet::basic::{Encoding, Type as PhysicalType};
use parquet::column::page::{Page as DecodedPage, PageReader};
use parquet::file::metadata::{ColumnChunkMetaData, ParquetMetaDataReader};
use parquet::file::reader::ChunkReader;
use parquet::file::serialized_reader::SerializedPageReader;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{File, Metadata, OpenOptions, symlink_metadata};
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

const INVALID: &str = "Parquet-Quelle konnte nicht sicher gelesen werden";
const LIMIT: &str = "Parquet-Quelle überschreitet eine sichere Lesegrenze";
const CHANGED: &str = "Parquet-Quelle wurde ersetzt oder verändert";
const CANCELLED: &str = "Parquet-Suche abgebrochen";
const EXTERNAL: &str = "Parquet-Quelle enthält externe Spaltendateien";
const MIB: usize = 1024 * 1024;
const MAX_FOOTER: usize = 16 * MIB;
const MAX_CHUNK: usize = 64 * MIB;
const MAX_PAGE: usize = 16 * MIB;
const MAX_HEADER: usize = 64 * 1024;
const MAX_GROUP_BYTES: usize = 128 * MIB;
const MAX_DELTA_BATCH_BYTES: usize = 64 * MIB;
const MAX_GROUP_ROWS: usize = 1_048_576;
const MAX_ROWS: usize = 100_000_000;
const MAX_GROUPS: usize = 32_767;
const MAX_COLUMNS: usize = 4096;
const MAX_SELECTED: usize = 64;
const BATCH_ROWS: usize = 4096;
const MAX_PREVIEW_BYTES: usize = MIB;
const MAX_PREVIEW_CELL_BYTES: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Position {
    pub(super) group: usize,
    pub(super) offset: usize,
}

#[derive(Debug)]
pub(super) struct Record {
    pub(super) table: DataTable,
    pub(super) column: usize,
    pub(super) witness: [u8; 32],
    pub(super) omitted: usize,
}

pub(super) fn candidate(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["parquet", "pq", "parq"]
                .iter()
                .any(|e| ext.eq_ignore_ascii_case(e))
        })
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Binding {
    asked: PathBuf,
    canonical: PathBuf,
    stamp: Stamp,
    asked_stamp: Stamp,
}

impl Binding {
    pub(super) fn capture(path: &Path) -> Result<Self> {
        let asked = std::path::absolute(path).map_err(|_| anyhow!(INVALID))?;
        let canonical = clean(asked.canonicalize())?;
        let stamp = Stamp::new(clean(symlink_metadata(&canonical))?)?;
        let binding = Self {
            asked_stamp: Stamp::path_entry(clean(symlink_metadata(&asked))?)?,
            asked,
            canonical,
            stamp,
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

    pub(super) fn same_version(&self, other: &Self) -> bool {
        cfg!(unix) && self.canonical == other.canonical && self.stamp == other.stamp
    }

    pub(super) fn read_record(
        &self,
        control: &Control,
        position: Position,
        column: &str,
    ) -> Result<Record> {
        ensure!(cfg!(unix), "{INVALID}");
        self.read(control, |reader| reader.record(control, position, column))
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

    fn check(&self, file: &File, control: &Control) -> Result<()> {
        running(control)?;
        ensure!(
            file.metadata()
                .ok()
                .and_then(|meta| Stamp::new(meta).ok())
                .as_ref()
                == Some(&self.stamp)
                && self.unchanged(),
            "{CHANGED}"
        );
        Ok(())
    }

    pub(super) fn read<T>(
        &self,
        control: &Control,
        use_file: impl FnOnce(&mut Reader<'_>) -> Result<T>,
    ) -> Result<T> {
        running(control)?;
        ensure!(self.unchanged(), "{CHANGED}");
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
        }
        let file = clean(options.open(self.canonical()))?;
        self.check(&file, control)?;
        let result = (|| {
            let end = self.stamp.len;
            ensure!(end >= 13, "{INVALID}");
            ensure!(read_range(&file, 0..4, control)? == b"PAR1", "{INVALID}");
            let tail = read_range(&file, end - 8..end, control)?;
            ensure!(&tail[4..] == b"PAR1", "{INVALID}");
            let len = u32::from_le_bytes(clean(tail[..4].try_into())?) as usize;
            ensure!(len <= MAX_FOOTER, "{LIMIT}");
            let footer = (end - 8)
                .checked_sub(len as u64)
                .filter(|&start| start >= 4 && len != 0)
                .ok_or_else(|| anyhow!(INVALID))?;
            let bytes = read_range(&file, footer..end - 8, control)?;
            validate_footer(&bytes)?;
            let meta = clean(ParquetMetaDataReader::decode_metadata(&bytes))?;
            ensure!(meta.num_row_groups() <= MAX_GROUPS, "{LIMIT}");
            let physical = meta.file_metadata().schema_descr();
            ensure!(physical.num_columns() <= MAX_COLUMNS, "{LIMIT}");
            let total = clean(usize::try_from(meta.file_metadata().num_rows()))?;
            ensure!(total <= MAX_ROWS, "{LIMIT}");
            let mut rows = 0usize;
            for group in meta.row_groups() {
                running(control)?;
                let count = clean(usize::try_from(group.num_rows()))?;
                ensure!(count <= MAX_GROUP_ROWS, "{LIMIT}");
                rows += count;
                ensure!(rows <= total, "{INVALID}");
                for column in group.columns() {
                    ensure!(column.file_path().is_none(), "{EXTERNAL}");
                    // Validate file containment even for unprojected columns.
                    chunk_range(column, footer)?;
                }
            }
            ensure!(rows == total, "{INVALID}");
            let arrow = clean(ArrowReaderMetadata::try_new(
                Arc::new(meta),
                Default::default(),
            ))?;
            let (columns, leaves) = visible(&arrow)?;
            let arrow = prefer_views(arrow)?;
            self.check(&file, control)?;
            use_file(&mut Reader {
                file: &file,
                binding: self,
                bound_control: control,
                arrow,
                columns,
                leaves,
                rows,
                footer,
            })
        })();
        self.check(&file, control)?;
        result
    }
}

fn read_range(file: &File, range: Range<u64>, control: &Control) -> Result<Vec<u8>> {
    let len = clean(usize::try_from(range.end - range.start))?;
    ensure!(len <= MAX_CHUNK, "{LIMIT}");
    running(control)?;
    let mut file = file;
    clean(file.seek(SeekFrom::Start(range.start)))?;
    let mut out = vec![0; len];
    for block in out.chunks_mut(256 * 1024) {
        running(control)?;
        clean(file.read_exact(block))?;
    }
    Ok(out)
}

fn chunk_range(column: &ColumnChunkMetaData, footer: u64) -> Result<Range<u64>> {
    let data = clean(u64::try_from(column.data_page_offset()))?;
    let dictionary = column
        .dictionary_page_offset()
        .map(|pos| clean(u64::try_from(pos)))
        .transpose()?;
    let start = dictionary.unwrap_or(data);
    let len = clean(u64::try_from(column.compressed_size()))?;
    let end = start
        .checked_add(len)
        .filter(|&end| end <= footer)
        .ok_or_else(|| anyhow!(INVALID))?;
    ensure!(start >= 4 && start <= data && data <= end, "{INVALID}");
    Ok(start..end)
}

#[derive(Debug, Clone)]
pub(super) struct Column {
    pub(super) name: String,
    pub(super) mapping_type: &'static str,
}

fn mapping_type(dt: &DataType) -> &'static str {
    match dt {
        DataType::Utf8 | DataType::LargeUtf8 | DataType::Utf8View => "VARCHAR",
        DataType::Int8 | DataType::Int16 | DataType::Int32 | DataType::Int64 => "BIGINT",
        DataType::UInt8 | DataType::UInt16 | DataType::UInt32 | DataType::UInt64 => "UBIGINT",
        DataType::Dictionary(key, values) if key.is_integer() => mapping_type(values),
        _ => "OTHER",
    }
}

/// Text views reference a page or dictionary buffer instead of copying
/// the value once for every dictionary key in a record batch.
fn prefer_views(arrow: ArrowReaderMetadata) -> Result<ArrowReaderMetadata> {
    let schema = arrow.schema();
    let mut changed = false;
    let fields = schema
        .fields()
        .iter()
        .map(|field| {
            if mapping_type(field.data_type()) == "VARCHAR"
                && field.data_type() != &DataType::Utf8View
            {
                changed = true;
                Arc::new(field.as_ref().clone().with_data_type(DataType::Utf8View))
            } else {
                field.clone()
            }
        })
        .collect::<Vec<_>>();
    if !changed {
        return Ok(arrow);
    }
    let schema = Schema::new_with_metadata(fields, schema.metadata().clone());
    clean(ArrowReaderMetadata::try_new(
        arrow.metadata().clone(),
        ArrowReaderOptions::new().with_schema(Arc::new(schema)),
    ))
}

fn visible(arrow: &ArrowReaderMetadata) -> Result<(Vec<Column>, Vec<Option<usize>>)> {
    let schema = arrow.schema();
    let parquet = arrow.metadata().file_metadata().schema_descr();
    let roots = parquet.root_schema().get_fields();
    ensure!(schema.fields().len() == roots.len(), "{INVALID}");
    let pandas = schema
        .metadata()
        .get("pandas")
        .and_then(|blob| serde_json::from_str::<serde_json::Value>(blob).ok());
    let mut hidden = HashSet::from(["__index_level_0__"]);
    if let Some(items) = pandas
        .as_ref()
        .and_then(|v| v.get("index_columns"))
        .and_then(|v| v.as_array())
    {
        hidden.extend(items.iter().filter_map(|v| v.as_str()));
    }
    let mut root_leaf = vec![None; roots.len()];
    for (i, leaf) in parquet.columns().iter().enumerate() {
        let root = parquet.get_column_root_idx(i);
        if roots[root].is_primitive() && leaf.max_rep_level() == 0 {
            root_leaf[root] = Some(i);
        }
    }
    let mut columns = Vec::new();
    let mut leaves = Vec::new();
    for (i, field) in schema.fields().iter().enumerate() {
        let name = field.name();
        ensure!(name == roots[i].name(), "{INVALID}");
        if hidden.contains(name.as_str()) {
            continue;
        }
        // Keep visible positions intact. An unsafe label must not become a
        // different label or collapse into a neighbouring field.
        ensure!(
            !name.trim().is_empty() && name.len() <= 1024 && !name.chars().any(char::is_control),
            "{INVALID}"
        );
        let kind = mapping_type(field.data_type());
        let leaf = root_leaf[i].filter(|_| kind != "OTHER");
        columns.push(Column {
            name: name.clone(),
            mapping_type: if leaf.is_some() { kind } else { "OTHER" },
        });
        leaves.push(leaf);
    }
    Ok((columns, leaves))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Cell<'a> {
    Text(&'a str),
    Signed(i64),
    Unsigned(u64),
    Other,
    Unavailable,
}

pub(super) fn digest(cell: Cell<'_>) -> Option<[u8; 32]> {
    let mut sha = Sha256::new();
    sha.update(b"dbmaster-parquet-cell-v1");
    match cell {
        Cell::Text(text) => {
            sha.update([1]);
            sha.update(text.as_bytes());
        }
        Cell::Signed(value) => {
            sha.update([2]);
            sha.update(value.to_le_bytes());
        }
        Cell::Unsigned(value) => {
            sha.update([3]);
            sha.update(value.to_le_bytes());
        }
        Cell::Other | Cell::Unavailable => return None,
    }
    Some(sha.finalize().into())
}

fn cell(array: &dyn Array, row: usize) -> Result<Cell<'_>> {
    if array.is_null(row) {
        return Ok(Cell::Other);
    }
    macro_rules! value {
        ($ty:ty, $kind:ident, $convert:expr) => {
            if let Some(values) = array.as_any().downcast_ref::<$ty>() {
                return Ok(Cell::$kind(($convert)(values.value(row))));
            }
        };
    }
    // String values borrow from the batch. Numeric types do not round-trip
    // through text, floats or signed values.
    if let Some(values) = array.as_any().downcast_ref::<StringViewArray>() {
        return Ok(Cell::Text(values.value(row)));
    }
    if let Some(values) = array.as_any().downcast_ref::<StringArray>() {
        return Ok(Cell::Text(values.value(row)));
    }
    if let Some(values) = array.as_any().downcast_ref::<LargeStringArray>() {
        return Ok(Cell::Text(values.value(row)));
    }
    value!(Int8Array, Signed, i64::from);
    value!(Int16Array, Signed, i64::from);
    value!(Int32Array, Signed, i64::from);
    value!(Int64Array, Signed, i64::from);
    value!(UInt8Array, Unsigned, u64::from);
    value!(UInt16Array, Unsigned, u64::from);
    value!(UInt32Array, Unsigned, u64::from);
    value!(UInt64Array, Unsigned, u64::from);
    macro_rules! dictionary {
        ($($ty:ty),+) => {
            $(if let Some(values) = array.as_any().downcast_ref::<DictionaryArray<$ty>>() {
                let key = clean(usize::try_from(values.keys().value(row)))?;
                ensure!(key < values.values().len(), "{INVALID}");
                return cell(values.values().as_ref(), key);
            })+
        }
    }
    dictionary!(
        Int8Type, Int16Type, Int32Type, Int64Type, UInt8Type, UInt16Type, UInt32Type, UInt64Type
    );
    Err(anyhow!(INVALID))
}

pub(super) struct Reader<'a> {
    file: &'a File,
    binding: &'a Binding,
    bound_control: &'a Control,
    arrow: ArrowReaderMetadata,
    columns: Vec<Column>,
    leaves: Vec<Option<usize>>,
    rows: usize,
    footer: u64,
}

impl Reader<'_> {
    pub(super) fn columns(&self) -> &[Column] {
        &self.columns
    }

    pub(super) fn visit(
        &mut self,
        columns: &[usize],
        control: &Control,
        mut emit: impl FnMut(usize, &[Cell<'_>]) -> Result<()>,
    ) -> Result<usize> {
        self.visit_with_positions(columns, control, |ordinal, cells, _| emit(ordinal, cells))
    }

    pub(super) fn visit_with_positions(
        &mut self,
        columns: &[usize],
        control: &Control,
        emit: impl FnMut(usize, &[Cell<'_>], Position) -> Result<()>,
    ) -> Result<usize> {
        let groups = self
            .arrow
            .metadata()
            .row_groups()
            .iter()
            .enumerate()
            .filter_map(|(i, group)| (group.num_rows() != 0).then_some(i))
            .collect::<Vec<_>>();
        let count = self.decode_groups(columns, control, groups, None, emit)?;
        ensure!(count == self.rows, "{INVALID}");
        Ok(count)
    }

    fn decode_groups(
        &self,
        columns: &[usize],
        control: &Control,
        groups: Vec<usize>,
        selected: Option<Position>,
        mut emit: impl FnMut(usize, &[Cell<'_>], Position) -> Result<()>,
    ) -> Result<usize> {
        ensure!(std::ptr::eq(control, self.bound_control), "{INVALID}");
        self.binding.check(self.file, control)?;
        ensure!(columns.len() <= MAX_SELECTED, "{LIMIT}");
        let requested = columns
            .iter()
            .map(|&i| self.leaves.get(i).copied().ok_or_else(|| anyhow!(INVALID)))
            .collect::<Result<Vec<_>>>()?;
        let mut leaves = requested.iter().flatten().copied().collect::<Vec<_>>();
        leaves.sort_unstable();
        leaves.dedup();
        let indices = requested
            .iter()
            .map(|leaf| leaf.map(|l| leaves.binary_search(&l).expect("projected leaf")))
            .collect::<Vec<_>>();
        let meta = self.arrow.metadata();
        let mask =
            ProjectionMask::leaves(meta.file_metadata().schema_descr(), leaves.iter().copied());
        let mut decoder = clean(
            ParquetPushDecoderBuilder::new_with_metadata(self.arrow.clone())
                .with_row_groups(groups.clone())
                .with_projection(mask)
                .with_batch_size(BATCH_ROWS)
                .build(),
        )?;
        let mut ordinal = 0usize;
        for group in groups {
            self.binding.check(self.file, control)?;
            let meta_group = meta.row_group(group);
            let rows = clean(usize::try_from(meta_group.num_rows()))?;
            let mut chunks = Vec::new();
            let mut compressed = 0usize;
            let mut decompressed = 0usize;
            for &leaf in &leaves {
                let col = meta_group.column(leaf);
                ensure!(col.num_values() == rows as i64, "{INVALID}");
                let range = chunk_range(col, self.footer)?;
                let size = clean(usize::try_from(range.end - range.start))?;
                let expanded = clean(usize::try_from(col.uncompressed_size()))?;
                ensure!(
                    size > 0 && size <= MAX_CHUNK && expanded <= MAX_CHUNK,
                    "{LIMIT}"
                );
                compressed += size;
                decompressed += expanded;
                ensure!(
                    compressed <= MAX_GROUP_BYTES && decompressed <= MAX_GROUP_BYTES,
                    "{LIMIT}"
                );
                chunks.push((range, expanded, col));
            }
            let mut by_start = chunks.iter().map(|(r, _, _)| r).collect::<Vec<_>>();
            by_start.sort_unstable_by_key(|r| r.start);
            ensure!(
                by_start.windows(2).all(|p| p[0].end <= p[1].start),
                "{INVALID}"
            );
            let mut payload_sizes = 0usize;
            let mut delta_batch = 0usize;
            let mut supplied = false;
            let reader = loop {
                running(control)?;
                match clean(decoder.try_next_reader())? {
                    DecodeResult::NeedsData(ranges) => {
                        ensure!(
                            !supplied && !ranges.is_empty() && ranges.len() == chunks.len(),
                            "{INVALID}"
                        );
                        supplied = true;
                        let mut seen = HashSet::new();
                        for range in ranges {
                            ensure!(seen.insert(range.clone()), "{INVALID}");
                            let (_, expanded, column) = chunks
                                .iter()
                                .find(|(expected, _, _)| *expected == range)
                                .ok_or_else(|| anyhow!(INVALID))?;
                            let data = read_range(self.file, range.clone(), control)?.into();
                            let (payload, delta) =
                                validate_pages(&data, rows, *expanded, &range, column, control)?;
                            payload_sizes += payload;
                            delta_batch = delta_batch.saturating_add(delta);
                            ensure!(
                                payload_sizes <= MAX_GROUP_BYTES
                                    && delta_batch <= MAX_DELTA_BATCH_BYTES,
                                "{LIMIT}"
                            );
                            clean(decoder.push_range(range, data))?;
                        }
                        self.binding.check(self.file, control)?;
                    }
                    DecodeResult::Data(reader) => {
                        ensure!(supplied || leaves.is_empty(), "{INVALID}");
                        break reader;
                    }
                    DecodeResult::Finished => return Err(anyhow!(INVALID)),
                }
            };
            let start = ordinal;
            let end = ordinal
                .checked_add(rows)
                .filter(|&end| end <= self.rows)
                .ok_or_else(|| anyhow!(INVALID))?;
            let mut reader = reader;
            loop {
                running(control)?;
                let Some(batch) = reader.next() else {
                    break;
                };
                let batch = clean(batch)?;
                ensure!(
                    batch.num_columns() == leaves.len() && batch.num_rows() <= BATCH_ROWS,
                    "{INVALID}"
                );
                let next = ordinal
                    .checked_add(batch.num_rows())
                    .filter(|&next| next <= end)
                    .ok_or_else(|| anyhow!(INVALID))?;
                let range = if let Some(position) = selected {
                    let target = start + position.offset;
                    if position.group != group || !(ordinal..next).contains(&target) {
                        ordinal = next;
                        continue;
                    }
                    (target - ordinal)..(target - ordinal + 1)
                } else {
                    0..batch.num_rows()
                };
                let mut scratch = vec![Cell::Unavailable; requested.len()];
                for row in range {
                    running(control)?;
                    for (position, idx) in indices.iter().enumerate() {
                        if let Some(idx) = idx {
                            scratch[position] = cell(batch.column(*idx).as_ref(), row)?;
                        }
                    }
                    emit(
                        ordinal + row,
                        &scratch,
                        Position {
                            group,
                            offset: ordinal + row - start,
                        },
                    )?;
                }
                ordinal = next;
            }
            ensure!(ordinal == end, "{INVALID}");
        }
        running(control)?;
        ensure!(
            matches!(clean(decoder.try_next_reader())?, DecodeResult::Finished),
            "{INVALID}"
        );
        self.binding.check(self.file, control)?;
        Ok(ordinal)
    }

    fn record(&self, control: &Control, position: Position, column: &str) -> Result<Record> {
        let count = self
            .arrow
            .metadata()
            .row_groups()
            .get(position.group)
            .and_then(|group| usize::try_from(group.num_rows()).ok())
            .ok_or_else(|| anyhow!(INVALID))?;
        ensure!(position.offset < count, "{INVALID}");
        let mut matches = self
            .columns
            .iter()
            .enumerate()
            .filter(|(_, field)| field.name == column);
        let (target, _) = matches.next().ok_or_else(|| anyhow!(INVALID))?;
        ensure!(
            matches.next().is_none() && self.leaves[target].is_some(),
            "{INVALID}"
        );

        let mut projection = vec![target];
        projection.extend(
            self.leaves
                .iter()
                .enumerate()
                .filter_map(|(i, leaf)| (i != target && leaf.is_some()).then_some(i))
                .take(MAX_SELECTED - 1),
        );
        projection.sort_unstable();
        match self.preview(control, position, target, &projection) {
            // An auxiliary column may exceed the decoder's established
            // combined budget or be malformed. Retry only the witness, still
            // from the same group and with the same version and limits.
            Err(_) if projection.len() > 1 => {
                self.binding.check(self.file, control)?;
                self.preview(control, position, target, &[target])
            }
            result => result,
        }
    }

    fn preview(
        &self,
        control: &Control,
        position: Position,
        target: usize,
        projection: &[usize],
    ) -> Result<Record> {
        let mut result = None;
        self.decode_groups(
            projection,
            control,
            vec![position.group],
            Some(position),
            |_, values, actual| {
                ensure!(actual == position && result.is_none(), "{INVALID}");
                let target_index = projection
                    .binary_search(&target)
                    .map_err(|_| anyhow!(INVALID))?;
                let target_bytes = preview_bytes(values[target_index]);
                ensure!(target_bytes <= MAX_PREVIEW_CELL_BYTES, "{LIMIT}");
                let mut budget = MAX_PREVIEW_BYTES - target_bytes;
                let witness = digest(values[target_index]).ok_or_else(|| anyhow!(INVALID))?;
                let mut table = DataTable::empty();
                let mut row = Vec::new();
                let mut column = None;
                for (&source, &value) in projection.iter().zip(values) {
                    let len = preview_bytes(value);
                    if source == target {
                        column = Some(row.len());
                    } else if len <= MAX_PREVIEW_CELL_BYTES && len <= budget {
                        budget -= len;
                    } else {
                        continue;
                    }
                    let (data_type, value) = match value {
                        Cell::Text(value) => ("Utf8", CellValue::String(value.to_owned())),
                        Cell::Signed(value) => ("Int64", CellValue::Int(value)),
                        Cell::Unsigned(value) => (
                            "UInt64",
                            i64::try_from(value).map_or_else(
                                |_| CellValue::String(value.to_string()),
                                CellValue::Int,
                            ),
                        ),
                        Cell::Other => (
                            match self.columns[source].mapping_type {
                                "BIGINT" => "Int64",
                                "UBIGINT" => "UInt64",
                                _ => "Utf8",
                            },
                            CellValue::Null,
                        ),
                        Cell::Unavailable => continue,
                    };
                    table.columns.push(ColumnInfo {
                        name: self.columns[source].name.clone(),
                        data_type: data_type.into(),
                    });
                    row.push(value);
                }
                let omitted = self.columns.len() - row.len();
                table.rows.push(row);
                result = Some(Record {
                    table,
                    column: column.ok_or_else(|| anyhow!(INVALID))?,
                    witness,
                    omitted,
                });
                Ok(())
            },
        )?;
        result.ok_or_else(|| anyhow!(INVALID))
    }
}

fn preview_bytes(value: Cell<'_>) -> usize {
    match value {
        Cell::Text(text) => text.len(),
        Cell::Unsigned(_) => 20, // u64::MAX is displayed exactly as decimal.
        _ => size_of::<i64>(),
    }
}

// A small, bounded Compact Thrift walk, not a second Parquet decoder. It
// checks wire lengths and skips unknown fields before Arrow consumes the same
// immutable bytes. Reject ambiguous duplicate/out-of-order fields rather than
// accepting different interpretations of a length in the two parsers.
struct Compact<'a>(&'a [u8]);

impl Compact<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let (head, tail) = self.0.split_at_checked(n)?;
        self.0 = tail;
        Some(head)
    }

    fn byte(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn var(&mut self) -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            if shift == 63 && b > 1 {
                return None;
            }
            value |= u64::from(b & 127) << shift;
            if b < 128 {
                return Some(value);
            }
        }
        None
    }

    fn size(&mut self) -> Option<usize> {
        usize::try_from(u32::try_from(self.var()?).ok()?).ok()
    }

    fn i32(&mut self) -> Option<i32> {
        let n = u32::try_from(self.var()?).ok()?;
        Some(((n >> 1) as i32) ^ -((n & 1) as i32))
    }

    fn field(&mut self, last: &mut i16) -> Option<Option<(i16, u8)>> {
        let b = self.byte()?;
        if b == 0 {
            return Some(None);
        }
        let delta = i16::from(b >> 4);
        let id = if delta == 0 {
            i16::try_from(self.i32()?).ok()?
        } else {
            last.checked_add(delta)?
        };
        if id <= *last || !(1..=13).contains(&(b & 15)) {
            return None;
        }
        *last = id;
        Some(Some((id, b & 15)))
    }

    fn list(&mut self) -> Option<(usize, u8)> {
        let b = self.byte()?;
        let n = if b >> 4 == 15 {
            self.size()?
        } else {
            usize::from(b >> 4)
        };
        let ty = b & 15;
        if n > self.0.len() || !(1..=13).contains(&ty) {
            return None;
        }
        Some((n, ty))
    }

    fn skip(&mut self, ty: u8, depth: u8, collection: bool) -> Option<()> {
        if depth > 32 {
            return None;
        }
        match ty {
            1 | 2 if !collection => (),
            1 | 2 => {
                if !matches!(self.byte()?, 1 | 2) {
                    return None;
                }
            }
            3 => {
                self.take(1)?;
            }
            4 | 5 => {
                self.i32()?;
            }
            6 => {
                self.var()?;
            }
            7 => {
                self.take(8)?;
            }
            8 => {
                let len = self.size()?;
                self.take(len)?;
            }
            9 | 10 => {
                let (n, item) = self.list()?;
                for _ in 0..n {
                    self.skip(item, depth + 1, true)?;
                }
            }
            11 => {
                let n = self.size()?;
                if n != 0 {
                    let kinds = self.byte()?;
                    if n > self.0.len() / 2 {
                        return None;
                    }
                    for _ in 0..n {
                        self.skip(kinds >> 4, depth + 1, true)?;
                        self.skip(kinds & 15, depth + 1, true)?;
                    }
                }
            }
            12 => {
                let mut last = 0;
                while let Some((_, kind)) = self.field(&mut last)? {
                    self.skip(kind, depth + 1, false)?;
                }
            }
            13 => {
                self.take(16)?;
            }
            _ => return None,
        }
        Some(())
    }
}

fn validate_footer(bytes: &[u8]) -> Result<()> {
    fn check(bytes: &[u8]) -> Option<()> {
        let mut input = Compact(bytes);
        let mut last = 0;
        while let Some((id, ty)) = input.field(&mut last)? {
            if id == 2 && ty == 9 {
                let (nodes, kind) = input.list()?;
                if kind != 12 || nodes == 0 || nodes > MAX_COLUMNS * 2 {
                    return None;
                }
                // The Parquet schema is a flat list in depth-first order,
                // but the native reader reconstructs it recursively.
                let mut left = vec![1usize];
                for _ in 0..nodes {
                    while left.last() == Some(&0) {
                        left.pop();
                    }
                    *left.last_mut()? -= 1;
                    let mut field = 0;
                    while let Some((id, ty)) = input.field(&mut field)? {
                        if id == 5 && ty == 5 {
                            let children = usize::try_from(input.i32()?).ok()?;
                            if children > nodes || left.len() >= 32 {
                                return None;
                            }
                            left.push(children);
                        } else {
                            input.skip(ty, 0, false)?;
                        }
                    }
                }
                if left.iter().any(|&count| count != 0) {
                    return None;
                }
            } else if (id == 4 || id == 5) && ty == 9 {
                let (count, kind) = input.list()?;
                let limit = if id == 4 { MAX_GROUPS } else { MAX_COLUMNS };
                if count > limit || kind != 12 {
                    return None;
                }
                for _ in 0..count {
                    input.skip(kind, 0, true)?;
                }
            } else {
                if matches!(id, 8 | 9) {
                    return None;
                }
                input.skip(ty, 0, false)?;
            }
        }
        input.0.is_empty().then_some(())
    }
    check(bytes).ok_or_else(|| anyhow!(INVALID))
}

struct Page {
    kind: i32,
    encoding: usize,
    compressed: usize,
    expanded: usize,
    values: usize,
}

fn page_header(input: &mut Compact<'_>) -> Option<Page> {
    fn page_values(input: &mut Compact<'_>, v2: bool) -> Option<(usize, usize)> {
        let mut last = 0;
        let mut nums = [None; 6];
        while let Some((id, ty)) = input.field(&mut last)? {
            if (id <= 2 || (v2 && (3..=6).contains(&id))) && ty == 5 {
                nums[(id - 1) as usize] = Some(usize::try_from(input.i32()?).ok()?);
            } else {
                input.skip(ty, 0, false)?;
            }
        }
        let values = nums[0]?;
        if v2 && (nums[1]? > values || nums[2]? != values || nums[4]? > MAX_PAGE || nums[5]? != 0) {
            return None;
        }
        Some((values, nums[if v2 { 3 } else { 1 }]?))
    }

    let mut last = 0;
    let (mut kind, mut compressed, mut expanded, mut page) = (None, None, None, None);
    while let Some((id, ty)) = input.field(&mut last)? {
        match (id, ty) {
            (1, 5) => kind = Some(input.i32()?),
            (2, 5) => expanded = Some(usize::try_from(input.i32()?).ok()?),
            (3, 5) => compressed = Some(usize::try_from(input.i32()?).ok()?),
            (5 | 7 | 8, 12) => {
                if page.is_some() {
                    return None;
                }
                page = Some((id, page_values(input, id == 8)?));
            }
            (6, _) => return None,
            _ => input.skip(ty, 0, false)?,
        }
    }
    let kind = kind?;
    let (id, (values, encoding)) = page?;
    if !matches!((kind, id), (0, 5) | (2, 7) | (3, 8)) {
        return None;
    }
    Some(Page {
        kind,
        encoding,
        compressed: compressed?,
        expanded: expanded?,
        values,
    })
}

// Limit the count before using Arrow's DeltaBitPack decoder, which sizes
// one i32 vector per length stream using the count in this header. Walk
// encoded blocks (not individual values) to find the suffix-length stream.
fn consume_delta_lengths(input: &mut Compact<'_>, limit: usize) -> Option<usize> {
    let block = input.size()?;
    let miniblocks = input.size()?;
    let count = input.size()?;
    if count > limit
        || block == 0
        || block > MAX_GROUP_ROWS
        || !block.is_multiple_of(128)
        || miniblocks == 0
        || !block.is_multiple_of(miniblocks)
    {
        return None;
    }
    let per_miniblock = block / miniblocks;
    if !per_miniblock.is_multiple_of(32) {
        return None;
    }
    input.i32()?; // First zigzag value.
    let mut remaining = count.saturating_sub(1);
    while remaining > 0 {
        input.i32()?; // Minimum zigzag delta in the block.
        let widths = input.take(miniblocks)?;
        let mut packed = 0usize;
        for &width in widths.iter().take(remaining.div_ceil(per_miniblock)) {
            if width > 32 {
                return None;
            }
            packed = packed.checked_add(usize::from(width) * (per_miniblock / 8))?;
        }
        // The last used miniblock is padded to full width. Unused
        // miniblocks have a width byte, but no packed payload.
        input.take(packed)?;
        remaining = remaining.saturating_sub(block);
    }
    Some(count)
}

fn check_delta_streams(data: &[u8], encoding: Encoding, limit: usize, exact: bool) -> Result<()> {
    let mut input = Compact(data);
    let count = consume_delta_lengths(&mut input, limit).ok_or_else(|| anyhow!(INVALID))?;
    ensure!(!exact || count == limit, "{INVALID}");
    if encoding == Encoding::DELTA_BYTE_ARRAY {
        let suffix = consume_delta_lengths(&mut input, count).ok_or_else(|| anyhow!(INVALID))?;
        ensure!(suffix == count, "{INVALID}");
    }
    Ok(())
}

fn validate_delta_page(
    source: &impl ChunkReader,
    wire: Range<usize>,
    page: &Page,
    column: &ColumnChunkMetaData,
) -> Result<()> {
    ensure!(
        column.column_type() == PhysicalType::BYTE_ARRAY
            && column.column_descr().max_rep_level() == 0,
        "{INVALID}"
    );
    let len = wire.end - wire.start;
    // The returned Bytes is a slice of the same immutable compressed chunk
    // we will pass to Arrow. SerializedPageReader inflates a page but never
    // initializes a values decoder.
    let bytes = clean(source.get_bytes(wire.start as u64, len))?;
    let local = clean(
        column
            .clone()
            .into_builder()
            .set_data_page_offset(0)
            .set_dictionary_page_offset(None)
            .set_index_page_offset(None)
            .set_total_compressed_size(len as i64)
            .build(),
    )?;
    let mut reader = clean(SerializedPageReader::new(
        Arc::new(bytes),
        &local,
        page.values,
        None,
    ))?;
    let decoded = clean(reader.get_next_page())?.ok_or_else(|| anyhow!(INVALID))?;
    ensure!(
        decoded.buffer().len() == page.expanded && decoded.num_values() as usize == page.values,
        "{INVALID}"
    );
    let encoding = decoded.encoding();
    ensure!(
        matches!(
            encoding,
            Encoding::DELTA_BYTE_ARRAY | Encoding::DELTA_LENGTH_BYTE_ARRAY
        ),
        "{INVALID}"
    );
    let required = column.column_descr().max_def_level() == 0;
    let (data, limit, exact) = match &decoded {
        DecodedPage::DataPage {
            buf,
            def_level_encoding,
            ..
        } if page.kind == 0 => {
            let bytes: &[u8] = buf.as_ref();
            if required {
                (bytes, page.values, true)
            } else {
                ensure!(*def_level_encoding == Encoding::RLE, "{INVALID}");
                let size = bytes.get(..4).ok_or_else(|| anyhow!(INVALID))?;
                let size = clean(usize::try_from(i32::from_le_bytes(clean(size.try_into())?)))?;
                let offset = 4usize.checked_add(size).ok_or_else(|| anyhow!(INVALID))?;
                let data = bytes.get(offset..).ok_or_else(|| anyhow!(INVALID))?;
                (data, page.values, false)
            }
        }
        DecodedPage::DataPageV2 {
            buf,
            num_nulls,
            def_levels_byte_len,
            rep_levels_byte_len,
            ..
        } if page.kind == 3 => {
            ensure!(
                *rep_levels_byte_len == 0 && (!required || *num_nulls == 0),
                "{INVALID}"
            );
            let limit = page
                .values
                .checked_sub(*num_nulls as usize)
                .ok_or_else(|| anyhow!(INVALID))?;
            let data = buf
                .get(*def_levels_byte_len as usize..)
                .ok_or_else(|| anyhow!(INVALID))?;
            (data, limit, true)
        }
        _ => return Err(anyhow!(INVALID)),
    };
    check_delta_streams(data, encoding, limit, exact)
}

fn validate_pages(
    source: &(impl ChunkReader + AsRef<[u8]>),
    rows: usize,
    expanded: usize,
    range: &Range<u64>,
    column: &ColumnChunkMetaData,
    control: &Control,
) -> Result<(usize, usize)> {
    let bytes = source.as_ref();
    let (mut pos, mut total, mut values, mut pages) = (0usize, 0usize, 0usize, 0usize);
    let mut delta_bound = 0usize;
    while pos < bytes.len() {
        running(control)?;
        let start = range.start + pos as u64;
        let cap = (pos + MAX_HEADER).min(bytes.len());
        let mut input = Compact(&bytes[pos..cap]);
        let page = page_header(&mut input).ok_or_else(|| anyhow!(INVALID))?;
        let header = cap - pos - input.0.len();
        pages += 1;
        ensure!(
            pages <= rows + 1 && page.expanded <= MAX_PAGE && page.compressed <= MAX_PAGE,
            "{LIMIT}"
        );
        ensure!(
            (page.values != 0 || page.kind == 2) && page.values <= MAX_GROUP_ROWS,
            "{INVALID}"
        );
        if page.kind == 2 {
            ensure!(
                pages == 1 && column.dictionary_page_offset() == Some(start as i64),
                "{INVALID}"
            );
        } else {
            if values == 0 {
                ensure!(column.data_page_offset() == start as i64, "{INVALID}");
            }
            values += page.values;
            ensure!(values <= rows, "{INVALID}");
        }
        // DELTA_BYTE_ARRAY (7) reconstructs contiguous strings even
        // for Utf8View. In one batch the longest possible reconstructed
        // prefix is bounded by the largest delta page for this column.
        if page.kind != 2 && page.encoding == 7 {
            delta_bound = delta_bound.max(page.expanded.saturating_mul(BATCH_ROWS.min(rows)));
            ensure!(delta_bound <= MAX_DELTA_BATCH_BYTES, "{LIMIT}");
        }
        total += header + page.expanded;
        ensure!(total <= expanded, "{INVALID}");
        let next = pos + header + page.compressed;
        ensure!(next <= bytes.len(), "{INVALID}");
        if page.kind != 2 && matches!(page.encoding, 6 | 7) {
            validate_delta_page(source, pos..next, &page, column)?;
        }
        pos = next;
    }
    ensure!(values == rows && total == expanded, "{INVALID}");
    Ok((total, delta_bound))
}

#[cfg(test)]
#[path = "parquet_source_tests.rs"]
mod tests;
