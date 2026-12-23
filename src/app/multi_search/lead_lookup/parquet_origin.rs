//! An original Parquet cell is addressed in its physical row group and
//! fenced by the version of the file that supplied the match.

use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use eframe::egui;
use dbmaster::i18n::t;

use crate::app::{
    pushdown::{ServerTask, spawn_local_fallible},
    state::TabState,
};

use super::{
    Control, original_view,
    parquet_source::{self, Cell, Position, Record},
};

enum Raw {
    Text(Box<str>),
    Signed(i64),
    Unsigned(u64),
}

pub(super) struct Candidate {
    position: Position,
    raw: Raw,
}

impl Candidate {
    pub(super) fn from_cell(position: Position, cell: Cell<'_>) -> Option<Self> {
        let raw = match cell {
            Cell::Text(text) if text.len() <= 2048 => Raw::Text(text.into()),
            Cell::Signed(value) => Raw::Signed(value),
            Cell::Unsigned(value) => Raw::Unsigned(value),
            _ => return None,
        };
        Some(Self { position, raw })
    }

    pub(super) fn cost(&self) -> usize {
        64 + match &self.raw {
            Raw::Text(text) => text.len(),
            _ => 0,
        }
    }

    pub(super) fn bookmark(&self, source: &Arc<parquet_source::Binding>) -> Bookmark {
        let cell = match &self.raw {
            Raw::Text(text) => Cell::Text(text),
            Raw::Signed(value) => Cell::Signed(*value),
            Raw::Unsigned(value) => Cell::Unsigned(*value),
        };
        Bookmark {
            source: Arc::clone(source),
            position: self.position,
            witness: parquet_source::digest(cell).expect("bounded supported source cell"),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Bookmark {
    source: Arc<parquet_source::Binding>,
    position: Position,
    witness: [u8; 32],
}

impl Bookmark {
    #[cfg(unix)]
    pub(super) fn decision_evidence(&self) -> (&parquet_source::Binding, Position, &[u8; 32]) {
        (&self.source, self.position, &self.witness)
    }

    pub(super) fn available(&self, tabs: &[TabState]) -> bool {
        source_open(tabs, &self.source) && self.source.unchanged()
    }

    pub(super) fn same_record(&self, other: &Self) -> bool {
        self.position == other.position && self.source.same_version(&other.source)
    }

    pub(super) fn same_witness(&self, other: &Self) -> bool {
        self.same_record(other) && self.witness == other.witness
    }

    pub(super) fn read_checked(&self, control: &Control, column: &str) -> Result<Record> {
        let row = self.source.read_record(control, self.position, column)?;
        ensure!(
            row.witness == self.witness,
            "Original cell changed. Search again."
        );
        Ok(row)
    }
}

fn source_open(tabs: &[TabState], binding: &parquet_source::Binding) -> bool {
    tabs.iter().any(|tab| {
        tab.protected_origin.is_none()
            && tab
                .table
                .source_path
                .as_deref()
                .is_some_and(|path| dbmaster::data::same_file(Path::new(path), binding.canonical()))
    })
}

struct Job {
    control: Arc<Control>,
    task: ServerTask<Record>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.control.stop();
    }
}

pub(super) struct Inspector {
    source: Arc<parquet_source::Binding>,
    job: Option<Job>,
    pub(super) record: Option<Record>,
    checked: Instant,
    standalone: bool,
}

impl Inspector {
    pub(super) fn start(
        tabs: &[TabState],
        bookmark: Bookmark,
        column: String,
        standalone: bool,
    ) -> Result<Self> {
        ensure!(
            if standalone {
                bookmark.source.unchanged()
            } else {
                bookmark.available(tabs)
            },
            "Parquet source changed or was closed. Search again."
        );
        let source = Arc::clone(&bookmark.source);
        let control = Arc::new(Control::default());
        let worker_control = Arc::clone(&control);
        let task = spawn_local_fallible(move || bookmark.read_checked(&worker_control, &column));
        Ok(Self {
            source,
            job: Some(Job { control, task }),
            record: None,
            checked: Instant::now(),
            standalone,
        })
    }

    pub(super) fn advance(&mut self, tabs: &[TabState], ctx: &egui::Context) -> Result<()> {
        ensure!(
            self.standalone || source_open(tabs, &self.source),
            "Source database is no longer open."
        );
        if let Some(job) = &self.job {
            if let Some(result) = job.task.poll_result() {
                self.job = None;
                ensure!(
                    self.source.unchanged(),
                    "Parquet source changed. Search again."
                );
                self.record = Some(result.map_err(anyhow::Error::msg)?);
                self.checked = Instant::now();
            } else {
                ctx.request_repaint_after(Duration::from_millis(32));
            }
        } else {
            let interval = Duration::from_secs(1);
            if self.checked.elapsed() >= interval {
                ensure!(
                    self.source.unchanged(),
                    "Parquet source changed. Search again."
                );
                self.checked = Instant::now();
            }
            ctx.request_repaint_after(interval.saturating_sub(self.checked.elapsed()));
        }
        Ok(())
    }

    pub(super) fn show(&self, ctx: &egui::Context) -> bool {
        let notice = self.record.as_ref().and_then(|row| {
            (row.omitted > 0)
                .then(|| t("lead_parquet.omitted").replace("{count}", &row.omitted.to_string()))
        });
        original_view::show(
            ctx,
            "lead_parquet_original",
            t("lead_parquet.title"),
            super::file_label(self.source.canonical()),
            self.record.as_ref().map(|record| original_view::Preview {
                table: &record.table,
                matched: record.column,
            }),
            notice,
        )
    }
}
