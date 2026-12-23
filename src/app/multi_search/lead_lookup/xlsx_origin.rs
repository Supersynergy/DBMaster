//! Bound original rows from a native workbook search. A displayed ordinal,
//! a similarly named sheet or a matching value in another cell is not proof.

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
    Control, NativeKind, original_view,
    xlsx::{self, Binding, Cell, Record, Sheet},
};

const STALE: &str = "Excel source changed or was closed. Search again.";

pub(super) struct Candidate {
    row: u32,
    raw: Cell,
    cached_formula: bool,
}

impl Candidate {
    pub(super) fn from_cell(row: u32, cell: &Cell, cached_formula: bool) -> Option<Self> {
        match cell {
            Cell::Text(text) if text.len() <= 2048 => {}
            Cell::Integer(_) => {}
            _ => return None,
        }
        Some(Self {
            row,
            raw: cell.clone(),
            cached_formula,
        })
    }

    pub(super) fn cost(&self) -> usize {
        64 + match &self.raw {
            Cell::Text(text) => text.len(),
            _ => 0,
        }
    }

    pub(super) fn bookmark(
        &self,
        source: &Arc<Binding>,
        sheet: &Arc<Sheet>,
        logical_col: usize,
    ) -> Bookmark {
        Bookmark {
            source: Arc::clone(source),
            sheet: Arc::clone(sheet),
            row: self.row,
            column: logical_col,
            witness: xlsx::digest(&self.raw, self.cached_formula)
                .expect("bounded supported Excel cell"),
            cached_formula: self.cached_formula,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Bookmark {
    source: Arc<Binding>,
    sheet: Arc<Sheet>,
    row: u32,
    column: usize,
    witness: [u8; 32],
    cached_formula: bool,
}

impl Bookmark {
    pub(super) fn decision_evidence(&self) -> (&Binding, &str, u32, &[u8; 32]) {
        (&self.source, &self.sheet.name, self.row, &self.witness)
    }

    pub(super) fn available(&self, tabs: &[TabState]) -> bool {
        self.source.unchanged() && source_open(tabs, &self.source, false)
    }

    pub(super) fn contact_available(&self, tabs: &[TabState]) -> bool {
        self.literal() && self.source.unchanged() && source_open(tabs, &self.source, true)
    }

    pub(super) fn literal(&self) -> bool {
        !self.cached_formula
            && self
                .source
                .literal_coordinate(&self.sheet, self.row, self.column)
    }

    pub(super) fn same_record(&self, other: &Self) -> bool {
        self.row == other.row
            && self.sheet.name == other.sheet.name
            && self.source.same_version(&other.source)
    }

    pub(super) fn same_witness(&self, other: &Self) -> bool {
        self.same_record(other)
            && self.column == other.column
            && self.sheet == other.sheet
            && self.witness == other.witness
    }

    pub(super) fn read_checked(
        &self,
        control: &Control,
        sheet: &str,
        column: &str,
    ) -> Result<Record> {
        ensure!(
            self.sheet.name == sheet
                && self
                    .sheet
                    .columns
                    .get(self.column)
                    .is_some_and(|name| name == column),
            "Original sheet or field changed. Search again."
        );
        let row = self
            .source
            .read_record(control, &self.sheet, self.row, self.column)?;
        ensure!(
            row.witness == self.witness && row.cached_formula == self.cached_formula,
            "Original cell changed. Search again."
        );
        Ok(row)
    }
}

/// A worksheet other than the matching one can keep the workbook open.
/// Conversely an edit in any open tab for this workbook makes the on-disk
/// snapshot ineligible: its tab may hold a newer version of the same record.
fn source_open(tabs: &[TabState], binding: &Binding, require_direct: bool) -> bool {
    let source = binding.canonical();
    let mut open = false;
    for tab in tabs {
        let Some((asked, pinned, version)) = &tab.lead_file_binding else {
            continue;
        };
        if pinned != source || NativeKind::from_tab(tab, asked) != Some(NativeKind::Xlsx) {
            continue;
        }
        if tab.is_modified() || tab.holds_rows() {
            return false;
        }
        if tab.protected_origin.is_some()
            || tab.cloud_origin.is_some()
            || tab.api_origin.is_some()
            || tab.compressed_origin.is_some()
            || tab.db_origin.is_some()
            || tab.table.source_path.as_deref().map(Path::new) != Some(asked.as_path())
        {
            continue;
        }
        let current = asked.canonicalize().as_deref().ok() == Some(pinned.as_path())
            && tab.file_stamp.is_some()
            && tab.file_stamp == crate::app::file_io::file_stamp(pinned)
            && version
                .as_ref()
                .is_none_or(|version| version.check(pinned).is_ok());
        open |= current && (!require_direct || (asked == pinned && version.is_some()));
    }
    open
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
    source: Arc<Binding>,
    label: String,
    job: Option<Job>,
    pub(super) record: Option<Record>,
    checked: Instant,
    standalone: bool,
}

impl Inspector {
    pub(super) fn start(
        tabs: &[TabState],
        bookmark: Bookmark,
        sheet: String,
        column: String,
        standalone: bool,
    ) -> Result<Self> {
        ensure!(
            if standalone {
                bookmark.source.unchanged()
            } else {
                bookmark.available(tabs)
            },
            STALE
        );
        let source = Arc::clone(&bookmark.source);
        let label = format!(
            "{} / {} / #{}",
            super::file_label(source.canonical()),
            bookmark.sheet.name,
            bookmark.row + 1
        );
        let control = Arc::new(Control::default());
        let worker_control = Arc::clone(&control);
        let task =
            spawn_local_fallible(move || bookmark.read_checked(&worker_control, &sheet, &column));
        Ok(Self {
            source,
            label,
            job: Some(Job { control, task }),
            record: None,
            checked: Instant::now(),
            standalone,
        })
    }

    pub(super) fn advance(&mut self, tabs: &[TabState], ctx: &egui::Context) -> Result<()> {
        ensure!(
            self.standalone || source_open(tabs, &self.source, false),
            STALE
        );
        if let Some(job) = &self.job {
            if let Some(result) = job.task.poll_result() {
                self.job = None;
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
        let notice = self.record.as_ref().map(|record| {
            let mut messages = vec![t("lead_xlsx_original.saved")];
            if record.cached_formula {
                messages.push(t("lead_xlsx_original.cached_match"));
            }
            if record.omitted > 0 {
                messages.push(
                    t("lead_xlsx_original.omitted").replace("{count}", &record.omitted.to_string()),
                );
            }
            messages.join("\n")
        });
        original_view::show(
            ctx,
            "lead_xlsx_original",
            t("lead_xlsx_original.title"),
            self.label.clone(),
            self.record.as_ref().map(|record| original_view::Preview {
                table: &record.table,
                matched: record.column,
            }),
            notice,
        )
    }
}
