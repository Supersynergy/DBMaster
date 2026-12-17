use std::{path::Path, sync::Arc, time::{Duration, Instant}};

use anyhow::{Result, ensure};
use eframe::egui;
use dbmaster::data::{CellValue, ColumnInfo, DataTable};

use crate::app::{pushdown::{ServerTask, spawn_local_fallible}, state::TabState};

use super::{Control, jsonl::{self, Binding, Cell, Position}, original_view};

const STALE: &str = "JSON Lines source changed or was closed. Search again.";

pub(super) struct Candidate {
    position: Position,
    digest: [u8; 32],
}

impl Candidate {
    pub(super) fn new(position: Position, digest: [u8; 32]) -> Self {
        Self { position, digest }
    }

    pub(super) fn cost(&self) -> usize {
        std::mem::size_of::<Self>()
    }

    pub(super) fn bookmark(&self, source: &Arc<Binding>) -> Bookmark {
        Bookmark { source: Arc::clone(source), position: self.position, digest: self.digest }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Bookmark {
    source: Arc<Binding>,
    position: Position,
    digest: [u8; 32],
}

struct Record {
    table: DataTable,
    column: usize,
    omitted: usize,
}

impl Bookmark {
    pub(super) fn unchanged(&self) -> bool {
        self.source.unchanged()
    }

    fn read_checked(&self, control: &Control, column: &str) -> Result<Record> {
        let row = self.source.original(control, self.position, &self.digest)?;
        let mut table = DataTable::empty();
        let mut values = Vec::new();
        let mut column_index = None;
        let mut omitted = 0;
        let mut budget = 256 * 1024;
        for (name, value) in row {
            let matched = name == column;
            let value = match value {
                Cell::Text(text) | Cell::Integer(text) => CellValue::String(text),
                Cell::Null | Cell::Unsupported(_) if matched => anyhow::bail!(STALE),
                Cell::Null => CellValue::Null,
                Cell::Unsupported(raw) => CellValue::Nested(raw),
            };
            let size = name.len() + match &value {
                CellValue::String(text) | CellValue::Nested(text) => text.len(),
                _ => 0,
            };
            if !matched && (budget < size || values.len() >= 128) {
                omitted += 1;
                continue;
            }
            if matched {
                ensure!(size <= 64 * 1024, STALE);
                column_index = Some(values.len());
            }
            budget = budget.saturating_sub(size);
            table.columns.push(ColumnInfo { name, data_type: "Utf8".into() });
            values.push(value);
        }
        let column = column_index.ok_or_else(|| anyhow::anyhow!(STALE))?;
        table.rows.push(values);
        Ok(Record { table, column, omitted })
    }
}

fn open_tab(tabs: &[TabState], binding: &Binding) -> bool {
    tabs.iter().any(|tab| {
        tab.protected_origin.is_none()
            && !tab.is_modified() && !tab.holds_rows()
            && tab.lead_file_binding.as_ref().is_some_and(|(asked, pinned, _)| {
                Path::new(tab.table.source_path.as_deref().unwrap_or_default()) == asked
                    && pinned == binding.canonical()
                    && asked.canonicalize().as_deref().ok() == Some(pinned.as_path())
            })
    })
}

pub(super) struct Inspector {
    source: Arc<Binding>,
    task: Option<ServerTask<Record>>,
    control: Arc<Control>,
    record: Option<Record>,
    checked: Instant,
    standalone: bool,
}

impl Inspector {
    pub(super) fn start(tabs: &[TabState], bookmark: Bookmark, column: String, standalone: bool) -> Result<Self> {
        ensure!(bookmark.unchanged() && (standalone || open_tab(tabs, &bookmark.source)), STALE);
        let source = Arc::clone(&bookmark.source);
        let control = Arc::new(Control::default());
        let worker = Arc::clone(&control);
        let task = spawn_local_fallible(move || bookmark.read_checked(&worker, &column));
        Ok(Self { source, task: Some(task), control, record: None, checked: Instant::now(), standalone })
    }

    pub(super) fn advance(&mut self, tabs: &[TabState], ctx: &egui::Context) -> Result<()> {
        ensure!(self.standalone || open_tab(tabs, &self.source), STALE);
        if let Some(task) = &self.task {
            if let Some(result) = task.poll_result() {
                self.task = None;
                ensure!(self.source.unchanged(), STALE);
                self.record = Some(result.map_err(anyhow::Error::msg)?);
                self.checked = Instant::now();
            } else {
                ctx.request_repaint_after(Duration::from_millis(32));
            }
        } else {
            let interval = Duration::from_secs(1);
            if self.checked.elapsed() >= interval {
                ensure!(self.source.unchanged(), STALE);
                self.checked = Instant::now();
            }
            ctx.request_repaint_after(interval.saturating_sub(self.checked.elapsed()));
        }
        Ok(())
    }

    pub(super) fn show(&self, ctx: &egui::Context) -> bool {
        let notice = self.record.as_ref().and_then(|row| (row.omitted > 0).then(||
            dbmaster::i18n::t("lead_parquet.omitted").replace("{count}", &row.omitted.to_string())));
        original_view::show(
            ctx, "lead_jsonl_original",
            super::label(dbmaster::i18n::current_language() == "de", "JSONL-Originalzeile", "Original JSONL record").into(),
            super::file_label(self.source.canonical()),
            self.record.as_ref().map(|record| original_view::Preview {
                table: &record.table, matched: record.column,
            }),
            notice,
        )
    }
}

impl Drop for Inspector {
    fn drop(&mut self) {
        self.control.stop();
    }
}

#[cfg(test)]
pub(super) fn test_read(bookmark: &Bookmark, column: &str) -> Result<DataTable> {
    Ok(bookmark.read_checked(&Control::default(), column)?.table)
}
