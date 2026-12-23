//! Background counts for the Join dialog. Keep projected keys for exact
//! revalidation before applying a preview to live tabs.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use eframe::egui;
use dbmaster::data::join::{JoinCond, JoinCounts, JoinOp, JoinType, preview_two};
use dbmaster::data::{CellValue, DataTable};
use dbmaster::i18n::t;
use dbmaster::ui::control_row::{control_grid, control_row};

use crate::app::state::{JoinState, OctaApp, TabState};
use crate::app::tabs::TabId;

use super::resolve_conditions;

#[derive(Clone, PartialEq)]
pub(super) struct Plan {
    ids: [TabId; 2],
    stamps: [(usize, usize, usize, usize); 2],
    how: JoinType,
    keys: Vec<JoinCond>,
}

fn stamp(tab: &TabState) -> (usize, usize, usize, usize) {
    (
        tab.table.row_count(),
        tab.table.edits.len(),
        tab.table.undo_stack.len(),
        tab.table.redo_stack.len(),
    )
}

impl Plan {
    pub(super) fn from_draft(app: &OctaApp, draft: &JoinState) -> Result<Self, &'static str> {
        if draft.spatial.is_some()
            || draft.join_type == JoinType::AsOf
            || draft.conds.iter().any(|c| c.op != JoinOp::Eq)
        {
            return Err("join.preview_equal_only");
        }
        let left = &app.tabs[draft.left_tab];
        let right = &app.tabs[draft.right_tab];
        if left.id == right.id {
            return Err("join.same_tab");
        }
        if draft.conds.is_empty()
            || draft.conds.iter().any(|c| {
                c.left_col >= left.table.col_count() || c.right_col >= right.table.col_count()
            })
        {
            return Err("join.need_key");
        }
        if [left, right]
            .iter()
            .any(|tab| tab.large.is_some() || tab.bg_can_load_more || tab.source_has_more())
        {
            return Err("join.preview_complete");
        }
        Ok(Self {
            ids: [left.id, right.id],
            stamps: [stamp(left), stamp(right)],
            how: draft.join_type,
            keys: resolve_conditions(app, draft),
        })
    }

    fn capture(&self, left: &DataTable, right: &DataTable) -> Result<Inputs, String> {
        Ok(Inputs {
            left: project(left, self.keys.iter().map(|cond| cond.left_col.as_str()))?,
            right: project(right, self.keys.iter().map(|cond| cond.right_col.as_str()))?,
        })
    }
}

fn project<'a>(
    table: &DataTable,
    names: impl Iterator<Item = &'a str>,
) -> Result<DataTable, String> {
    // DuckDB's registration rejects names that differ only by ASCII case.
    // Refuse the same invalid schema even though only keys will be copied.
    let mut unique = std::collections::HashSet::new();
    for column in &table.columns {
        if !unique.insert(column.name.to_ascii_lowercase()) {
            return Err(format!("ambiguous join column {:?}", column.name));
        }
    }
    let cols = names
        .map(|name| {
            table
                .columns
                .iter()
                .position(|c| c.name == name)
                .ok_or_else(|| format!("join column {name:?} was not found"))
        })
        .collect::<Result<std::collections::BTreeSet<_>, _>>()?;
    Ok(DataTable {
        columns: cols.iter().map(|&i| table.columns[i].clone()).collect(),
        rows: (0..table.row_count())
            .map(|r| {
                cols.iter()
                    .map(|&c| table.get(r, c).cloned().unwrap_or(CellValue::Null))
                    .collect()
            })
            .collect(),
        ..DataTable::empty()
    })
}

fn exact_keys(snapshot: &DataTable, live: &DataTable) -> bool {
    if snapshot.row_count() != live.row_count() {
        return false;
    }
    snapshot.columns.iter().enumerate().all(|(sc, col)| {
        let Some(lc) = live
            .columns
            .iter()
            .position(|c| c.name == col.name && c.data_type == col.data_type)
        else {
            return false;
        };
        (0..snapshot.row_count()).all(|row| {
            let a = snapshot.get(row, sc).unwrap_or(&CellValue::Null);
            let b = live.get(row, lc).unwrap_or(&CellValue::Null);
            match (a, b) {
                (CellValue::Float(a), CellValue::Float(b)) => a.to_bits() == b.to_bits(),
                _ => a == b,
            }
        })
    })
}

struct Inputs {
    left: DataTable,
    right: DataTable,
}

struct Measured {
    counts: JoinCounts,
    inputs: Inputs,
}

#[derive(Default)]
struct Stop {
    cancelled: AtomicBool,
    interrupt: Mutex<Option<Arc<duckdb::InterruptHandle>>>,
}

impl Stop {
    fn install(&self, handle: Arc<duckdb::InterruptHandle>) -> anyhow::Result<()> {
        let mut slot = self.interrupt.lock().unwrap();
        if self.cancelled.load(Ordering::Acquire) {
            anyhow::bail!("join preview cancelled");
        }
        *slot = Some(handle);
        Ok(())
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(handle) = self.interrupt.lock().unwrap().as_ref() {
            handle.interrupt();
        }
    }
}

struct Pending {
    receiver: mpsc::Receiver<Result<Measured, String>>,
    stop: Arc<Stop>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

#[derive(Default)]
pub(crate) struct Preview {
    plan: Option<Plan>,
    pending: Option<Pending>,
    ready: Option<Measured>,
    problem: Option<String>,
}

impl Preview {
    pub(super) fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn reconcile(&mut self, plan: Option<&Plan>) {
        if self.plan.as_ref() != plan {
            *self = Self::default();
        }
        let Some(pending) = &self.pending else {
            return;
        };
        let result = match pending.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(t("join.preview_stale")),
        };
        self.pending = None;
        match result {
            Ok(result) => self.ready = Some(result),
            Err(error) => self.problem = Some(error),
        }
    }

    pub(super) fn start(
        &mut self,
        ctx: &egui::Context,
        plan: Plan,
        left: &DataTable,
        right: &DataTable,
    ) {
        if self.is_pending() {
            return;
        }
        self.plan = Some(plan.clone());
        self.ready = None;
        self.problem = None;
        let inputs = match plan.capture(left, right) {
            Ok(inputs) => inputs,
            Err(error) => {
                self.problem = Some(error);
                return;
            }
        };
        let (send, receiver) = mpsc::sync_channel(1);
        let stop = Arc::new(Stop::default());
        let worker_stop = Arc::clone(&stop);
        let ctx = ctx.clone();
        let worker = std::thread::Builder::new()
            .name("join-preview".into())
            .spawn(move || {
                let result = preview_two(
                    &inputs.left,
                    &inputs.right,
                    &plan.keys,
                    plan.how,
                    |handle| worker_stop.install(handle),
                )
                .map(|counts| Measured { counts, inputs })
                .map_err(|error| format!("{error:#}"));
                let _ = send.send(result);
                ctx.request_repaint();
            });
        match worker {
            Ok(_) => self.pending = Some(Pending { receiver, stop }),
            Err(error) => self.problem = Some(error.to_string()),
        }
    }

    /// A cheap stamp guides rendering; before Apply compare the actual keys
    /// (edit overlays included) to guard even against same-stamp changes.
    pub(super) fn verify(
        &self,
        plan: Result<Plan, &'static str>,
        left: &DataTable,
        right: &DataTable,
    ) -> Result<(), String> {
        if let Some(ready) = &self.ready
            && (self.plan.as_ref() != plan.as_ref().ok()
                || !exact_keys(&ready.inputs.left, left)
                || !exact_keys(&ready.inputs.right, right))
        {
            return Err(t("join.preview_stale"));
        }
        Ok(())
    }
}

pub(super) fn show(ui: &mut egui::Ui, preview: &Preview) {
    if preview.is_pending() {
        control_row(ui, |ui| {
            ui.spinner();
            ui.weak(t("loadall.counting"));
        });
    }
    if let Some(message) = &preview.problem {
        dbmaster::ui::settings::draw_result_message(ui, false, message);
    }
    let Some(ready) = &preview.ready else {
        return;
    };
    let counts = ready.counts;
    let result = label("join.preview_rows", counts.result_rows);
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.label(egui::RichText::new(result).strong());
        control_grid(ui, "join_preview_counts", |ui| {
            ui.label("");
            ui.label(t("joindiag.left"));
            ui.label(t("joindiag.right"));
            ui.end_row();
            for (label, l, r) in [
                (
                    "join.preview_unmatched",
                    counts.left_unmatched,
                    counts.right_unmatched,
                ),
                (
                    "join.preview_duplicates",
                    counts.left_duplicate_keys,
                    counts.right_duplicate_keys,
                ),
            ] {
                ui.label(t(label));
                ui.label(number(l));
                ui.label(number(r));
                ui.end_row();
            }
        });
        if counts.many_to_many_keys > 0 {
            ui.label(label("join.preview_many", counts.many_to_many_keys));
        }
    });
}

pub(super) fn label(key: &str, n: u128) -> String {
    t(key).replace("{count}", &number(n))
}

fn number(n: u128) -> String {
    usize::try_from(n)
        .map(dbmaster::ui::status_bar::format_number)
        .unwrap_or_else(|_| n.to_string())
}
