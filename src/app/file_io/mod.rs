//! File open/save orchestration, delimiter detection, and background
//! Parquet row streaming.

use std::sync::{Arc, Mutex};

use dbmaster::data::{self, DataTable, ViewMode};
use dbmaster::formats::{self, FormatReader};
use dbmaster::ui;
use dbmaster::ui::table_view::TableViewState;

use super::state::{OctaApp, TabState};

mod compare;
mod lakehouse;
pub(crate) mod large_save;
mod open_as;
pub(crate) mod open_order;
pub(crate) mod passes;
mod repair;
pub(crate) mod save;
pub(crate) mod save_job;
mod workbook;

pub(crate) mod workbook_save;
mod zone_save;

/// Whether a native file dialog can actually open on this system.
///
/// `rfd` tries the XDG desktop portal first and falls back to spawning
/// `zenity`. With neither present, which is the default state of a WSL desktop
/// and of most minimal containers, `pick_file()` returns `None` - the very
/// same answer a cancelled dialog gives - so **Open**, **Save as** and every
/// export button appear to do nothing at all, with nothing logged and nothing
/// shown. Probe the two backends once at startup so the status bar can say
/// what is missing instead.
///
/// The portal is DBus-activated, so "is it running" is the wrong question:
/// what decides is whether a session bus exists and some package installed the
/// activation file for it.
#[cfg(target_os = "linux")]
pub(crate) fn file_dialog_available() -> bool {
    (session_bus_present() && portal_activatable()) || binary_on_path("zenity")
}

/// Non-Linux targets always have a dialog: Windows and macOS use the OS one,
/// which cannot be absent.
#[cfg(not(target_os = "linux"))]
pub(crate) fn file_dialog_available() -> bool {
    true
}

#[cfg(target_os = "linux")]
fn session_bus_present() -> bool {
    if !env_or_empty("DBUS_SESSION_BUS_ADDRESS").is_empty() {
        return true;
    }
    // The address is often unset and left to the well-known socket path.
    let runtime_dir = env_or_empty("XDG_RUNTIME_DIR");
    !runtime_dir.is_empty() && std::path::Path::new(&runtime_dir).join("bus").exists()
}

/// An environment variable's value, with "set but empty" folded into "unset" -
/// which is what the XDG spec says an empty value means.
#[cfg(target_os = "linux")]
fn env_or_empty(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

/// Is a portal implementation installed at all? DBus activation finds it
/// through a `.service` file in the data directories, so that file existing is
/// the same test the bus itself would make.
#[cfg(target_os = "linux")]
fn portal_activatable() -> bool {
    const SERVICE: &str = "dbus-1/services/org.freedesktop.portal.Desktop.service";
    let home_data = std::env::var_os("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".local/share"))
        });
    let mut dirs = env_or_empty("XDG_DATA_DIRS");
    if dirs.is_empty() {
        dirs = "/usr/local/share:/usr/share".to_string();
    }
    home_data
        .into_iter()
        .chain(dirs.split(':').filter(|d| !d.is_empty()).map(Into::into))
        .any(|dir| dir.join(SERVICE).exists())
}

/// Is `name` an executable somewhere on `PATH`?
#[cfg(target_os = "linux")]
fn binary_on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| executable_in(&path, name))
}

/// Does `path` (a `PATH`-shaped list) hold an executable called `name`?
/// Existence alone is not the test: a non-executable file of that name would
/// suppress the very warning this probe exists to raise. Split from
/// [`binary_on_path`] so it can be tested against a crafted list instead of
/// mutating the process's own environment.
#[cfg(target_os = "linux")]
fn executable_in(path: &std::ffi::OsStr, name: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(path).any(|dir| {
        std::fs::metadata(dir.join(name))
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

/// The text of `path`, which `table` was read from, for the Raw view and the
/// text diff: in the character set the reader found, so a Windows-1252 CSV
/// shows its letters. Only then, or for a text format that records none (a
/// UTF-16 JSON): a binary file is not UTF-8 either and must keep no raw text.
pub(crate) fn raw_text(path: &std::path::Path, table: &DataTable) -> Option<String> {
    raw_text_as(path, table.source_charset, table.format_name.as_deref())
}

/// [`raw_text`] by charset and format name, for a file whose table did not
/// read (the right side of a compare): `format` is then its reader's name.
pub(crate) fn raw_text_as(
    path: &std::path::Path,
    charset: Option<&'static str>,
    format: Option<&str>,
) -> Option<String> {
    match charset {
        Some(cs) => dbmaster::data::encoding::read_to_string_as(path, Some(cs)).ok(),
        None => std::fs::read_to_string(path).ok().or_else(|| {
            format
                .is_some_and(format_is_text_fallback_eligible)
                .then(|| dbmaster::data::encoding::read_to_string_detected(path).ok())
                .flatten()
        }),
    }
}

/// Whether a format-name string belongs to a text-shaped reader (one whose
/// `read_file` opens UTF-8 text on disk). Only these formats are eligible to
/// fall back to a raw text view when parsing fails - binary formats would
/// render as garbage. Update this set when adding a new text reader.
fn format_is_text_fallback_eligible(format_name: &str) -> bool {
    matches!(
        format_name,
        "CSV"
            | "TSV"
            | "JSON"
            | "JSONL"
            | "XML"
            | "E-invoice"
            | "YAML"
            | "TOML"
            | "Markdown"
            | "Jupyter Notebook"
            | "Text"
    )
}

/// Whether a text file that just opened is really a database dump, so the load
/// can point at **View -> Reopen as -> SQL dump**.
///
/// Deliberately shallow: only the first few kilobytes, and only the two
/// statements every dump starts with. A `.sql` holding queries rather than data
/// has neither and stays quiet.
fn looks_like_sql_dump(raw: Option<&str>) -> bool {
    let Some(text) = raw else { return false };
    let head: String = text
        .chars()
        .take(8192)
        .collect::<String>()
        .to_ascii_uppercase();
    head.contains("INSERT INTO") && head.contains("CREATE TABLE")
}

/// Files at or above this size read on a background thread so the window stays
/// responsive and a spinner can show. Smaller files read inline (instant, no
/// spinner flash).
const BACKGROUND_LOAD_MIN_BYTES: u64 = 8 * 1024 * 1024;

/// Re-sync a DB-backed table's diff-save baseline from its current rows and
/// column names, so an in-place normalization (whitespace trim, date revert,
/// etc.) isn't later mistaken for user edits or a schema change. No-op for
/// non-DB tables.
pub(crate) fn resync_db_meta_baseline(tab: &mut TabState) {
    if tab.table.db_meta.is_none() {
        return;
    }
    let rows = tab.table.rows.clone();
    let col_names: Vec<String> = tab.table.columns.iter().map(|c| c.name.clone()).collect();
    if let Some(meta) = tab.table.db_meta.as_mut() {
        for (row_idx, tag) in meta.row_tags.iter().enumerate() {
            if let Some(t) = tag
                && let Some(row) = rows.get(row_idx)
            {
                meta.original.insert(*t, row.clone());
            }
        }
        meta.original_columns = col_names;
    }
}

/// A file's modification time and size, the pair used to notice that
/// something else rewrote it while a tab had it open.
///
/// Not a content hash: hashing a multi-gigabyte Parquet file on every Save
/// would cost more than the save. `(mtime, len)` misses only a rewrite that
/// lands in the same clock tick AND keeps the byte count identical, which is
/// not the case this guards against (a pipeline rerun, an export, a
/// colleague's edit all move one or both). `None` when the file cannot be
/// stat-ed, which includes not existing.
pub(crate) fn file_stamp(path: &std::path::Path) -> Option<(std::time::SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

pub(crate) type SingleLoad = (
    DataTable,
    Option<passes::LoadPasses>,
    Option<crate::app::state::LeadFileBinding>,
);

/// Remember the file behind a path alias before reading, not at delivery.
pub(crate) fn lead_file_binding(
    path: &std::path::Path,
) -> Option<crate::app::state::LeadFileBinding> {
    let canonical = path.canonicalize().ok().filter(|p| p.is_file())?;
    // A loaded tab can authorize a contact only if the read came from
    // this file version, not from a replacement with the same size/mtime.
    // Alias-only bindings still support normal search, but cannot prove
    // a contact from data read through the alias.
    let version = (path == canonical)
        .then(|| crate::app::native_source::SourceVersion::read(&canonical).ok())
        .flatten();
    Some((path.to_owned(), canonical, version))
}

/// Whether the file starts with the UTF-8 byte order mark.
pub(crate) fn starts_with_bom(path: &std::path::Path) -> bool {
    use std::io::Read;
    let mut head = [0u8; 3];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut head))
        .is_ok()
        && head == *b"\xEF\xBB\xBF"
}

/// Background-load remaining Parquet rows after the initial batch.
/// Writes batches of rows into the shared buffer, which the UI thread drains.
pub(crate) fn load_remaining_parquet_rows(
    path: &std::path::Path,
    skip_rows: usize,
    max_rows: usize,
    buffer: Arc<Mutex<Vec<Vec<data::CellValue>>>>,
    done: Arc<std::sync::atomic::AtomicBool>,
    exhausted: Arc<std::sync::atomic::AtomicBool>,
) -> anyhow::Result<()> {
    use formats::parquet_reader::{arrow_value_to_cell, variant_cells};
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;

    let file = std::fs::File::open(path)?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let root = builder.parquet_schema().root_schema();
    let variants = variant_cells(path, root, skip_rows, max_rows);
    // `with_offset` skips whole row groups instead of decoding them: each
    // chunk used to decode the file from the start, so loading got slower
    // with every chunk.
    let reader = builder
        .with_batch_size(8192)
        .with_offset(skip_rows)
        .with_limit(max_rows)
        .build()?;

    let mut loaded = 0usize;
    let flush_threshold = 50_000;

    let mut batch_buf = Vec::with_capacity(flush_threshold);

    'outer: for batch_result in reader {
        let batch = batch_result?;
        let num_rows = batch.num_rows();
        let num_cols = batch.num_columns();

        for row_idx in 0..num_rows {
            if loaded >= max_rows {
                break 'outer;
            }
            let mut row = Vec::with_capacity(num_cols);
            for col_idx in 0..num_cols {
                let array = batch.column(col_idx);
                row.push(match variants.get(&col_idx) {
                    Some(cells) => cells.get(loaded).cloned().unwrap_or(data::CellValue::Null),
                    None => arrow_value_to_cell(array, row_idx),
                });
            }
            batch_buf.push(row);
            loaded += 1;

            if batch_buf.len() >= flush_threshold {
                if let Ok(mut buf) = buffer.lock() {
                    buf.append(&mut batch_buf);
                }
                batch_buf = Vec::with_capacity(flush_threshold);
            }
        }
    }

    if !batch_buf.is_empty()
        && let Ok(mut buf) = buffer.lock()
    {
        buf.append(&mut batch_buf);
    }

    if loaded < max_rows {
        exhausted.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    done.store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
}

impl OctaApp {
    pub(crate) fn open_file(&mut self) {
        self.do_open_file_dialog();
    }

    pub(crate) fn do_open_file_dialog(&mut self) {
        let mut dialog = rfd::FileDialog::new();

        // "All Supported" filter unions the format registry's extensions with
        // any user-configured "Open as text" extensions, so the picker shows
        // those files without requiring "All Files".
        let mut all_exts = self.registry.all_extensions();
        for ext in &self.settings.text_mode_extensions {
            if !all_exts.iter().any(|e| e.eq_ignore_ascii_case(ext)) {
                all_exts.push(ext.clone());
            }
        }
        all_exts.push(dbmaster::data::recipe::EXTENSION.to_string());
        let all_ext_refs: Vec<&str> = all_exts.iter().map(|s| s.as_str()).collect();
        dialog = dialog.add_filter(dbmaster::i18n::t("msg.filter_all_supported"), &all_ext_refs);

        for (name, exts) in self.registry.format_descriptions() {
            let ext_refs: Vec<&str> = exts.iter().map(|s| s.as_str()).collect();
            dialog = dialog.add_filter(&name, &ext_refs);
        }
        dialog = dialog.add_filter(
            dbmaster::i18n::t("recipe.file_filter"),
            &[dbmaster::data::recipe::EXTENSION],
        );
        // Surface the user's extra extensions as a labelled filter so they
        // can pick "Custom (text)" directly. Skipped when the list is empty.
        if !self.settings.text_mode_extensions.is_empty() {
            let custom_refs: Vec<&str> = self
                .settings
                .text_mode_extensions
                .iter()
                .map(|s| s.as_str())
                .collect();
            dialog = dialog.add_filter(dbmaster::i18n::t("msg.filter_custom_text"), &custom_refs);
        }
        dialog = dialog.add_filter(dbmaster::i18n::t("msg.filter_all_files"), &["*"]);

        if let Some(paths) = dialog.pick_files() {
            self.enqueue_open_files(paths);
        }
    }

    /// Queue one or more files for batch open. The first file (if the queue is
    /// empty and no other modal is up) loads immediately; the rest are
    /// drained one per frame from `drain_pending_open_queue`.
    pub(crate) fn enqueue_open_files(&mut self, paths: Vec<std::path::PathBuf>) {
        if paths.is_empty() {
            return;
        }
        for p in paths {
            self.pending_open_queue.push_back(p);
        }
    }

    /// Drain at most one file per frame from the open queue. Pauses while a
    /// table-picker or date-ambiguity dialog is up so the user can resolve
    /// the modal before the next file potentially queues another one.
    pub(crate) fn drain_pending_open_queue(&mut self) {
        // Wait for any in-flight background read to finish before starting the
        // next queued file (one load at a time).
        if !self.pending_loads.is_empty()
            || self.ocr_work.file().is_some()
            || self.large_open_job.is_some()
            || self.large_convert_job.is_some()
        {
            return;
        }
        if self.pending_large_file_notice.is_some()
            || self.pending_table_picker.is_some()
            || self.pending_sheet_picker.is_some()
            || self.pending_file_repair.is_some()
            || self.pending_ocr_prompt.is_some()
            || self.passphrase_prompt.is_some()
            || self.pending_large_file_notice.is_some()
            || self.large_convert_job.is_some()
            || self.large_open_job.is_some()
            || !self.pending_date_pickers.is_empty()
        {
            return;
        }
        if let Some(path) = self.pending_open_queue.pop_front() {
            self.load_file(path);
        }
    }

    /// Like [`Self::load_file`] but guarantees the result lands in a *new*
    /// tab - even if the active tab happened to look "empty" by
    /// `apply_loaded_table`'s heuristic. Pushes an empty placeholder tab
    /// first and switches to it; `load_file` then fills the placeholder.
    ///
    /// Used by the archive viewer's "Open selected entry" action so the
    /// archive listing tab is never accidentally replaced by the extracted
    /// entry's data.
    pub(crate) fn load_file_in_new_tab(&mut self, path: std::path::PathBuf) {
        self.blank_or_new_tab();
        self.load_file(path);
    }

    /// Make room for something new and return where it goes: the active tab
    /// when it is completely blank (the tab Octa starts with, before anything
    /// is open), else a new tab at the end, made active. Pushing a tab on top
    /// of the blank one would strand it as a stray "Untitled": the tab bar
    /// only appears once a second tab exists, so the blank tab would suddenly
    /// show beside the new one. A tab holding a table, an archive listing or a
    /// text buffer is not blank, so it is never clobbered. Every "open in a
    /// new tab" that starts from nothing goes through here (New file, New
    /// table, opening into a new tab).
    pub(crate) fn blank_or_new_tab(&mut self) -> usize {
        let blank = self.tabs.get(self.active_tab).is_some_and(|t| {
            t.table.col_count() == 0
                && t.raw_content.is_none()
                && !t.is_modified()
                && t.cloud_file.is_none()
        });
        if !blank {
            self.tabs
                .push(TabState::new(self.settings.default_search_mode));
            self.active_tab = self.tabs.len() - 1;
        }
        self.active_tab
    }

    /// Create a blank Raw document, in the blank tab Octa starts with when
    /// that is the active one (see `blank_or_new_tab`).
    pub(crate) fn new_file(&mut self) {
        let idx = self.blank_or_new_tab();
        let tab = &mut self.tabs[idx];
        tab.view_mode = ViewMode::Raw;
        tab.raw_content = Some(String::new());
    }

    pub(crate) fn load_file(&mut self, path: std::path::PathBuf) {
        let open = self.begin_open(&path.to_string_lossy());
        self.place_open(open, |app| app.read_file_to_tab(path, open));
    }

    fn read_file_to_tab(&mut self, path: std::path::PathBuf, open: open_order::Open) {
        // One data file of a Lance dataset is a piece of a table, so opening
        // it opens the dataset it belongs to.
        let path = match formats::lance_reader::dataset_of(&path) {
            Some(dataset) => dataset.to_path_buf(),
            None => path,
        };
        // Directory-open path: Delta Lake / Apache Iceberg tables are
        // directories (a transaction log + Parquet files), not single files,
        // so they bypass the extension-based registry. Detect the marker
        // subdirectory and read via DuckDB; any other directory is ignored.
        if path.is_dir() {
            // Lance goes to a worker at any size: its extension is a download
            // of about 100 MB on first use, and the window must not freeze.
            if formats::lance_reader::is_dataset(&path) {
                self.start_background_read(path, "Lance".to_string(), false, open);
            } else {
                self.load_lakehouse_dir(path);
            }
            return;
        }
        // A recipe is a set of instructions, not data: opening one means
        // "apply it to the table in front of me".
        if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case(dbmaster::data::recipe::EXTENSION))
        {
            self.open_apply_recipe(path);
            return;
        }
        // A password-protected workbook is not a corrupt file, it is a
        // locked one. Detection reads a signature and needs no passphrase,
        // so a file that needs nothing is never interrupted by a prompt.
        if self.intercept_protected_file(&path) {
            return;
        }
        // Very large files get a different treatment entirely: the rows stay
        // on disk. This either raises the question or starts that open, and in
        // both cases the ordinary load must not also run.
        if self.intercept_large_file(&path) {
            return;
        }
        // Transparent decompression: a `.csv.gz` / `.jsonl.zst` decompresses
        // to a temp file named with the inner extension and loads through the
        // normal path. The temp is kept for the tab's lifetime (the OS temp
        // cleaner frees it); Save re-compresses onto the original path via
        // `TabState.compressed_origin`.
        if let Some(codec) = dbmaster::formats::compression::detect_codec(&path) {
            let cap = self.settings.max_decompressed();
            match dbmaster::formats::compression::decompress_to_temp(&path, codec, cap) {
                Ok(tmp) => {
                    let inner = tmp.path().to_path_buf();
                    if let Err(e) = tmp.keep() {
                        self.status_message = Some((
                            dbmaster::i18n::t("msg.unpack_keep_failed")
                                .replace("{error}", &e.to_string()),
                            std::time::Instant::now(),
                        ));
                        return;
                    }
                    self.pending_compressed_origins
                        .push((path, codec, inner.clone()));
                    self.read_file_to_tab(inner, open);
                    return;
                }
                Err(e) => {
                    self.status_message = Some((
                        dbmaster::i18n::t("msg.unpack_failed")
                            .replace("{file}", &path.display().to_string())
                            .replace("{error}", &format!("{e:#}")),
                        std::time::Instant::now(),
                    ));
                    return;
                }
            }
        }
        // Empty-file easter egg: short-circuit before format dispatch, since
        // most readers will surface a confusing "no schema found" error on a
        // 0-byte file.
        if std::fs::metadata(&path)
            .map(|m| m.len() == 0)
            .unwrap_or(false)
        {
            self.open_empty_file_placeholder(path);
            return;
        }
        // User-extensible "Open as text" override: if the file's extension is
        // on `settings.text_mode_extensions`, route through TextReader before
        // consulting the format registry. This lets users force unfamiliar
        // log/config extensions to render as raw text instead of failing.
        let ext_lc = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase());
        let force_text = ext_lc
            .as_deref()
            .map(|e| {
                self.settings
                    .text_mode_extensions
                    .iter()
                    .any(|u| u.eq_ignore_ascii_case(e))
            })
            .unwrap_or(false);
        // Opt-in malformed-file repair: probe CSV/TSV files for encoding /
        // delimiter / structure problems and, if found, raise the interactive
        // repair prompt instead of loading. Computed via a short-lived borrow
        // so the `&mut self` call below doesn't conflict with the reader
        // binding. Skipped when the user forced text mode.
        let probe_name = if force_text {
            None
        } else {
            self.registry
                .reader_for_path(&path)
                .map(|r| r.name().to_string())
        };
        if let Some(ref name) = probe_name
            && self.maybe_offer_repair(&path, name)
        {
            return;
        }
        // A scanned PDF or a picture is read by text recognition: asked
        // about first without the models, else recognised in the
        // background and opened again when it is done.
        if matches!(probe_name.as_deref(), Some("PDF" | "Picture")) && self.intercept_scanned(&path)
        {
            return;
        }

        let text_reader: formats::text_reader::TextReader = formats::text_reader::TextReader;
        let reader: &dyn formats::FormatReader = if force_text {
            &text_reader
        } else {
            match self.registry.reader_for_path(&path) {
                Some(r) => r,
                None => {
                    self.status_message = Some((
                        dbmaster::i18n::t("msg.no_reader").replace(
                            "{file}",
                            &path
                                .file_name()
                                .map(|n| n.to_string_lossy().to_string())
                                .unwrap_or_default(),
                        ),
                        std::time::Instant::now(),
                    ));
                    return;
                }
            }
        };

        // An Excel sheet list needs names only. Keep the workbook open for
        // the subsequent reads so its shared strings and styles are parsed once.
        let tables = if reader.name() == "Excel" {
            let opened_stamp = file_stamp(&path);
            let workbook_binding = lead_file_binding(&path);
            let mut workbook = match formats::excel_reader::OpenExcelWorkbook::open(&path) {
                Ok(book) => book,
                Err(e) => {
                    self.status_message = Some((
                        dbmaster::i18n::t("msg.inspect_failed")
                            .replace("{error}", &format!("{e:#}")),
                        std::time::Instant::now(),
                    ));
                    return;
                }
            };
            let names = workbook.sheet_names();
            let cap = self.settings.excel_max_auto_sheets.max(1);
            if !names.is_empty() {
                if names.len() <= cap {
                    self.load_excel_sheets(&path, names, &mut workbook, true, workbook_binding);
                } else {
                    let selected = (0..names.len()).map(|i| i < cap).collect();
                    self.pending_sheet_picker = Some(super::state::SheetPickerState {
                        file_stamp: opened_stamp,
                        lead_file_binding: workbook_binding,
                        path,
                        sheet_names: names,
                        selected,
                        workbook: Some(Box::new(workbook)),
                    });
                }
                return;
            }
            Ok(None)
        } else {
            reader.list_tables(&path)
        };
        match tables {
            // Other sources that open all tables (such as HTML) use the
            // same auto-open limit and multi-select picker.
            Ok(Some(tables)) if reader.opens_all_tables() && !tables.is_empty() => {
                let names: Vec<String> = tables.into_iter().map(|t| t.name).collect();
                let cap = match reader.name() {
                    "Word" | "Writer" => self.settings.doc_max_auto_tables,
                    _ => self.settings.excel_max_auto_sheets,
                }
                .max(1);
                if names.len() <= cap {
                    // Read every sheet while the reader borrow is alive, then
                    // apply (apply_loaded_table needs `&mut self`).
                    let binding = lead_file_binding(&path);
                    let loaded = reader.read_tables(&path, &names);
                    for (name, res) in names.into_iter().zip(loaded) {
                        match res {
                            Ok(table) => {
                                self.apply_loaded_table_with(
                                    path.clone(),
                                    table,
                                    None,
                                    binding.clone(),
                                );
                                self.label_active_tab_sheet(name);
                            }
                            Err(e) => {
                                self.status_message = Some((
                                    dbmaster::i18n::t("msg.read_sheet_failed")
                                        .replace("{name}", &name)
                                        .replace("{error}", &format!("{e:#}")),
                                    std::time::Instant::now(),
                                ));
                            }
                        }
                    }
                } else {
                    let selected = (0..names.len()).map(|i| i < cap).collect();
                    self.pending_sheet_picker = Some(super::state::SheetPickerState {
                        path,
                        sheet_names: names,
                        selected,
                        workbook: None,
                        file_stamp: None,
                        lead_file_binding: None,
                    });
                }
                return;
            }
            Ok(Some(tables)) if tables.len() > 1 => {
                self.pending_table_picker = Some(ui::table_picker::TablePickerState {
                    path,
                    format_name: reader.name().to_string(),
                    tables,
                    selected: 0,
                    ticked: Default::default(),
                    visible_rows: self.settings.table_picker_visible_rows,
                });
                return;
            }
            Ok(Some(tables)) if tables.len() == 1 => {
                let name = tables[0].qualified_name();
                let binding = lead_file_binding(&path);
                match reader.read_table(&path, &name) {
                    Ok(table) => self.apply_loaded_table_with(path, table, None, binding),
                    Err(e) => {
                        self.fail_reload(&path.to_string_lossy());
                        self.status_message = Some((
                            dbmaster::i18n::t("msg.read_table_failed")
                                .replace("{error}", &format!("{e:#}")),
                            std::time::Instant::now(),
                        ));
                    }
                }
                return;
            }
            Ok(Some(_)) => {}
            Ok(None) => {}
            // A PDF or picture with no table (scanned pages, prose, a password)
            // gets a tab carrying the reason, which stays until dismissed and
            // can be copied: the scanned-page advice is long, and a status-bar
            // line vanishes before it can be read.
            Err(e) if matches!(reader.name(), "PDF" | "Picture") => {
                self.apply_loaded_table(path, DataTable::empty());
                self.tabs[self.active_tab].parse_error_banner = Some(format!("{e:#}"));
                return;
            }
            Err(e) => {
                self.fail_reload(&path.to_string_lossy());
                self.status_message = Some((
                    dbmaster::i18n::t("msg.inspect_failed").replace("{error}", &format!("{e:#}")),
                    std::time::Instant::now(),
                ));
                return;
            }
        }

        let format_name = reader.name().to_string();
        let file_len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if file_len >= BACKGROUND_LOAD_MIN_BYTES {
            self.start_background_read(path, format_name, force_text, open);
            return;
        }
        let binding = lead_file_binding(&path);
        let result = reader.read_file(&path).map(|table| (table, None, binding));
        self.finish_single_load(path, format_name, result);
    }

    /// Background the slow read so the window stays responsive. Re-resolve the
    /// reader inside the worker (FormatRegistry::new is cheap and IO-free) so we
    /// don't move a borrowed `&dyn FormatReader` across threads. Multi-table
    /// sources already returned earlier, so this is always a single read_file.
    /// The load passes (trim, headers, dates, numbers) run here too, right after
    /// the read: on millions of rows they take seconds, and on the UI thread
    /// those seconds were a frozen window.
    pub(crate) fn start_background_read(
        &mut self,
        path: std::path::PathBuf,
        format_name: String,
        force_text: bool,
        open: open_order::Open,
    ) {
        let (tx, rx) = std::sync::mpsc::channel();
        let worker_path = path.clone();
        let worker_format = format_name.clone();
        let switches = self.pass_switches();
        std::thread::spawn(move || {
            let registry = formats::FormatRegistry::new();
            let text_reader = formats::text_reader::TextReader;
            // Re-resolve the reader by name so neither `registry` nor
            // `text_reader` need to outlive the closure (both live for the
            // whole body, avoiding lifetime trouble with the two borrows).
            let binding = lead_file_binding(&worker_path);
            let result = if force_text {
                text_reader.read_file(&worker_path)
            } else {
                registry
                    .reader_by_name(&worker_format)
                    .unwrap_or(&text_reader)
                    .read_file(&worker_path)
            };
            let _ = tx.send(result.map(|mut table| {
                let passes = passes::run_load_passes(&mut table, switches);
                (table, Some(passes), binding)
            }));
        });
        self.pending_loads.push(super::state::PendingLoad {
            path,
            format_name,
            open,
            rx,
        });
    }

    /// Poll the background file-read workers (if any). On completion, apply the
    /// result; while one runs, keep repainting so the status-bar spinner
    /// animates and the window stays responsive.
    pub(crate) fn drive_pending_load(&mut self, ctx: &eframe::egui::Context) {
        if self.pending_loads.is_empty() {
            return;
        }
        for pending in std::mem::take(&mut self.pending_loads) {
            let result = match pending.rx.try_recv() {
                Ok(result) => result,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.pending_loads.push(pending);
                    continue;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Err(anyhow::anyhow!(dbmaster::i18n::t("gui.worker_stopped")))
                }
            };
            self.place_open(pending.open, |app| {
                app.finish_single_load(pending.path, pending.format_name, result)
            });
        }
        if self.pending_loads.is_empty() {
            self.restore_load_cap();
        } else {
            ctx.request_repaint();
        }
    }

    /// Apply the result of a single-table read (sync or backgrounded), with
    /// the load passes the reader thread already ran, if it did. On error,
    /// try a content-sniff reload, then a raw-text fallback, else show a status.
    pub(crate) fn finish_single_load(
        &mut self,
        path: std::path::PathBuf,
        format_name: String,
        result: anyhow::Result<SingleLoad>,
    ) {
        match result {
            Ok((table, passes, binding)) => {
                self.apply_loaded_table_with(path, table, passes, binding)
            }
            Err(e) => {
                if self.try_content_sniff_reload(&path, &format_name) {
                    return;
                }
                if format_is_text_fallback_eligible(&format_name) {
                    self.fallback_to_raw_text(path, format_name, e);
                } else {
                    self.fail_reload(&path.to_string_lossy());
                    self.status_message = Some((
                        dbmaster::i18n::t("msg.read_file_failed")
                            .replace("{error}", &format!("{e:#}")),
                        std::time::Instant::now(),
                    ));
                }
            }
        }
    }

    /// Record which table of a multi-table file the tab just filled holds, so
    /// the tab strip can tell three sheets of one workbook apart.
    fn label_active_tab_sheet(&mut self, name: String) {
        if let Some(tab) = self.tabs.get_mut(self.active_tab) {
            // A workbook sheet holding several tables offers them; the
            // reader noted them while it read the sheet.
            tab.sheet_tables = match (&tab.table.format_name, &tab.table.source_path) {
                (Some(format), Some(path)) if format == "Excel" => {
                    dbmaster::formats::excel_reader::tables_in_sheet(
                        std::path::Path::new(path),
                        &name,
                    )
                }
                _ => Vec::new(),
            };
            // What Excel hides: its rows came hidden in the table, its
            // columns are the tab's to hide, unless Excel hides every one: then all show.
            tab.excel_note = match (&tab.table.format_name, &tab.table.source_path) {
                (Some(format), Some(path)) if format == "Excel" => {
                    dbmaster::formats::excel_reader::layout_in_sheet(
                        std::path::Path::new(path),
                        &name,
                    )
                }
                _ => None,
            };
            if let Some(note) = &tab.excel_note {
                let mut hidden = tab.hidden_columns.clone();
                hidden.extend(note.hidden_cols.iter().copied());
                if hidden.len() < tab.table.col_count() {
                    tab.hidden_columns = hidden;
                }
            }
            if !tab.table.hidden_rows.is_empty() {
                tab.filter_dirty = true;
            }
            tab.sheet_name = Some(name);
        }
    }

    fn load_excel_sheets(
        &mut self,
        path: &std::path::Path,
        names: Vec<String>,
        workbook: &mut formats::excel_reader::OpenExcelWorkbook,
        automatic: bool,
        binding: Option<crate::app::state::LeadFileBinding>,
    ) {
        let mut first = None;
        for name in names {
            match workbook.read_sheet(&name) {
                Ok(table) => {
                    self.apply_loaded_table_with(path.to_owned(), table, None, binding.clone());
                    self.label_active_tab_sheet(name);
                    first.get_or_insert(self.active_tab);
                }
                Err(e) => {
                    let key = if automatic {
                        "msg.read_sheet_failed"
                    } else {
                        "msg.read_named_table_failed"
                    };
                    self.status_message = Some((
                        dbmaster::i18n::t(key)
                            .replace("{name}", &name)
                            .replace("{error}", &format!("{e:#}")),
                        std::time::Instant::now(),
                    ));
                }
            }
        }
        if automatic && let Some(index) = first {
            self.active_tab = index;
        }
    }

    pub(crate) fn open_picked_sheets(&mut self) {
        let Some(picker) = self.pending_sheet_picker.take() else {
            return;
        };
        let names: Vec<_> = picker
            .sheet_names
            .into_iter()
            .zip(picker.selected)
            .filter_map(|(name, selected)| selected.then_some(name))
            .collect();
        let Some(last_name) = names.last() else {
            return;
        };
        let path = picker.path;
        if let Some(mut workbook) = picker.workbook {
            let mut binding = picker.lead_file_binding;
            let current = lead_file_binding(&path);
            if picker.file_stamp.is_none()
                || file_stamp(&path) != picker.file_stamp
                || binding != current
            {
                binding = current;
                match formats::excel_reader::OpenExcelWorkbook::open(&path) {
                    Ok(current) => *workbook = current,
                    Err(e) => {
                        self.status_message = Some((
                            dbmaster::i18n::t("msg.read_named_table_failed")
                                .replace("{name}", &last_name)
                                .replace("{error}", &format!("{e:#}")),
                            std::time::Instant::now(),
                        ));
                        return;
                    }
                }
            }
            self.load_excel_sheets(&path, names, &mut workbook, false, binding);
        } else {
            for name in names {
                self.load_table(path.clone(), name, None);
            }
        }
    }

    pub(crate) fn load_table(
        &mut self,
        path: std::path::PathBuf,
        table_name: String,
        reader_name: Option<&str>,
    ) {
        self.load_tables(path, vec![table_name], reader_name);
    }

    /// The sheet banner's **Open as N tables**: each table found on the
    /// active tab's sheet in a tab of its own, then the sheet's tab closes
    /// unless it was changed.
    pub(crate) fn open_sheet_tables(&mut self) {
        let tab = &mut self.tabs[self.active_tab];
        let names = std::mem::take(&mut tab.sheet_tables);
        let (id, Some(path)) = (tab.id, tab.table.source_path.clone()) else {
            return;
        };
        if names.is_empty() {
            return;
        }
        // Read before the sheet's tab goes: a copy out of a protected zip
        // lives only as long as some tab holds it.
        self.load_tables(std::path::PathBuf::from(path), names, Some("Excel"));
        if let Some(idx) = self.tabs.iter().position(|t| t.id == id)
            && !self.tabs[idx].is_modified()
        {
            self.close_tab(idx);
        }
    }

    /// Load named tables of a multi-table source, one tab each, in order.
    pub(crate) fn load_tables(
        &mut self,
        path: std::path::PathBuf,
        table_names: Vec<String>,
        reader_name: Option<&str>,
    ) {
        // `reader_name` is the picker's own `format_name`. It matters for a
        // reader the path alone would never resolve to: a SQL dump lives in a
        // `.sql`, which by extension is plain text.
        let by_name = reader_name.and_then(|n| self.registry.reader_by_name(n));
        let reader = match by_name.or_else(|| self.registry.reader_for_path(&path)) {
            Some(r) => r,
            None => return,
        };
        if reader.name() == "DuckDB" && self.is_large_duckdb(&path) {
            self.start_large_duckdb_tables(path, table_names.into());
            return;
        }
        // ponytail: read on this thread, as a single pick always was; a
        // worker like `start_background_read` once many big tables at once
        // freeze the window for too long.
        let binding = lead_file_binding(&path);
        let loaded = reader.read_tables(&path, &table_names);
        for (table_name, result) in table_names.into_iter().zip(loaded) {
            match result {
                Ok(table) => {
                    self.apply_loaded_table_with(path.clone(), table, None, binding.clone());
                    self.label_active_tab_sheet(table_name);
                }
                Err(e) => {
                    self.fail_reload(&path.to_string_lossy());
                    self.status_message = Some((
                        dbmaster::i18n::t("msg.read_named_table_failed")
                            .replace("{name}", &table_name)
                            .replace("{error}", &format!("{e:#}")),
                        std::time::Instant::now(),
                    ));
                }
            }
        }
    }

    /// Wire a freshly-loaded `DataTable` into a tab and run all the post-load
    /// setup (raw-content load, view-mode pick, recent-files update, etc.).
    pub(crate) fn apply_loaded_table(&mut self, path: std::path::PathBuf, table: DataTable) {
        // Callers without pre-read provenance can display rows but cannot
        // bind the tab to a reusable template.
        self.apply_loaded_table_with(path, table, None, None);
    }

    /// Whether the active tab is the empty one a cloud file is still being
    /// read for, and `path` is not that file, nor what was unpacked from it.
    pub(crate) fn waits_for_another(&self, path: &std::path::Path) -> bool {
        self.tabs[self.active_tab].cloud_file.is_some()
            && !self.is_cloud_tab_of(self.active_tab, path)
    }

    /// [`Self::apply_loaded_table`] for a table the load passes already ran
    /// on (`Some`, the reader thread did it) or have yet to (`None`: a small
    /// or multi-table read, run here).
    fn apply_loaded_table_with(
        &mut self,
        path: std::path::PathBuf,
        table: DataTable,
        passes: Option<passes::LoadPasses>,
        lead_binding: Option<crate::app::state::LeadFileBinding>,
    ) {
        // Kept for the very end of this function: `path` itself is moved into
        // the tab on the way through.
        let loaded_path = path.clone();
        // A refresh of an open tab empties that tab so the check below
        // reuses it.
        if self.take_reload_slot(&path.to_string_lossy()) == super::refresh::ReloadSlot::Dropped {
            return;
        }
        if let Some(i) = self.waiting_tab(&path) {
            self.active_tab = i;
        }
        let current_empty = self.tabs[self.active_tab].table.col_count() == 0
            && !self.tabs[self.active_tab].is_modified()
            && !self.waits_for_another(&path);
        if !current_empty {
            let new_tab = TabState::new(self.settings.default_search_mode);
            self.tabs.push(new_tab);
            self.active_tab = self.tabs.len() - 1;
        }

        // Compressed-file provenance: stamp the original path + codec on the
        // tab and show the original name (`data.csv.gz`), not the temp's.
        // Claimed only when this apply is for the recorded temp path.
        self.tabs[self.active_tab].ask_filter_target = None;
        let mut unpacked = self.pending_compressed_origins.iter();
        let compressed_origin = unpacked
            .position(|(_, _, temp)| *temp == path)
            .map(|i| self.pending_compressed_origins.swap_remove(i))
            .map(|(original, codec, temp)| super::state::CompressedOrigin {
                original,
                codec,
                temp,
            });

        // A decrypted copy of a protected zip: the tab saves back into it.
        self.claim_protected_origin(self.active_tab, &path);

        {
            let tab = &mut self.tabs[self.active_tab];
            tab.compressed_origin = compressed_origin.clone();
            if let Some(o) = &compressed_origin {
                tab.custom_tab_label = o
                    .original
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string());
            }
            tab.table = table;
            // Not every reader stamps the file on its table (HTML and PDF
            // tables do not), and without it the tab is "Untitled" and Save
            // and Refresh have no file to go back to.
            if tab.table.source_path.is_none() {
                tab.table.source_path = Some(path.to_string_lossy().to_string());
            }
            // A Detect dates or picker answer still running copied the old
            // table's columns.
            tab.date_detect = None;
            tab.column_casts.clear();
            tab.table_state = TableViewState::default();
            if tab.table.row_count() > 0 && tab.table.col_count() > 0 {
                tab.table_state.selected_cell = Some((0, 0));
            }
            tab.file_rows_read = tab.table.row_offset + tab.table.row_count();
            // A re-read file may have changed under the old byte position.
            tab.csv_resume = Default::default();
            tab.chunk_casts.clear();
            tab.chunk_trim = false;
            tab.search_text.clear();
            tab.search_nav.reset();
            tab.filter_dirty = true;
            if tab.table.total_rows.is_some() {
                let loaded = tab.table.row_count();
                self.status_message = Some((
                    dbmaster::i18n::t("msg.loaded_scroll_more")
                        .replace("{n}", &ui::status_bar::format_number(loaded)),
                    std::time::Instant::now(),
                ));
                tab.bg_can_load_more = true;
                tab.bg_row_buffer = None;
                tab.bg_loading_done
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                tab.bg_file_exhausted
                    .store(false, std::sync::atomic::Ordering::Relaxed);
            } else {
                self.status_message = None;
                tab.bg_row_buffer = None;
                tab.bg_loading_done
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                tab.bg_can_load_more = false;
                tab.bg_file_exhausted
                    .store(false, std::sync::atomic::Ordering::Relaxed);
            }
            tab.raw_view_formatted = false;
            // Cleared here, set by the callers that opened a *named* table out
            // of a multi-table file (see `load_table`), so a reused tab cannot
            // keep the previous file's sheet name.
            tab.sheet_name = None;
            tab.excel_note = None;

            if tab.table.format_name.as_deref() == Some("CSV") {
                tab.csv_delimiter = formats::csv_reader::detect_delimiter(&path).unwrap_or(b',');
            } else if tab.table.format_name.as_deref() == Some("TSV") {
                tab.csv_delimiter = b'\t';
            }
            // Set again by the number pass when the file turns out European.
            tab.csv_decimal_comma = false;
            tab.csv_bom = matches!(tab.table.format_name.as_deref(), Some("CSV" | "TSV"))
                && starts_with_bom(&path);
            tab.csv_save_choice = None;
            tab.zone_answer = None;

            let file_size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            if self.settings.raw_view_allows(file_size) {
                tab.raw_content = raw_text(&path, &tab.table);
            } else {
                tab.raw_content = None;
            }
            tab.raw_content_original = tab.raw_content.clone();
            tab.raw_content_modified = false;
            tab.text_sync_hash = None;
            tab.raw_color_enabled = true;
            tab.raw_file_size = Some(file_size);
            tab.raw_perf_prompt_resolved = false;

            // A database dump opens as text on purpose, but text is not what
            // the person who double-clicked it wanted to see, and nothing else
            // mentions that the dump reader exists. Say so once, here, rather
            // than making `.sql` guess.
            if tab.table.format_name.as_deref() == Some("Text")
                && looks_like_sql_dump(tab.raw_content.as_deref())
            {
                self.status_message = Some((
                    dbmaster::i18n::t("sqldump.opened_as_text"),
                    std::time::Instant::now(),
                ));
            }

            // Reset any EPUB side-state - populated below for actual EPUB
            // files, cleared here so a non-EPUB tab can't inherit it on
            // reload. Textures aren't persisted across loads (they hold
            // GPU handles tied to the previous tab content).
            tab.epub_chapters_md.clear();
            tab.epub_chapter_titles.clear();
            tab.epub_image_bytes.clear();
            tab.epub_image_textures.clear();
            tab.notebook_outputs.clear();
            tab.notebook_textures.clear();
            tab.epub_active_chapter = 0;
            tab.epub_title = None;

            // Same reset for the GeoJSON side-state - empties out anything
            // a previous file on this tab might have left. The `walkers`
            // tile + memory boxes are dropped so the next Map render
            // creates fresh ones tied to the current egui context.
            tab.geojson_features.clear();
            tab.map_tiles = None;
            tab.map_tile_probe = None;
            tab.map_memory = None;
            tab.map_mode = self.settings.map_default_mode;

            if tab.table.format_name.as_deref() == Some("Markdown") {
                tab.view_mode = ViewMode::Markdown;
            } else if tab.table.format_name.as_deref() == Some("Jupyter Notebook") {
                // Second pass for the pictures: the table holds only their text.
                tab.notebook_outputs =
                    dbmaster::formats::jupyter_reader::read_output_parts(&path).unwrap_or_default();
                tab.view_mode = ViewMode::Notebook;
            } else if tab.table.format_name.as_deref() == Some("Text") {
                tab.view_mode = ViewMode::Raw;
            } else if tab.table.format_name.as_deref() == Some("EPUB") {
                // Read the chapter Markdown + image bytes from a second
                // pass over the file. The table view is still available
                // (paragraph-per-row) but the reading view is the default.
                if let Ok((_, extras)) = dbmaster::formats::epub_reader::read_with_extras(&path) {
                    tab.epub_chapters_md = extras.chapters_md;
                    tab.epub_chapter_titles = extras.chapter_titles;
                    tab.epub_image_bytes = extras.image_bytes;
                    tab.epub_title = extras.title;
                }
                tab.view_mode = ViewMode::EpubReader;
            } else if tab.table.format_name.as_deref() == Some("GeoJSON") {
                // Re-parse for `geo-types` geometries - the registry's
                // `read_file` only returned the table, so we make a second
                // pass to populate the Map view's side-state. The map
                // widget itself is initialised lazily in the view (it
                // needs the egui `Context`).
                if let Ok((_, extras)) =
                    dbmaster::formats::geojson_reader::read_with_features(&path)
                {
                    tab.geojson_features = extras.features;
                }
                tab.view_mode = ViewMode::Map;
            } else if tab.table.format_name.as_deref() == Some("Shapefile") {
                // Same second-pass shape as GeoJSON: the registry returned the
                // table, so re-read for the `geo-types` geometries the Map
                // view renders.
                if let Ok((_, features)) =
                    dbmaster::formats::shapefile_reader::read_with_features(&path)
                {
                    tab.geojson_features = features;
                }
                tab.view_mode = ViewMode::Map;
            } else if tab.table.format_name.as_deref() == Some("KML") {
                // Lines and polygons for the Map view, one per Placemark row.
                if let Ok((_, features)) = dbmaster::formats::kml_reader::read_with_features(&path)
                {
                    tab.geojson_features = features;
                }
                tab.view_mode = ViewMode::Map;
            } else {
                tab.view_mode = ViewMode::Table;
            }

            // An open editor stays open over the new file, queries and all
            // (Settings -> SQL), rather than vanishing with the empty tab it
            // was opened on. It docks: there is a table to see now. A view
            // with no room for the panel only hides it until the Table view.
            // A refresh is the same file again, so it changes nothing here.
            let refreshed = std::mem::take(&mut tab.is_reload_slot);
            let keep_panel = refreshed || (self.settings.sql_keep_open && tab.sql_panel_open);
            if !refreshed {
                if !self.settings.sql_keep_open {
                    tab.sql.query.clear();
                    tab.sql.file = None;
                }
                tab.sql.result = None;
                tab.sql.result_total = None;
                tab.sql.error = None;
                tab.sql_maximised = false;
                tab.sql_panel_open = keep_panel
                    || (self.settings.sql_panel_default_open && tab.view_mode == ViewMode::Table);
                tab.sql.focus_pending = tab.sql_panel_open;
            }

            // A PDF with scanned pages, or a picture: say which pages were
            // read from pictures, or not read, so the table never looks
            // more complete or more certain than it is.
            tab.parse_error_banner = dbmaster::formats::ocr::note(&path)
                .or_else(|| dbmaster::formats::log::unmatched_note(&tab.table));
            tab.json_value = None;
            tab.yaml_value = None;
            tab.json_tree_expanded.clear();
            tab.json_tree_rows = None;
            tab.json_nested_docs.clear();
            // A notebook is a JSON file too, so it gets the tree beside its
            // Notebook view.
            if matches!(
                tab.table.format_name.as_deref(),
                Some("JSON") | Some("JSONL") | Some("Jupyter Notebook")
            ) {
                if let Some(ref content) = tab.raw_content {
                    tab.json_value = serde_json::from_str(
                        &dbmaster::formats::json_reader::protect_long_numbers(content),
                    )
                    .ok();
                }
            } else if matches!(tab.table.format_name.as_deref(), Some("YAML"))
                && let Some(ref content) = tab.raw_content
            {
                tab.yaml_value = serde_yaml_ng::from_str::<serde_yaml_ng::Value>(content)
                    .ok()
                    .map(|v| dbmaster::formats::yaml_reader::yaml_to_json(&v));
            }
            // Initial view for structured-text formats (overrides the Table
            // default chosen above): a `.json` file opens as a collapsible tree
            // when it parsed, `.yml`/`.yaml`/`.toml`/`.xml` open as raw text.
            // All can still be switched via the View menu. JSONL stays tabular.
            // Gating JSON on `json_value.is_some()` keeps `view_mode` in sync
            // with `available_view_modes`, which only offers JsonTree when parsed.
            if tab.table.format_name.as_deref() == Some("JSON") && tab.json_value.is_some() {
                tab.view_mode = ViewMode::JsonTree;
                if !keep_panel {
                    tab.sql_panel_open = false;
                    tab.sql.focus_pending = false;
                }
            } else if matches!(
                tab.table.format_name.as_deref(),
                Some("YAML") | Some("TOML") | Some("XML")
            ) {
                tab.view_mode = ViewMode::Raw;
                if !keep_panel {
                    tab.sql_panel_open = false;
                    tab.sql.focus_pending = false;
                }
            }
            // Both trees share the depth+expand tracking fields, since only
            // one tree view is shown per tab at a time.
            let tree_root = tab.json_value.as_ref().or(tab.yaml_value.as_ref());
            tab.json_file_max_depth = tree_root
                .map(dbmaster::data::json_util::max_json_depth)
                .unwrap_or(0);
            tab.json_expand_depth = tab.json_file_max_depth;
            tab.json_expand_depth_str = tab.json_expand_depth.to_string();
            // Text, table and tree were all just read from the same file.
            tab.synced_view = (tab.view_mode, tab.compare_mode);

            self.add_recent_file(&path.to_string_lossy());
        }

        // Trim, clean headers, dates and numbers (each gated by its setting
        // but numbers), in that order: see `passes::run_load_passes`. The
        // date check only ever touches `Utf8` columns, so typed dates from
        // binary readers (Parquet, Arrow, SQLite, ...) are left as they are.
        let switches = self.pass_switches();
        let passes = passes.unwrap_or_else(|| {
            passes::run_load_passes(&mut self.tabs[self.active_tab].table, switches)
        });
        self.report_load_passes(self.active_tab, passes);

        // A title block above the real header leaves placeholder names; the
        // banner offers the row that looks like the header. Never applied here.
        let tab = &mut self.tabs[self.active_tab];
        tab.header_suggestion = if tab.db_origin.is_none() && tab.large.is_none() {
            dbmaster::data::header_rows::suggest(&tab.table)
        } else {
            None
        };

        // A dump is replayed statement by statement, and a statement that
        // would not run leaves rows or a whole table missing. Said once, here,
        // so every route into a dump (picker, Open as, Reopen as) reports it.
        if self.tabs[self.active_tab].table.format_name.as_deref() == Some("SQL dump")
            && let Some(text) = dbmaster::formats::sql_dump_reader::report_for(&loaded_path)
                .and_then(|r| r.banner())
        {
            self.tabs[self.active_tab].parse_error_banner = Some(text);
        }

        // What the tab believes is on disk. Every route that opens a file
        // lands here, reload included, so this is the one place it is taken.
        self.tabs[self.active_tab].file_stamp = file_stamp(&loaded_path);
        self.tabs[self.active_tab].lead_file_binding = lead_binding;

        // "Compare these files..." from a folder comparison: when this was
        // the left copy, compare it with the right one now that it is here.
        // Taken by whatever lands next, so
        // a left copy that never arrives (a failed read) cannot start a
        // compare when that file is opened again later. A `.gz` left copy
        // lands as its temp, hence the compressed original too.
        let landed_as = |left: &std::path::PathBuf| {
            *left == loaded_path
                || self.tabs[self.active_tab]
                    .compressed_origin
                    .as_ref()
                    .is_some_and(|o| o.original == *left)
        };
        let compare_landed = self
            .pending_pair_compare
            .as_ref()
            .is_some_and(|(left, _)| landed_as(left));
        let hit_landed = match &self.pending_hit {
            // A hit still waiting for its cloud download is left alone.
            Some(crate::app::multi_search::HitFocus {
                at: crate::app::multi_search::HitAt::Path(p),
                ..
            }) => Some(landed_as(p)),
            _ => None,
        };
        if let Some((_, right)) = self.pending_pair_compare.take()
            && compare_landed
        {
            self.begin_compare_with_path(right);
        }
        if let Some(landed) = hit_landed {
            self.focus_pending_hit(landed);
        }
    }

    /// Open an empty (0-byte) file as a placeholder tab. Skips the format
    /// dispatch path so readers don't surface "missing schema" errors on
    /// genuinely-empty files; renders ASCII art on the central panel instead.
    pub(crate) fn open_empty_file_placeholder(&mut self, path: std::path::PathBuf) {
        let current_empty = self.tabs[self.active_tab].table.col_count() == 0
            && !self.tabs[self.active_tab].is_modified()
            && !self.waits_for_another(&path);
        if !current_empty {
            let new_tab = TabState::new(self.settings.default_search_mode);
            self.tabs.push(new_tab);
            self.active_tab = self.tabs.len() - 1;
        }
        let tab = &mut self.tabs[self.active_tab];
        let mut blank = DataTable::empty();
        blank.source_path = Some(path.to_string_lossy().to_string());
        tab.file_stamp = file_stamp(&path);
        tab.table = blank;
        tab.table_state = TableViewState::default();
        tab.empty_file_placeholder = true;
        tab.view_mode = ViewMode::Table;
        tab.search_text.clear();
        tab.search_nav.reset();
        tab.filter_dirty = true;
        self.claim_protected_origin(self.active_tab, &path);
        self.status_message = Some((
            dbmaster::i18n::t("msg.file_empty").replace(
                "{name}",
                &path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.to_string_lossy().to_string()),
            ),
            std::time::Instant::now(),
        ));
    }
}

#[cfg(test)]
#[path = "mod_sql_dump_hint_tests.rs"]
mod sql_dump_hint_tests;

#[cfg(test)]
#[path = "mod_file_stamp_tests.rs"]
mod file_stamp_tests;

#[cfg(all(test, target_os = "linux"))]
#[path = "mod_file_dialog_probe_tests.rs"]
mod file_dialog_probe_tests;

#[cfg(test)]
#[path = "mod_parquet_chunk_tests.rs"]
mod parquet_chunk_tests;

#[cfg(test)]
#[path = "mod_notebook_views_tests.rs"]
mod notebook_views_tests;

#[cfg(test)]
#[path = "mod_multi_table_tests.rs"]
mod multi_table_tests;

#[cfg(test)]
#[path = "mod_doc_tables_tests.rs"]
mod doc_tables_tests;

#[cfg(test)]
#[path = "mod_xpt_qvd_tests.rs"]
mod xpt_qvd_tests;

#[cfg(test)]
fn wait_for_sheet_save(app: &mut OctaApp, index: usize) {
    let ctx = eframe::egui::Context::default();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while app.tabs[index].saving.is_some() {
        assert!(std::time::Instant::now() < until, "sheet write timed out");
        app.drive_save_jobs(&ctx);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
