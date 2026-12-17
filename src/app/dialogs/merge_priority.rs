//! An explicit review layer over an exact-key merge. Raising a source rank
//! proposes cell choices, never changes an input or chooses a row deletion.

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::SystemTime,
};

use eframe::egui;
use dbmaster::{
    data::merge_versions::{Conflict, ConflictKind, MergeResult},
    i18n::t,
    ui::control_row::{control_line, control_row},
};

use super::{CellValue, ColumnInfo, DataTable, MergeSource, OctaApp};
use crate::app::{slice_feed::RowsStamp, state::TabState, tabs::TabId};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
enum Identity {
    Tab(TabId),
    File(PathBuf),
}

#[derive(Clone, Eq, PartialEq)]
pub(super) struct Stamp {
    modified: SystemTime,
    length: u64,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl Stamp {
    fn read(path: &Path) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let m = fs::metadata(path).ok()?;
        m.is_file().then_some(Self {
            modified: m.modified().ok()?,
            length: m.len(),
            #[cfg(unix)]
            identity: (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()),
        })
    }
}

pub(super) enum Proof {
    Tab {
        id: TabId,
        rows: RowsStamp,
        undo: usize,
        pin: Arc<AtomicBool>,
        load: Arc<AtomicBool>,
        source: Option<String>,
        sheet: Option<String>,
    },
    File {
        asked: PathBuf,
        canonical: PathBuf,
        stamp: Stamp,
    },
}

fn complete(tab: &TabState) -> bool {
    tab.large.is_none()
        && !tab.source_has_more()
        && !tab.bg_can_load_more
        && tab.bg_row_buffer.is_none()
        && !tab.loading_all
        && tab.bg_loading_done.load(Ordering::Acquire)
        && tab.table.row_offset == 0
        && tab.api_origin.is_none()
        && tab.protected_origin.is_none()
        && tab.view_task.is_none()
        && tab.view_hold.is_none()
        && tab.view_settle.is_none()
        && tab
            .server_view
            .as_ref()
            .is_none_or(|v| v.filters.is_empty())
        && !tab.holds_rows()
        && !tab.raw_content_modified
        && tab.parse_error_banner.is_none()
        && !tab.needs_reload
        && !tab.is_chart_tab
}

fn safe_file(path: &Path) -> bool {
    // Database files go through their open tabs. Some format readers open
    // such files with write access or select an implicit table.
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "csv" | "tsv" | "parquet" | "parq" | "pq" | "xlsx" | "xlsm"
            )
        })
}

impl Proof {
    pub(super) fn capture_all(
        app: &OctaApp,
        sources: &[MergeSource],
    ) -> Result<Vec<Self>, &'static str> {
        let mut identities = HashSet::new();
        sources
            .iter()
            .map(|source| {
                let proof = match source {
                    MergeSource::Tab(i) => {
                        let tab = app.tabs.get(*i).ok_or("merge_priority.invalid_source")?;
                        if !complete(tab) {
                            return Err("merge_priority.incomplete");
                        }
                        Self::Tab {
                            id: tab.id,
                            rows: RowsStamp::of(&tab.table),
                            undo: tab.table.undo_stack.len(),
                            pin: tab.pin_related_history(),
                            load: Arc::clone(&tab.bg_loading_done),
                            source: tab.refresh_source(),
                            sheet: tab.sheet_name.clone(),
                        }
                    }
                    MergeSource::File(Some(path)) if safe_file(path) => {
                        let canonical = path
                            .canonicalize()
                            .map_err(|_| "merge_priority.invalid_source")?;
                        if !safe_file(&canonical) {
                            return Err("merge_priority.invalid_source");
                        }
                        let stamp =
                            Stamp::read(&canonical).ok_or("merge_priority.invalid_source")?;
                        Self::File {
                            asked: path.clone(),
                            canonical,
                            stamp,
                        }
                    }
                    _ => return Err("merge_priority.invalid_source"),
                };
                let identity = match &proof {
                    Self::Tab { id, .. } => Identity::Tab(*id),
                    Self::File { canonical, .. } => Identity::File(canonical.clone()),
                };
                if !identities.insert(identity) {
                    return Err("merge_priority.duplicate_source");
                }
                Ok(proof)
            })
            .collect()
    }

    pub(super) fn file_current(&self) -> bool {
        match self {
            Self::Tab { .. } => true,
            Self::File {
                asked,
                canonical,
                stamp,
            } => {
                asked.canonicalize().ok().as_ref() == Some(canonical)
                    && Stamp::read(canonical).as_ref() == Some(stamp)
            }
        }
    }

    fn confirms(&self, app: &OctaApp) -> bool {
        match self {
            Self::File { .. } => self.file_current(),
            Self::Tab {
                id,
                rows,
                undo,
                pin,
                load,
                source,
                sheet,
            } => app.tabs.iter().find(|t| t.id == *id).is_some_and(|t| {
                complete(t)
                    && pin.load(Ordering::Relaxed)
                    && Arc::ptr_eq(load, &t.bg_loading_done)
                    && *undo == t.table.undo_stack.len()
                    && t.refresh_source() == *source
                    && t.sheet_name == *sheet
                    && RowsStamp::of(&t.table) == *rows
            }),
        }
    }

    pub(super) fn current(proofs: &[Self], app: &OctaApp) -> Result<(), &'static str> {
        proofs
            .iter()
            .all(|proof| proof.confirms(app))
            .then_some(())
            .ok_or("merge_priority.changed")
    }

    pub(super) fn read_path(&self) -> Option<&Path> {
        match self {
            Self::File { canonical, .. } => Some(canonical),
            Self::Tab { .. } => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Suggestion {
    Value { option: usize, best: usize },
    Tie,
    NoRank,
    RowManual,
}

impl Suggestion {
    fn for_conflict(conflict: &Conflict, ranks: &[Option<usize>]) -> Self {
        let ConflictKind::Cell { options, .. } = &conflict.kind else {
            return Self::RowManual;
        };
        let mut best = None::<(usize, usize, bool)>;
        for (i, option) in options.iter().enumerate() {
            let Some(rank) = option
                .from
                .iter()
                .filter_map(|&v| ranks.get(v).copied().flatten())
                .min()
            else {
                continue;
            };
            match best {
                Some((old, _, _)) if rank > old => (),
                Some((old, first, _)) if rank == old => best = Some((old, first, true)),
                _ => best = Some((rank, i, false)),
            }
        }
        match best {
            None => Self::NoRank,
            Some((_, _, true)) => Self::Tie,
            Some((best, option, false)) => Self::Value { option, best },
        }
    }

    fn option(self) -> Option<usize> {
        if let Self::Value { option, .. } = self {
            Some(option)
        } else {
            None
        }
    }

    fn status(self) -> &'static str {
        match self {
            Self::Value { .. } => "merge_priority.suggested",
            Self::Tie => "merge_priority.tie",
            Self::NoRank => "merge_priority.no_rank",
            Self::RowManual => "merge_priority.row_manual",
        }
    }
}

struct Plan {
    conflict_rows: usize,
    ranks: Vec<Option<usize>>,
    suggestions: Vec<Option<Suggestion>>,
    confirmed: bool,
}

#[derive(Default)]
pub(super) struct Review {
    ranks: Vec<Option<usize>>,
    plan: Option<Plan>,
}

impl Review {
    pub(super) fn reset(&mut self, sources: usize) {
        self.ranks = vec![None; sources];
        self.plan = None;
    }

    pub(super) fn invalidate(&mut self) {
        self.plan = None;
    }

    fn set_rank(&mut self, source: usize, rank: Option<usize>) {
        if let Some(old) = self.ranks.get_mut(source)
            && *old != rank
        {
            *old = rank;
            self.invalidate();
        }
    }

    pub(super) fn preview(&mut self, merge: &MergeResult) {
        self.plan = Some(Plan {
            conflict_rows: merge.conflicts.as_ptr() as usize,
            ranks: self.ranks.clone(),
            suggestions: merge
                .conflicts
                .iter()
                .map(|c| {
                    c.choice
                        .is_none()
                        .then(|| Suggestion::for_conflict(c, &self.ranks))
                })
                .collect(),
            confirmed: false,
        });
    }

    fn active(&self, merge: &MergeResult) -> Option<&Plan> {
        self.plan.as_ref().filter(|plan| {
            plan.ranks == self.ranks
                && plan.conflict_rows == merge.conflicts.as_ptr() as usize
                && plan.suggestions.len() == merge.conflicts.len()
        })
    }

    pub(super) fn confirm(&mut self, merge: &MergeResult) -> Result<(), &'static str> {
        if self.active(merge).is_none() {
            return Err("merge_priority.stale");
        }
        if let Some(plan) = &mut self.plan {
            // A manual choice can hide a proposal after preview. It was
            // not offered at approval and cannot become eligible later.
            for (conflict, proposed) in merge.conflicts.iter().zip(&mut plan.suggestions) {
                if conflict.choice.is_some() {
                    *proposed = None;
                }
            }
            plan.confirmed = true;
        }
        Ok(())
    }

    pub(super) fn unresolved(&self, merge: &MergeResult) -> usize {
        let approved = self.active(merge).filter(|p| p.confirmed);
        merge
            .conflicts
            .iter()
            .enumerate()
            .filter(|&(i, c)| {
                c.choice.is_none()
                    && approved
                        .and_then(|p| p.suggestions[i])
                        .and_then(Suggestion::option)
                        .is_none()
            })
            .count()
    }

    pub(super) fn apply(&self, merge: &mut MergeResult) -> Result<(), &'static str> {
        if self.unresolved(merge) != 0 {
            return Err("merge_priority.stale");
        }
        if let Some(plan) = self.active(merge).filter(|p| p.confirmed) {
            for (conflict, decision) in merge.conflicts.iter_mut().zip(&plan.suggestions) {
                if conflict.choice.is_none() {
                    conflict.choice = decision.and_then(Suggestion::option);
                }
            }
        }
        Ok(())
    }

    fn planned(&self, merge: &MergeResult) -> (usize, usize) {
        let mut proposed = 0;
        let mut open = 0;
        let plan = self.active(merge);
        for (i, c) in merge.conflicts.iter().enumerate() {
            if c.choice.is_none() {
                if plan
                    .and_then(|p| p.suggestions[i])
                    .and_then(Suggestion::option)
                    .is_some()
                {
                    proposed += 1;
                } else {
                    open += 1;
                }
            }
        }
        (proposed, open)
    }

    pub(super) fn can_confirm(&self, merge: &MergeResult) -> bool {
        self.active(merge).is_some_and(|p| !p.confirmed) && self.planned(merge).0 > 0
    }

    pub(super) fn configure(
        &mut self,
        ui: &mut egui::Ui,
        merge: &MergeResult,
        labels: &[String],
    ) -> Action {
        ui.strong(t("merge_priority.title"));
        egui::ScrollArea::vertical()
            .id_salt("merge_priority_ranks")
            .max_height(105.0)
            .show(ui, |ui| {
                for (source, label) in labels.iter().enumerate() {
                    control_line(ui, |ui| {
                        let label = ui.label(label);
                        let mut rank = self.ranks.get(source).copied().flatten();
                        let before = rank;
                        egui::ComboBox::from_id_salt(("merge_priority_rank", source))
                            .selected_text(rank_caption(rank))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut rank, None, t("merge_priority.unranked"))
                                    .on_hover_text(t("merge_priority.rank_hint"));
                                for i in 1..=labels.len() {
                                    ui.selectable_value(&mut rank, Some(i), rank_caption(Some(i)))
                                        .on_hover_text(t("merge_priority.rank_hint"));
                                }
                            })
                            .response
                            .labelled_by(label.id)
                            .on_hover_text(t("merge_priority.rank_hint"));
                        if before != rank {
                            self.set_rank(source, rank);
                        }
                    });
                }
            });
        let mut action = Action::None;
        control_row(ui, |ui| {
            if ui
                .button(t("merge_priority.preview"))
                .on_hover_text(t("merge_priority.preview_hint"))
                .clicked()
            {
                action = Action::Preview;
            }
            if ui
                .add_enabled(
                    self.can_confirm(merge),
                    egui::Button::new(t("merge_priority.approve")),
                )
                .on_hover_text(t("merge_priority.approve_hint"))
                .on_disabled_hover_text(t("merge_priority.stale"))
                .clicked()
            {
                action = Action::Confirm;
            }
            if ui
                .button(t("merge_priority.evidence"))
                .on_hover_text(t("merge_priority.evidence_hint"))
                .clicked()
            {
                action = Action::Evidence;
            }
        });
        if self.active(merge).is_some() {
            let (proposed, open) = self.planned(merge);
            ui.label(
                t("merge_priority.summary")
                    .replace("{proposed}", &number(proposed))
                    .replace("{open}", &number(open)),
            );
        }
        action
    }

    pub(super) fn grid(&self, ui: &mut egui::Ui, merge: &mut MergeResult, labels: &[String]) {
        let columns = &merge.table.columns;
        let reviewed = self.active(merge);
        egui::ScrollArea::vertical()
            .id_salt("merge_priority_conflicts")
            .max_height(255.0)
            .auto_shrink([false, true])
            .show_rows(ui, 30.0, merge.conflicts.len(), |ui, rows| {
                for i in rows {
                    let c = &mut merge.conflicts[i];
                    let suggestion = reviewed.and_then(|p| p.suggestions[i]);
                    let column = match &c.kind {
                        ConflictKind::Cell { col, .. } => columns[*col].name.clone(),
                        ConflictKind::DeleteVsEdit { .. } => t("mergev.whole_row"),
                    };
                    control_line(ui, |ui| {
                        ui.label(format!("{} / {}", c.row + 1, column));
                        let shown = match c.choice {
                            Some(i) => choice_caption(c, i, labels),
                            None => t("dialog.pv_pick"),
                        };
                        egui::ComboBox::from_id_salt(("merge_priority_choice", i))
                            .selected_text(shown)
                            .width(180.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut c.choice, None, t("dialog.pv_pick"))
                                    .on_hover_text(t("merge_priority.select_hint"));
                                let choices = match &c.kind {
                                    ConflictKind::Cell { options, .. } => options.len(),
                                    ConflictKind::DeleteVsEdit { .. } => 2,
                                };
                                for choice in 0..choices {
                                    let caption = choice_caption(c, choice, labels);
                                    ui.selectable_value(&mut c.choice, Some(choice), &caption)
                                        .on_hover_text(caption);
                                }
                            })
                            .response
                            .on_hover_text(t("merge_priority.select_hint"));
                        if c.choice.is_some() {
                            ui.label(t("merge_priority.manual"));
                        } else if let Some(Suggestion::Value { option, best }) = suggestion {
                            let which = if reviewed.is_some_and(|p| p.confirmed) {
                                "merge_priority.approved"
                            } else {
                                "merge_priority.suggested"
                            };
                            let caption = format!(
                                "{}: {} / {}",
                                t(which),
                                choice_caption(c, option, labels),
                                rank_caption(Some(best))
                            );
                            ui.add(egui::Label::new(&caption).truncate())
                                .on_hover_text(caption);
                        } else if let Some(s) = suggestion {
                            let key = t(s.status());
                            ui.add(egui::Label::new(&key).truncate()).on_hover_text(key);
                        }
                    });
                }
            });
    }
}

#[derive(Default)]
pub(super) enum Action {
    #[default]
    None,
    Preview,
    Confirm,
    Evidence,
}

fn number(n: usize) -> String {
    dbmaster::ui::status_bar::format_number(n)
}

fn rank_caption(rank: Option<usize>) -> String {
    rank.map_or_else(
        || t("merge_priority.unranked"),
        |n| format!("{} {n}", t("merge_priority.rank")),
    )
}

fn readable(value: &CellValue) -> String {
    match value {
        CellValue::Null => "NULL".into(),
        CellValue::String(s) if s.is_empty() => "\"\"".into(),
        CellValue::Binary(bytes) => format!("[{} B]", bytes.len()),
        CellValue::String(s) | CellValue::Nested(s) => {
            let mut out: String = s
                .chars()
                .take(100)
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            if out.len() < s.len() {
                out.push_str("...");
            }
            out
        }
        _ => value.to_string(),
    }
}

fn choice_caption(c: &Conflict, choice: usize, labels: &[String]) -> String {
    let source_labels = |ids: &[usize]| {
        ids.iter()
            .filter_map(|&v| labels.get(v).map(String::as_str))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match &c.kind {
        ConflictKind::Cell { options, .. } => {
            options.get(choice).map_or_else(String::new, |option| {
                format!(
                    "{} [{}]",
                    readable(&option.value),
                    source_labels(&option.from)
                )
            })
        }
        ConflictKind::DeleteVsEdit {
            deleted_by,
            edited_by,
        } => {
            let (key, src) = if choice == 0 {
                ("mergev.delete_row", deleted_by)
            } else {
                ("mergev.keep_row", edited_by)
            };
            format!("{} [{}]", t(key), source_labels(src))
        }
    }
}

fn value_type(value: &CellValue) -> &'static str {
    match value {
        CellValue::Null => "NULL",
        CellValue::Bool(_) => "Boolean",
        CellValue::Int(_) => "Int64",
        CellValue::Float(_) => "Float64",
        CellValue::String(_) => "Utf8",
        CellValue::Date(_) => "Date",
        CellValue::DateTime(_) => "Timestamp",
        CellValue::Time(_) => "Time",
        CellValue::Duration(_) => "Duration",
        CellValue::Binary(_) => "Binary (hex)",
        CellValue::Nested(_) => "Nested",
    }
}

const EVIDENCE_ROWS: usize = 400_000;
const EVIDENCE_BYTES: usize = 128 * 1024 * 1024;

fn raw_text(value: &CellValue, remaining: usize) -> Result<String, &'static str> {
    use std::fmt::Write as _;
    match value {
        CellValue::Binary(bytes) => {
            if bytes.len() > remaining / 2 {
                return Err("merge_priority.evidence_capped");
            }
            let mut out = String::with_capacity(bytes.len() * 2);
            for b in bytes {
                write!(out, "{b:02x}").expect("String");
            }
            Ok(out)
        }
        CellValue::String(s)
        | CellValue::Date(s)
        | CellValue::DateTime(s)
        | CellValue::Nested(s)
            if s.len() > remaining =>
        {
            Err("merge_priority.evidence_capped")
        }
        CellValue::Float(n) if !n.is_finite() => Ok(format!("{n} [0x{:016x}]", n.to_bits())),
        CellValue::Null => Ok(String::new()),
        _ => Ok(value.to_string()),
    }
}

pub(super) fn evidence(
    merge: &MergeResult,
    review: &Review,
    labels: &[String],
    keys: &[String],
    original_label: Option<&str>,
) -> Result<DataTable, &'static str> {
    use CellValue::String as Text;
    let key_indices = keys
        .iter()
        .filter_map(|key| merge.table.columns.iter().position(|c| c.name == *key))
        .collect::<Vec<_>>();
    let mut table = DataTable::empty();
    table.columns = [
        "mergev.col_row",
        "merge_priority.key",
        "mergev.col_column",
        "merge_priority.source",
        "merge_priority.rank",
        "merge_priority.status",
        "merge_priority.type",
        "merge_priority.value",
    ]
    .map(|key| ColumnInfo {
        name: t(key),
        data_type: "Utf8".into(),
    })
    .to_vec();
    let mut left = EVIDENCE_BYTES;
    let plan = review.active(merge);
    for (i, c) in merge.conflicts.iter().enumerate() {
        let mut key_parts = Vec::new();
        for &col in &key_indices {
            if let Some(value) = merge.table.get(c.row, col) {
                key_parts.push((
                    &merge.table.columns[col].name,
                    value_type(value),
                    raw_text(value, left)?,
                ));
            }
        }
        let key =
            serde_json::to_string(&key_parts).map_err(|_| "merge_priority.evidence_capped")?;
        let proposed = plan.and_then(|p| p.suggestions[i]);
        let decision = c.choice.or(proposed.and_then(Suggestion::option));
        let winner = if c.choice.is_some() {
            "merge_priority.manual"
        } else if plan.is_some_and(|p| p.confirmed) {
            "merge_priority.approved"
        } else {
            "merge_priority.suggested"
        };

        let mut save = |column: &str,
                        source: &str,
                        rank,
                        kind: &str,
                        val: Option<&CellValue>,
                        status: &str| {
            let raw = val
                .map(|v| raw_text(v, left))
                .transpose()?
                .unwrap_or_default();
            let row = vec![
                Text((c.row + 1).to_string()),
                Text(key.clone()),
                Text(column.into()),
                Text(source.into()),
                Text(rank_caption(rank)),
                Text(t(status)),
                Text(kind.into()),
                Text(raw),
            ];
            let row_bytes = row
                .iter()
                .map(|v| match v {
                    Text(s) => size_of::<CellValue>() + s.len(),
                    _ => size_of::<CellValue>(),
                })
                .sum();
            left = left
                .checked_sub(row_bytes)
                .ok_or("merge_priority.evidence_capped")?;
            if table.rows.len() == EVIDENCE_ROWS {
                return Err("merge_priority.evidence_capped");
            }
            table.rows.push(row);
            Ok(())
        };

        match &c.kind {
            ConflictKind::Cell {
                col,
                original,
                values,
                options,
            } => {
                let name = &merge.table.columns[*col].name;
                if let Some(label) = original_label {
                    save(
                        name,
                        label,
                        None,
                        original.as_ref().map_or("missing", value_type),
                        original.as_ref(),
                        "merge_priority.original",
                    )?;
                }
                for (v, value) in values.iter().enumerate() {
                    let selected = decision
                        .and_then(|j| options.get(j))
                        .is_some_and(|o| o.from.contains(&v));
                    let winning_source = selected
                        && (c.choice.is_some()
                            || match proposed {
                                Some(Suggestion::Value { best, .. }) => {
                                    review.ranks[v] == Some(best)
                                }
                                _ => false,
                            });
                    let status = if winning_source {
                        winner
                    } else if value.is_none() {
                        "merge_priority.not_present"
                    } else if decision.is_none() {
                        proposed.map_or("merge_priority.alternative", Suggestion::status)
                    } else {
                        "merge_priority.alternative"
                    };
                    save(
                        name,
                        &labels[v],
                        review.ranks[v],
                        value.as_ref().map_or("missing", value_type),
                        value.as_ref(),
                        status,
                    )?;
                }
            }
            ConflictKind::DeleteVsEdit {
                deleted_by,
                edited_by,
            } => {
                for (v, label) in labels.iter().enumerate() {
                    let (kind, opt) = if deleted_by.contains(&v) {
                        (t("mergev.delete_row"), Some(0))
                    } else if edited_by.contains(&v) {
                        (t("mergev.keep_row"), Some(1))
                    } else {
                        (t("merge_priority.not_present"), None)
                    };
                    let status = if opt.is_some() && opt == c.choice {
                        "merge_priority.manual"
                    } else {
                        "merge_priority.row_manual"
                    };
                    save(
                        &t("mergev.whole_row"),
                        label,
                        review.ranks[v],
                        &kind,
                        None,
                        status,
                    )?;
                }
            }
        }
    }
    Ok(table)
}

#[cfg(test)]
#[path = "merge_priority_tests.rs"]
mod tests;
