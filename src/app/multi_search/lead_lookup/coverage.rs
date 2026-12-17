//! Coverage belongs to the submitted sources and actual scan phases, not the
//! ranked hit list. It records only relation names and statuses, no cell data.

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
};

use eframe::egui;
use dbmaster::i18n::t;

use super::{CheckedNative, Phase, SourceKey, file_label, origin::SourceVersion};

const MAX_DISPLAY_ROWS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Stage {
    Exact,
    Similar,
    Batch,
}

impl From<Phase> for Stage {
    fn from(phase: Phase) -> Self {
        match phase {
            Phase::Exact => Self::Exact,
            Phase::Similar | Phase::SameName => Self::Similar,
        }
    }
}

impl Stage {
    fn key(self) -> &'static str {
        match self {
            Self::Exact => "lead_coverage.exact",
            Self::Similar => "lead_coverage.similar",
            Self::Batch => "lead_coverage.batch",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum State {
    Queued,
    Running,
    Checked,
    Limited,
    Skipped,
    Failed,
    Interrupted,
    NotReached,
}

impl State {
    fn key(self) -> &'static str {
        match self {
            Self::Queued => "lead_coverage.queued",
            Self::Running => "lead_coverage.running",
            Self::Checked => "lead_coverage.checked",
            Self::Limited => "lead_coverage.limited",
            Self::Skipped => "lead_coverage.skipped",
            Self::Failed => "lead_coverage.failed",
            Self::Interrupted => "lead_coverage.interrupted",
            Self::NotReached => "lead_coverage.not_reached",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    Complete,
    Interrupted,
    Failed,
}

type Key = (SourceKey, Option<String>, Stage);

#[derive(Clone)]
struct Entry {
    title: String,
    state: State,
}

#[derive(Clone)]
struct DisplayRow {
    source: SourceKey,
    relation: Option<String>,
    stage: Stage,
    entry: Entry,
}

#[derive(Clone)]
enum NativeWatch {
    DuckDb(SourceVersion),
    Projected(CheckedNative),
}

struct View {
    rows: Vec<DisplayRow>,
    interrupted: bool,
    running: bool,
    truncated: bool,
}

#[derive(Default)]
struct Run {
    planned: BTreeMap<Key, Entry>,
    rows: BTreeMap<Key, Entry>,
    end: Option<End>,
    contact_stale: bool,
    native: BTreeMap<std::path::PathBuf, NativeWatch>,
    truncated: bool,
    view: Option<Arc<View>>,
}

impl Run {
    fn upsert(&mut self, key: Key, entry: Entry, plan: bool) {
        if self.end.is_some() {
            return;
        }
        if self.rows.len() == MAX_DISPLAY_ROWS && !self.rows.contains_key(&key) {
            self.truncated = true;
            return;
        }
        if plan {
            self.planned
                .entry(key.clone())
                .or_insert_with(|| entry.clone());
            self.rows.entry(key).or_insert(entry);
        } else {
            self.rows.insert(key, entry);
        }
    }
}

#[derive(Default)]
pub(super) struct Ledger(Mutex<Run>);

impl Ledger {
    fn change(&self, edit: impl FnOnce(&mut Run)) {
        if let Ok(mut run) = self.0.lock() {
            edit(&mut run);
            run.view = None;
        }
    }

    pub(super) fn native_plan(&self, stage: Stage, path: &Path) {
        self.change(|run| {
            run.upsert(
                (SourceKey::Native(path.into()), None, stage),
                Entry {
                    title: file_label(path),
                    state: State::Queued,
                },
                true,
            )
        });
    }

    pub(super) fn native_catalog(&self, stage: Stage, path: &Path, labels: &[String]) {
        let source = SourceKey::Native(path.into());
        let title = file_label(path);
        self.change(|run| {
            if run.end.is_some() {
                return;
            }
            let placeholder = (source.clone(), None, stage);
            if labels.is_empty() {
                run.upsert(
                    placeholder,
                    Entry {
                        title,
                        state: State::Skipped,
                    },
                    false,
                );
                return;
            }
            run.rows.remove(&placeholder);
            for table in labels {
                run.upsert(
                    (source.clone(), Some(table.clone()), stage),
                    Entry {
                        title: title.clone(),
                        state: State::Queued,
                    },
                    false,
                );
            }
        });
    }

    pub(super) fn native_table(&self, stage: Stage, path: &Path, table: &str, state: State) {
        self.change(|run| {
            run.upsert(
                (SourceKey::Native(path.into()), Some(table.into()), stage),
                Entry {
                    title: file_label(path),
                    state,
                },
                false,
            )
        });
    }

    pub(super) fn native_begin(&self, stage: Stage, path: &Path) {
        self.change(|run| {
            run.upsert(
                (SourceKey::Native(path.into()), None, stage),
                Entry {
                    title: file_label(path),
                    state: State::Running,
                },
                false,
            )
        });
    }

    pub(super) fn native_failure(&self, stage: Stage, path: &Path) {
        self.change(|run| {
            if run.end.is_some() {
                return;
            }
            let source = SourceKey::Native(path.into());
            let mut has_failure = false;
            for ((file, _, phase), row) in &mut run.rows {
                if source == *file && stage == *phase {
                    if row.state == State::Running {
                        row.state = State::Failed;
                    }
                    has_failure |= row.state == State::Failed;
                }
            }
            if !has_failure {
                run.upsert(
                    (source, None, stage),
                    Entry {
                        title: file_label(path),
                        state: State::Failed,
                    },
                    false,
                );
            }
        });
    }

    pub(super) fn loaded_plan(&self, stage: Stage, id: u64, title: &str) {
        self.change(|run| {
            run.upsert(
                (SourceKey::Loaded(id), None, stage),
                Entry {
                    title: title.into(),
                    state: State::Queued,
                },
                true,
            )
        });
    }

    pub(super) fn loaded(&self, stage: Stage, id: u64, state: State) {
        self.change(|run| {
            if run.end.is_none()
                && let Some(entry) = run.rows.get_mut(&(SourceKey::Loaded(id), None, stage))
                && entry.state != State::Failed
            {
                entry.state = state;
            }
        });
    }

    pub(super) fn invalidate(&self, source: &SourceKey) {
        self.change(|run| {
            if run.end == Some(End::Interrupted) {
                return;
            }
            run.contact_stale = true;
            for ((id, _, _), row) in &mut run.rows {
                if id == source
                    && matches!(row.state, State::Checked | State::Limited | State::Running)
                {
                    row.state = State::Failed;
                }
            }
        });
    }

    fn watch(&self, path: &Path, witness: NativeWatch) {
        self.change(|run| {
            if run.end.is_none() && run.native.len() < MAX_DISPLAY_ROWS {
                run.native.entry(path.into()).or_insert(witness);
            }
        });
    }

    pub(super) fn watch_duckdb(&self, path: &Path, stamp: &SourceVersion) {
        self.watch(path, NativeWatch::DuckDb(stamp.clone()));
    }

    pub(super) fn watch_projected(&self, binding: &CheckedNative) {
        self.watch(binding.canonical(), NativeWatch::Projected(binding.clone()));
    }

    // Only the UI's later check may withdraw a completed scan from an
    // interrupted result. A late worker update must never turn it green.
    pub(super) fn mark_stale(&self, source: &SourceKey) {
        self.change(|run| {
            run.contact_stale = true;
            for ((id, _, _), row) in &mut run.rows {
                if id == source && matches!(row.state, State::Checked | State::Limited) {
                    row.state = State::Failed;
                }
            }
        });
    }

    /// Every retained source that could contain a competing observation
    /// must have completed its relevant mapped fields on a trusted version.
    pub(super) fn deny_contact(&self) {
        self.change(|run| run.contact_stale = true);
    }

    pub(super) fn permits_contact(&self, selected: &std::collections::BTreeSet<SourceKey>) -> bool {
        self.0.lock().is_ok_and(|run| {
            run.end == Some(End::Complete)
                && !run.truncated
                && !run.contact_stale
                && !selected.is_empty()
                && selected
                    .iter()
                    .all(|source| run.planned.keys().any(|(key, _, _)| key == source))
                && run.rows.values().any(|entry| entry.state == State::Checked)
                && run.rows.iter().all(|((source, _, _), entry)| {
                    matches!(entry.state, State::Checked | State::Skipped)
                        && match source {
                            SourceKey::Native(path) => run.native.contains_key(path),
                            SourceKey::Loaded(_) => true,
                        }
                })
        })
    }

    pub(super) fn refresh_native(&self) {
        let watches = self
            .0
            .lock()
            .ok()
            .map(|run| run.native.clone())
            .unwrap_or_default();
        for (path, witness) in watches {
            let unchanged = match witness {
                NativeWatch::DuckDb(stamp) => stamp.check(&path).is_ok(),
                NativeWatch::Projected(binding) => binding.unchanged(),
            };
            if !unchanged {
                self.mark_stale(&SourceKey::Native(path.clone()));
                self.change(|run| {
                    run.native.remove(&path);
                });
            }
        }
    }

    pub(super) fn restart(&self) {
        self.change(|run| {
            if run.end.is_none() {
                run.rows = run.planned.clone();
                run.native.clear();
                run.contact_stale = false;
            }
        });
    }

    pub(super) fn complete(&self) {
        self.seal(End::Complete);
    }

    pub(super) fn fail(&self) {
        self.seal(End::Failed);
    }

    pub(super) fn abort(&self) {
        self.seal(End::Interrupted);
    }

    fn seal(&self, end: End) {
        self.change(|run| {
            if run.end.is_some() {
                return;
            }
            run.end = Some(end);
            for row in run.rows.values_mut() {
                row.state = match row.state {
                    State::Queued => State::NotReached,
                    State::Running if end == End::Interrupted => State::Interrupted,
                    State::Running => State::Failed,
                    finished => finished,
                };
            }
        });
    }

    fn view(&self) -> Option<Arc<View>> {
        let mut run = self.0.lock().ok()?;
        if run.view.is_none() {
            run.view = Some(Arc::new(View {
                rows: run
                    .rows
                    .iter()
                    .map(|((source, relation, stage), entry)| DisplayRow {
                        source: source.clone(),
                        relation: relation.clone(),
                        stage: *stage,
                        entry: entry.clone(),
                    })
                    .collect(),
                interrupted: run.end == Some(End::Interrupted),
                running: run.end.is_none(),
                truncated: run.truncated,
            }));
        }
        run.view.clone()
    }
}

pub(super) fn render(ui: &mut egui::Ui, ledger: Option<&Ledger>) {
    let Some(ledger) = ledger else { return };
    egui::CollapsingHeader::new(t("lead_coverage.title"))
        .id_salt("lead_phase_coverage")
        .show(ui, |ui| {
            let Some(view) = ledger.view() else { return };
            if view.running {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(100));
            }
            if view.interrupted {
                ui.label(t("lead_coverage.cancelled"));
            }
            if view.truncated {
                ui.label(t("lead_coverage.limit"));
            }
            let row_height = ui.text_style_height(&egui::TextStyle::Small);
            egui::ScrollArea::vertical()
                .id_salt("lead_coverage_rows")
                .max_height(155.0)
                .show_rows(ui, row_height, view.rows.len(), |ui, range| {
                    for row in &view.rows[range] {
                        let relation = row
                            .relation
                            .as_ref()
                            .map_or_else(String::new, |name| format!(" / {name}"));
                        let title = format!(
                            "{}{relation} | {}: {}",
                            row.entry.title,
                            t(row.stage.key()),
                            t(row.entry.state.key())
                        );
                        let full = match &row.source {
                            SourceKey::Native(path) => format!("{title}\n{}", path.display()),
                            SourceKey::Loaded(_) => title.clone(),
                        };
                        ui.add(egui::Label::new(egui::RichText::new(title).small()).truncate())
                            .on_hover_text(full);
                    }
                });
        })
        .header_response
        .on_hover_text(t("lead_coverage.hint"));
}

#[cfg(test)]
#[path = "coverage_tests.rs"]
mod tests;
