//! Reopen the physical CSV/TSV record that supplied a confirmed match.
//! The table page, ranking ordinal and interpreted grid values are not proof.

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
    Control,
    delimited::{self, Binding, Position, Record},
    original_view,
};

const STALE: &str = "CSV/TSV source changed or was closed. Search again.";

pub(super) struct Candidate {
    position: Position,
    raw: Box<str>,
}

impl Candidate {
    pub(super) fn from_raw(position: Position, raw: &str) -> Option<Self> {
        (raw.len() <= 2048).then(|| Self {
            position,
            raw: raw.into(),
        })
    }

    pub(super) fn cost(&self) -> usize {
        64 + self.raw.len()
    }

    pub(super) fn bookmark(&self, source: &Arc<Binding>) -> Bookmark {
        Bookmark {
            source: Arc::clone(source),
            position: self.position,
            witness: delimited::digest(&self.raw),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Bookmark {
    source: Arc<Binding>,
    position: Position,
    witness: [u8; 32],
}

impl Bookmark {
    pub(super) fn decision_evidence(&self) -> (&Binding, [u8; 16], &[u8; 32]) {
        (
            &self.source,
            self.position.decision_locator(),
            &self.witness,
        )
    }

    pub(super) fn available(&self, tabs: &[TabState], id: Option<u64>) -> bool {
        source_current(tabs, id, &self.source)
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

fn source_open<'a>(
    tabs: &'a [TabState],
    id: Option<u64>,
    source: &Binding,
) -> Option<&'a TabState> {
    let tab = tabs.iter().find(|tab| Some(tab.id.0) == id)?;
    let (asked, pinned, _) = tab.lead_file_binding.as_ref()?;
    if tab.is_modified()
        || tab.holds_rows()
        || tab.protected_origin.is_some()
        || tab.db_origin.is_some()
        || tab.api_origin.is_some()
        || tab.cloud_origin.is_some()
        || tab.compressed_origin.is_some()
        || tab.table.source_path.as_deref().map(Path::new) != Some(asked.as_path())
        || pinned != source.canonical()
        || std::path::absolute(asked).as_deref().ok() != Some(source.asked())
    {
        return None;
    }
    let delimiter = match tab.table.format_name.as_deref() {
        Some("CSV") => Some(tab.csv_delimiter),
        Some("TSV") => Some(b'\t'),
        None if tab.large.is_some() => None,
        _ => return None,
    };
    source
        .matches_configuration(
            delimiter,
            tab.table.columns.iter().map(|column| column.name.as_str()),
        )
        .then_some(tab)
}

fn source_current(tabs: &[TabState], id: Option<u64>, source: &Binding) -> bool {
    if id.is_none() {
        return source.unchanged();
    }
    source_open(tabs, id, source).is_some_and(|tab| current(tab, source))
}

fn current(tab: &TabState, source: &Binding) -> bool {
    source.unchanged()
        && tab.file_stamp.is_some()
        && tab.file_stamp == crate::app::file_io::file_stamp(source.canonical())
        && tab
            .lead_file_binding
            .as_ref()
            .is_some_and(|(_, _, opened)| {
                // Alias-only tabs may preview the verified scan-through version;
                // recipient actions separately require a strong pre-load binding.
                opened
                    .as_ref()
                    .is_none_or(|version| version.check(source.canonical()).is_ok())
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
    tab: Option<u64>,
    source: Arc<Binding>,
    job: Option<Job>,
    pub(super) record: Option<Record>,
    checked: Instant,
}

impl Inspector {
    pub(super) fn start(
        tabs: &[TabState],
        tab: Option<u64>,
        bookmark: Bookmark,
        column: String,
    ) -> Result<Self> {
        ensure!(bookmark.available(tabs, tab), STALE);
        let source = Arc::clone(&bookmark.source);
        let control = Arc::new(Control::default());
        let worker_control = Arc::clone(&control);
        let task = spawn_local_fallible(move || bookmark.read_checked(&worker_control, &column));
        Ok(Self {
            tab,
            source,
            job: Some(Job { control, task }),
            record: None,
            checked: Instant::now(),
        })
    }

    pub(super) fn advance(&mut self, tabs: &[TabState], ctx: &egui::Context) -> Result<()> {
        if self.tab.is_some() {
            ensure!(source_open(tabs, self.tab, &self.source).is_some(), STALE);
        }
        if let Some(job) = &self.job {
            if let Some(result) = job.task.poll_result() {
                self.job = None;
                ensure!(source_current(tabs, self.tab, &self.source), STALE);
                self.record = Some(result.map_err(anyhow::Error::msg)?);
                self.checked = Instant::now();
            } else {
                ctx.request_repaint_after(Duration::from_millis(32));
            }
        } else {
            let interval = Duration::from_secs(1);
            if self.checked.elapsed() >= interval {
                ensure!(source_current(tabs, self.tab, &self.source), STALE);
                self.checked = Instant::now();
            }
            ctx.request_repaint_after(interval.saturating_sub(self.checked.elapsed()));
        }
        Ok(())
    }

    pub(super) fn show(&self, ctx: &egui::Context) -> bool {
        let notice = self.record.as_ref().and_then(|row| {
            (row.omitted > 0)
                .then(|| t("lead_delimited.omitted").replace("{count}", &row.omitted.to_string()))
        });
        original_view::show(
            ctx,
            "lead_delimited_original",
            t("lead_delimited.title"),
            super::file_label(self.source.canonical()),
            self.record.as_ref().map(|record| original_view::Preview {
                table: &record.table,
                matched: record.column,
            }),
            notice,
        )
    }
}
