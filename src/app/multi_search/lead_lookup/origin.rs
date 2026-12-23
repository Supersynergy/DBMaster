//! A result points to evidence, not a row number in the current view. Native
//! bookmarks are scoped to a file version; loaded rows must be uniquely
//! rediscovered after reorder. Neither path invokes a contact action.

use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use dbmaster::data::{CellValue, DataTable, ViewMode};
use sha2::{Digest, Sha256};

pub(super) use crate::app::native_source::{SourceVersion, open_native};
use crate::app::{state::TabState, tabs::TabId};

#[derive(Clone, Debug)]
pub(super) enum Anchor {
    Native {
        rowid: i64,
        digest: String,
        version: SourceVersion,
    },
    NestedNative {
        rowid: i64,
        digest: String,
        version: SourceVersion,
        field: super::nested_person::Field,
    },
    Loaded(LoadedAnchor),
    Sqlite(super::sqlite_origin::Bookmark),
    Parquet(super::parquet_origin::Bookmark),
    Jsonl(super::jsonl_origin::Bookmark),
    #[cfg(unix)]
    Delimited(super::delimited_origin::Bookmark),
    #[cfg(unix)]
    Xlsx(super::xlsx_origin::Bookmark),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct LoadedAnchor {
    /// Database row tags, when available, distinguish equal rows. A strict
    /// digest still checks the exact state that yielded the search result.
    tag: Option<i64>,
    digest: [u8; 32],
}

fn field(digest: &mut Sha256, tag: u8, bytes: &[u8], left: &mut usize) -> Option<()> {
    *left = left.checked_sub(1 + bytes.len())?;
    digest.update([tag]);
    digest.update(bytes.len().to_le_bytes());
    digest.update(bytes);
    Some(())
}

impl LoadedAnchor {
    pub(super) fn capture(table: &DataTable, row: usize) -> Option<Self> {
        // Bound synchronous work even when a cell contains a document or a
        // binary value. Oversize rows still have a Source tab action.
        let mut budget = 32_768;
        let mut digest = Sha256::new();
        for col in 0..table.col_count() {
            match table.get(row, col).unwrap_or(&CellValue::Null) {
                CellValue::Null => field(&mut digest, 0, &[], &mut budget)?,
                CellValue::Bool(v) => field(&mut digest, 1, &[*v as u8], &mut budget)?,
                CellValue::Int(v) => field(&mut digest, 2, &v.to_le_bytes(), &mut budget)?,
                CellValue::Float(v) => {
                    field(&mut digest, 3, &v.to_bits().to_le_bytes(), &mut budget)?
                }
                CellValue::String(v) => field(&mut digest, 4, v.as_bytes(), &mut budget)?,
                CellValue::Date(v) => field(&mut digest, 5, v.as_bytes(), &mut budget)?,
                CellValue::DateTime(v) => field(&mut digest, 6, v.as_bytes(), &mut budget)?,
                CellValue::Time(v) => field(&mut digest, 7, &v.to_le_bytes(), &mut budget)?,
                CellValue::Duration(v) => field(&mut digest, 8, &v.to_le_bytes(), &mut budget)?,
                CellValue::Binary(v) => field(&mut digest, 9, v, &mut budget)?,
                CellValue::Nested(v) => field(&mut digest, 10, v.as_bytes(), &mut budget)?,
            }
        }
        let tag = table
            .db_meta
            .as_ref()
            .and_then(|m| m.row_tags.get(row))
            .copied()
            .flatten();
        Some(Self {
            tag,
            digest: digest.finalize().into(),
        })
    }

    pub(super) fn matches(&self, table: &DataTable, row: usize) -> bool {
        if let Some(tag) = self.tag
            && table
                .db_meta
                .as_ref()
                .and_then(|m| m.row_tags.get(row))
                .copied()
                .flatten()
                != Some(tag)
        {
            return false;
        }
        Self::capture(table, row).as_ref() == Some(self)
    }
}

/// Detect changes while a bounded navigation scan is suspended between
/// frames. The original row is revalidated again before selection.
#[derive(PartialEq, Eq)]
struct ScanVersion {
    rows: usize,
    buffer: usize,
    edits: usize,
    undo: usize,
    redo: usize,
    offset: usize,
    headers: Vec<String>,
}

impl ScanVersion {
    fn of(t: &DataTable) -> Self {
        Self {
            rows: t.row_count(),
            buffer: t.rows.as_ptr() as usize,
            edits: t.edits.len(),
            undo: t.undo_stack.len(),
            redo: t.redo_stack.len(),
            offset: t.row_offset,
            headers: t.columns.iter().map(|c| c.name.clone()).collect(),
        }
    }
}

pub(super) struct LoadedJump {
    tab: TabId,
    column: String,
    anchor: LoadedAnchor,
    /// The matching cell's display form is a cheap prefilter. The row digest,
    /// rather than this snippet, is the evidence used for navigation.
    snippet: String,
    is_email: bool,
    version: ScanVersion,
    cursor: usize,
    found: Option<usize>,
}

impl LoadedJump {
    pub(super) fn new(
        tab: &TabState,
        column: String,
        anchor: LoadedAnchor,
        snippet: String,
        is_email: bool,
    ) -> Self {
        Self {
            tab: tab.id,
            column,
            anchor,
            snippet,
            is_email,
            version: ScanVersion::of(&tab.table),
            cursor: 0,
            found: None,
        }
    }

    pub(super) fn step(&mut self, tabs: &[TabState]) -> Result<Option<(usize, usize, usize)>> {
        let idx = tabs
            .iter()
            .position(|tab| tab.id == self.tab)
            .context("Source tab was closed.")?;
        let source = &tabs[idx];
        let table = &source.table;
        if source.protected_origin.is_some() || self.version != ScanVersion::of(table) {
            bail!("Source changed while locating the row. Search again.");
        }
        let mut columns = table
            .columns
            .iter()
            .enumerate()
            .filter(|(_, c)| c.name == self.column);
        let (col, _) = columns.next().context("Source column was removed.")?;
        if columns.next().is_some() {
            bail!("Source column is ambiguous. No row was selected.");
        }
        let start = Instant::now();
        while self.cursor < table.row_count() {
            let row = self.cursor;
            self.cursor += 1;
            let matches_cell = cell_matches(table, row, col, &self.snippet, self.is_email);
            if matches_cell && self.anchor.matches(table, row) {
                if self.found.replace(row).is_some() {
                    bail!("Identical source rows cannot be distinguished. No row was selected.");
                }
            }
            if start.elapsed() >= Duration::from_millis(3) {
                return Ok(None);
            }
        }
        let row = self
            .found
            .context("Original row changed or was removed. Search again.")?;
        if !self.anchor.matches(table, row) {
            bail!("Original row changed. Search again.");
        }
        Ok(Some((idx, row, col)))
    }
}

pub(super) fn cell_matches(
    table: &DataTable,
    row: usize,
    col: usize,
    snippet: &str,
    email: bool,
) -> bool {
    match table.get(row, col) {
        Some(CellValue::String(value)) => {
            let value = if email {
                value.trim_matches(super::loaded::email_space)
            } else {
                value
            };
            (email && value == snippet) || value.chars().take(256).eq(snippet.chars())
        }
        Some(CellValue::Int(value)) => value.to_string() == snippet,
        _ => false,
    }
}

pub(super) fn select_loaded(tab: &mut TabState, row: usize, col: usize) -> Result<()> {
    // Respect existing filters and hidden rows. A user can reveal the row
    // explicitly, but the jump never rewrites those settings.
    if tab.table.hidden_rows.contains(&row) {
        bail!("The original row is hidden in the source tab.");
    }
    let display = tab
        .filtered_rows
        .iter()
        .position(|&r| r == row)
        .context("The original row is outside the current view.")?;
    tab.view_mode = ViewMode::Table;
    tab.table_state.selected_rows.clear();
    tab.table_state.selected_cols.clear();
    tab.table_state.selected_cells.clear();
    tab.table_state.selection_anchor_display = None;
    tab.table_state.selected_cell = Some((row, col));
    tab.table_state.scroll_to_row(display);
    if col < tab.table_state.col_widths.len() {
        tab.table_state
            .set_scroll_x(tab.table_state.col_widths[..col].iter().sum());
    }
    Ok(())
}

pub(super) type DuckPage = (dbmaster::formats::large::LargeTable, DataTable, usize, usize);

pub(super) struct DuckInspector {
    path: std::path::PathBuf,
    source: String,
    version: SourceVersion,
    task: Option<crate::app::pushdown::ServerTask<(DataTable, usize)>>,
    pub(super) record: Option<(DataTable, usize)>,
    checked: Instant,
}

impl DuckInspector {
    pub(super) fn start(
        path: std::path::PathBuf,
        table: String,
        version: SourceVersion,
        locate: impl FnOnce() -> Result<DuckPage> + Send + 'static,
    ) -> Result<Self> {
        version.check(&path)?;
        let source = format!("{} / {table}", super::file_label(&path));
        let task = crate::app::pushdown::spawn_local_fallible(move || {
            let (_, page, row, matched) = locate()?;
            anyhow::ensure!(
                page.get(row, matched).is_some(),
                "Verified row is unavailable."
            );
            // Keep one verified record, not a loaded table or its paged handle.
            let mut record = DataTable::empty();
            record.rows.push(
                (0..page.col_count())
                    .map(|column| page.get(row, column).cloned().unwrap_or(CellValue::Null))
                    .collect(),
            );
            record.columns = page.columns;
            Ok((record, matched))
        });
        Ok(Self {
            path,
            source,
            version,
            task: Some(task),
            record: None,
            checked: Instant::now(),
        })
    }

    pub(super) fn advance(&mut self, ctx: &egui::Context) -> Result<()> {
        if let Some(task) = &self.task {
            if let Some(result) = task.poll_result() {
                self.task = None;
                self.version.check(&self.path)?;
                self.record = Some(result.map_err(anyhow::Error::msg)?);
                self.checked = Instant::now();
            } else {
                ctx.request_repaint_after(Duration::from_millis(32));
            }
        } else {
            let interval = Duration::from_secs(1);
            if self.checked.elapsed() >= interval {
                self.version.check(&self.path)?;
                self.checked = Instant::now();
            }
            ctx.request_repaint_after(interval.saturating_sub(self.checked.elapsed()));
        }
        Ok(())
    }

    pub(super) fn show(&self, ctx: &egui::Context) -> bool {
        super::original_view::show(
            ctx,
            "lead_duckdb_original",
            "DuckDB".into(),
            self.source.clone(),
            self.record
                .as_ref()
                .map(|(table, matched)| super::original_view::Preview {
                    table,
                    matched: *matched,
                }),
            None,
        )
    }
}
