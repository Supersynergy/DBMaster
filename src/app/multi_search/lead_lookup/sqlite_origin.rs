//! SQLite navigation is based on a typed key, not on the projected scan slot.
//! Keep raw cell/key evidence private to search and validate again on demand.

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

use super::{Control, original_view, sqlite};

pub(super) struct Candidate {
    key: Arc<sqlite::RowKey>,
    raw: Box<str>,
    integer: bool,
}

impl Candidate {
    pub(super) fn new(key: Arc<sqlite::RowKey>, raw: &str, integer: bool) -> Self {
        Self {
            key,
            raw: raw.into(),
            integer,
        }
    }

    pub(super) fn cost(&self) -> usize {
        self.key.byte_len() + self.raw.len() + 64
    }

    pub(super) fn bookmark(&self, source: &Arc<sqlite::Binding>, relation: &str) -> Bookmark {
        Bookmark {
            source: Arc::clone(source),
            relation: relation.into(),
            key: Arc::clone(&self.key),
            witness: sqlite::digest(&self.raw, self.integer),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Bookmark {
    source: Arc<sqlite::Binding>,
    relation: String,
    key: Arc<sqlite::RowKey>,
    witness: [u8; 32],
}

impl Bookmark {
    pub(super) fn same_record(&self, other: &Self) -> bool {
        self.relation == other.relation
            && self.source.same_version(&other.source)
            && self.key == other.key
    }

    pub(super) fn same_witness(&self, other: &Self) -> bool {
        self.same_record(other) && self.witness == other.witness
    }

    pub(super) fn decision_evidence(&self) -> (&sqlite::Binding, [u8; 32], &[u8; 32]) {
        (&self.source, self.key.decision_digest(), &self.witness)
    }

    pub(super) fn available(&self, tabs: &[TabState]) -> bool {
        source_open(tabs, &self.source) && self.source.unchanged()
    }

    pub(super) fn read_checked(&self, control: &Control, column: &str) -> Result<sqlite::Record> {
        let row = self
            .source
            .read_record(control, &self.relation, &self.key, column)?;
        ensure!(
            row.witness == self.witness,
            "Original cell changed. Search again."
        );
        Ok(row)
    }
}

fn source_path(tab: &TabState) -> Option<&Path> {
    if tab.protected_origin.is_some() {
        return None;
    }
    tab.table.source_path.as_deref().map(Path::new)
}

fn source_open(tabs: &[TabState], source: &sqlite::Binding) -> bool {
    tabs.iter()
        .any(|tab| source_path(tab).is_some_and(|p| dbmaster::data::same_file(p, source.canonical())))
}

struct Job {
    control: Arc<Control>,
    task: ServerTask<sqlite::Record>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.control.stop();
    }
}

pub(super) struct Inspector {
    source: Arc<sqlite::Binding>,
    relation: String,
    job: Option<Job>,
    pub(super) record: Option<sqlite::Record>,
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
            standalone || source_open(tabs, &bookmark.source),
            "Source database is no longer open."
        );
        ensure!(
            bookmark.source.unchanged(),
            "SQLite source changed. Search again."
        );
        let source = Arc::clone(&bookmark.source);
        let relation = bookmark.relation.clone();
        let control = Arc::new(Control::default());
        let worker_control = Arc::clone(&control);
        let task = spawn_local_fallible(move || bookmark.read_checked(&worker_control, &column));
        Ok(Self {
            source,
            relation,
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
                    "SQLite source changed. Search again."
                );
                self.record = Some(result.map_err(anyhow::Error::msg)?);
                self.checked = Instant::now();
            } else {
                ctx.request_repaint_after(Duration::from_millis(32));
            }
        } else {
            // Retract stale snapshots but avoid restatting SQLite sidecars on
            // every frame while the user is reading an unchanged record.
            let elapsed = self.checked.elapsed();
            if elapsed >= Duration::from_secs(1) {
                ensure!(
                    self.source.unchanged(),
                    "SQLite source changed. Search again."
                );
                self.checked = Instant::now();
            }
            ctx.request_repaint_after(
                Duration::from_secs(1).saturating_sub(self.checked.elapsed()),
            );
        }
        Ok(())
    }

    pub(super) fn show(&self, ctx: &egui::Context) -> bool {
        original_view::show(
            ctx,
            "lead_sqlite_original",
            t("lead_original.sqlite_title"),
            format!(
                "{} / {}",
                super::file_label(self.source.canonical()),
                self.relation
            ),
            self.record.as_ref().map(|record| original_view::Preview {
                table: &record.table,
                matched: record.column,
            }),
            None,
        )
    }
}
