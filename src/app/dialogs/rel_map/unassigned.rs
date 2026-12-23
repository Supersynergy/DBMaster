//! Exact exceptions for one confirmed key. Diagnostic row numbers belong to
//! these loaded tab identities and must be rechecked before navigation.

use std::collections::HashMap;

use anyhow::{Context, Result, ensure};
use dbmaster::data::{CellValue, DataTable, ViewMode};
use dbmaster::ui::control_row::{control_height, control_line, control_row};

use super::{
    trail,
    trail_eval::{Hop, IssueKind, IssueRows, unassigned},
    *,
};
use crate::app::{state::TabState, tabs::TabId};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Binding {
    pub(super) tabs: [TabId; 2],
    pub(super) pairs: Vec<(usize, usize)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

impl Side {
    const ALL: [Self; 2] = [Self::Left, Self::Right];
    fn index(self) -> usize {
        usize::from(self == Self::Right)
    }

    fn key(self) -> &'static str {
        match self {
            Self::Left => "relmap_unassigned.left",
            Self::Right => "relmap_unassigned.right",
        }
    }

    fn column(self, pair: (usize, usize)) -> usize {
        match self {
            Self::Left => pair.0,
            Self::Right => pair.1,
        }
    }
}

const KINDS: [IssueKind; 3] = [IssueKind::NoMatch, IssueKind::Blank, IssueKind::Invalid];

fn reason(kind: IssueKind) -> &'static str {
    match kind {
        IssueKind::NoMatch => "relmap_unassigned.no_match",
        IssueKind::Blank => "relmap_unassigned.blank",
        IssueKind::Invalid => "relmap_unassigned.invalid",
    }
}

fn lookup(app: &OctaApp, id: TabId) -> Result<&TabState> {
    app.tabs
        .iter()
        .find(|tab| tab.id == id && trail::complete(tab))
        .context(t("relmap.trail_stale"))
}

impl Binding {
    fn scan(&self, app: &OctaApp) -> Result<[IssueRows; 2]> {
        let left = lookup(app, self.tabs[0])?;
        let right = lookup(app, self.tabs[1])?;
        unassigned(&Hop {
            from: &left.table,
            to: &right.table,
            pairs: &self.pairs,
        })
        .context(t("relmap_unassigned.unavailable"))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Jump {
    pub(super) edge: usize,
    side: Side,
    kind: IssueKind,
    row: usize,
    witness: [u8; 32],
}

pub(super) enum PanelAction {
    Back,
    Open(Jump),
}

struct Witness {
    digest: [u8; 32],
    summary: String,
}

pub(super) struct Panel {
    pub(super) edge: usize,
    pub(super) binding: Binding,
    rows: [IssueRows; 2],
    witnesses: [HashMap<usize, Witness>; 2],
    side: Side,
    kind: IssueKind,
}

impl Panel {
    pub(super) fn inspect(app: &OctaApp, edge: usize, binding: Binding) -> Result<Self> {
        let rows = binding.scan(app)?;
        let mut witnesses = [HashMap::new(), HashMap::new()];
        for side in Side::ALL {
            let table = &lookup(app, binding.tabs[side.index()])?.table;
            let mut budget = 0;
            for row in KINDS
                .into_iter()
                .flat_map(|kind| rows[side.index()].rows(kind))
            {
                if let Ok(digest) = trail::diagnostic_witness(table, *row, &mut budget) {
                    let summary = preview(
                        table,
                        *row,
                        binding.pairs.iter().copied().map(|p| side.column(p)),
                    );
                    witnesses[side.index()].insert(*row, Witness { digest, summary });
                }
            }
        }
        let (side, kind) = KINDS
            .iter()
            .find_map(|&kind| {
                Side::ALL
                    .into_iter()
                    .find(|side| !rows[side.index()].rows(kind).is_empty())
                    .map(|side| (side, kind))
            })
            .unwrap_or((Side::Left, IssueKind::NoMatch));
        Ok(Self {
            edge,
            binding,
            rows,
            witnesses,
            side,
            kind,
        })
    }

    pub(super) fn render(&mut self, app: &OctaApp, ui: &mut egui::Ui) -> Option<PanelAction> {
        if ui
            .button(t("relmap_unassigned.back"))
            .on_hover_text(t("relmap_unassigned.back_hint"))
            .clicked()
        {
            return Some(PanelAction::Back);
        }
        ui.heading(t("relmap_unassigned.inspect"));
        ui.weak(t("relmap_unassigned.scope"));
        control_row(ui, |ui| {
            for side in Side::ALL {
                let total: usize = KINDS
                    .iter()
                    .map(|&kind| self.rows[side.index()].rows(kind).len())
                    .sum();
                ui.selectable_value(&mut self.side, side, format!("{} ({total})", t(side.key())))
                    .on_hover_text(t("relmap_unassigned.scope"));
            }
        });
        let Some(tab) = lookup(app, self.binding.tabs[self.side.index()]).ok() else {
            ui.label(t("relmap.trail_stale"));
            return None;
        };
        ui.strong(trail::label(tab));
        let side = self.side;
        let found = &self.rows[side.index()];
        control_row(ui, |ui| {
            for kind in KINDS {
                let hint = t(reason(kind));
                ui.selectable_value(
                    &mut self.kind,
                    kind,
                    format!("{hint} ({})", found.rows(kind).len()),
                )
                .on_hover_text(hint);
            }
        });
        let visible = found.rows(self.kind);
        let proofs = &self.witnesses[side.index()];
        let full = KINDS
            .iter()
            .map(|&kind| found.rows(kind).len())
            .sum::<usize>()
            == proofs.len();
        if !full {
            ui.weak(t("relmap_unassigned.proof_limit"));
        }
        if visible.is_empty() {
            ui.weak(t("relmap_unassigned.empty"));
            return None;
        }
        let can_open = tab.view_mode == ViewMode::Table;
        let mut open = None;
        let height = control_height(ui);
        egui::ScrollArea::vertical()
            .id_salt(("unassigned_rows", self.edge, side.index(), self.kind as u8))
            .auto_shrink([false, false])
            .show_rows(ui, height, visible.len(), |ui, range| {
                for &row in &visible[range] {
                    ui.push_id(row, |ui| {
                        control_line(ui, |ui| {
                            let proof = proofs.get(&row);
                            let unavailable = if proof.is_none() {
                                "relmap_unassigned.proof_limit"
                            } else {
                                "relmap_unassigned.table_view"
                            };
                            if ui
                                .add_enabled(
                                    can_open && proof.is_some(),
                                    egui::Button::new(
                                        t("relmap_unassigned.open")
                                            .replace("{row}", &(row + 1).to_string()),
                                    ),
                                )
                                .on_hover_text(t("relmap_unassigned.open_hint"))
                                .on_disabled_hover_text(t(unavailable))
                                .clicked()
                                && let Some(proof) = proof
                            {
                                open = Some((row, proof.digest));
                            }
                            if let Some(proof) = proof {
                                ui.add(egui::Label::new(&proof.summary).truncate())
                                    .on_hover_text(&proof.summary);
                            }
                        })
                    });
                }
            });
        let (row, witness) = open?;
        Some(PanelAction::Open(Jump {
            edge: self.edge,
            side,
            kind: self.kind,
            row,
            witness,
        }))
    }

    /// The report's cached position is never used alone for a write, filter,
    /// or navigation. Re-run the exact two-sided check and compare the
    /// specific displayed row's evidence before changing the active tab.
    pub(super) fn verify_jump(
        &self,
        app: &OctaApp,
        request: Jump,
    ) -> Result<(TabId, usize, usize)> {
        let Jump {
            side,
            kind,
            row,
            witness,
            edge,
        } = request;
        let stale = || t("relmap.trail_stale");
        ensure!(
            edge == self.edge
                && self.witnesses[side.index()]
                    .get(&row)
                    .is_some_and(|entry| entry.digest == witness)
                && self.rows[side.index()]
                    .rows(kind)
                    .binary_search(&row)
                    .is_ok(),
            "{}",
            stale()
        );
        let target = self.binding.tabs[side.index()];
        let tab = lookup(app, target)?;
        ensure!(
            row < tab.table.row_count()
                && trail::diagnostic_witness(&tab.table, row, &mut 0)? == witness,
            "{}",
            stale()
        );
        ensure!(self.binding.scan(app)? == self.rows, "{}", stale());
        let column = side.column(*self.binding.pairs.first().context(stale())?);
        Ok((target, row, column))
    }
}

fn preview(table: &DataTable, row: usize, columns: impl Iterator<Item = usize>) -> String {
    columns
        .take(2)
        .map(|col| {
            let cell = table
                .rows
                .get(row)
                .and_then(|r| r.get(col))
                .and_then(|_| table.get(row, col));
            let value = match cell {
                Some(CellValue::String(value)) => trail::snippet(value, 30),
                Some(CellValue::Int(value)) => value.to_string(),
                Some(CellValue::Bool(value)) => value.to_string(),
                _ => "-".into(),
            };
            let name = trail::snippet(&table.columns[col].name, 24);
            format!("{name}={value}")
        })
        .collect::<Vec<_>>()
        .join(" / ")
}
