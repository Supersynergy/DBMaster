//! A diagram of checked path hops, with no inferred or fabricated foreign keys.
//! The base Relationship stays flat for existing clients; each visual edge
//! here is tied explicitly to one checked step and its complete key tuple.

use std::collections::HashMap;

use dbmaster::data::rel_map::{Relationship, TableNode};

use super::{
    display_edges::{Confirmed, DisplayEdge},
    layout::{Canvas, build_visual_layout},
    trail, trail_eval, *,
};
use crate::app::dialogs::add_column::hash_relation_cell;
use crate::app::{state::TabState, tabs::TabId};
use dbmaster::data::{CellValue, DataTable};

// Bounded freshness checking on repaint. Large overlays require a
// separate version/revision source before a live diagram can be certified.
const MAX_EDITS_FOR_PROOF: usize = 16_384;
const MAX_OVERLAY_BYTES: usize = 256 * 1024;

fn key_edits(table: &DataTable, columns: &HashSet<usize>) -> Option<blake3::Hash> {
    if table.edits.len() > MAX_EDITS_FOR_PROOF {
        return None;
    }
    let mut selected: Vec<_> = table
        .edits
        .iter()
        .filter(|((_, col), _)| columns.contains(col))
        .collect();
    selected.sort_unstable_by_key(|(cell, _)| **cell);
    let mut digest = blake3::Hasher::new();
    let mut remaining = MAX_OVERLAY_BYTES;
    for (&(row, col), value) in selected {
        let bytes = match value {
            CellValue::String(s)
            | CellValue::Date(s)
            | CellValue::DateTime(s)
            | CellValue::Nested(s) => s.len(),
            CellValue::Binary(bytes) => bytes.len(),
            _ => 8,
        };
        remaining = remaining.checked_sub(bytes.saturating_add(32))?;
        digest.update(&(row as u64).to_le_bytes());
        digest.update(&(col as u64).to_le_bytes());
        hash_relation_cell(&mut digest, value);
    }
    Some(digest.finalize())
}

pub(super) struct Link<'a> {
    pub(super) from: &'a TabState,
    pub(super) to: &'a TabState,
    pub(super) pairs: &'a [(usize, usize)],
    pub(super) declared: Option<String>,
}

struct Shape {
    id: TabId,
    columns: Vec<(String, String)>,
    row_storage: usize,
    keys: HashSet<usize>,
    overlay: Option<blake3::Hash>,
}

pub(super) struct VerifiedMap {
    map: RelMap,
    edges: Vec<DisplayEdge>,
    canvas: Canvas,
    shape: Vec<Shape>,
    pub(super) catalog_scan: Option<u64>,
}

impl VerifiedMap {
    pub(super) fn build(links: &[Link<'_>], catalog_scan: Option<u64>) -> Option<Self> {
        let mut map = RelMap::default();
        let mut edges = Vec::with_capacity(links.len());
        let mut shape = Vec::new();
        let mut tabs = Vec::new();
        let mut by_tab = HashMap::new();
        let mut cells_left = 1_000_000;
        for (i, link) in links.iter().enumerate() {
            let [from, to] = [link.from, link.to].map(|tab| {
                *by_tab.entry(tab.id).or_insert_with(|| {
                    tabs.push(tab);
                    shape.push(Shape {
                        id: tab.id,
                        row_storage: tab.table.rows.as_ptr() as usize,
                        keys: HashSet::new(),
                        overlay: None,
                        columns: tab
                            .table
                            .columns
                            .iter()
                            .map(|column| (column.name.clone(), column.data_type.clone()))
                            .collect(),
                    });
                    map.nodes.push(TableNode {
                        name: trail::label(tab),
                        columns: tab
                            .table
                            .columns
                            .iter()
                            .map(|column| column.name.clone())
                            .collect(),
                        rows: tab.table.row_count(),
                    });
                    map.nodes.len() - 1
                })
            });
            let index = map.edges.len();
            for &(left_col, right_col) in link.pairs {
                shape[from].keys.insert(left_col);
                shape[to].keys.insert(right_col);
                map.edges.push(Relationship {
                    left_table: from,
                    left_col,
                    right_table: to,
                    right_col,
                    score: 0.0,
                    overlap: 0.0,
                    left_distinct: 0.0,
                    right_distinct: 0.0,
                    left_orphans: 0,
                    right_orphans: 0,
                    left_distinct_values: 0,
                    right_distinct_values: 0,
                    constraint: None,
                    scored: false,
                });
            }
            edges.push(DisplayEdge {
                index,
                parts: (index..map.edges.len()).collect(),
                incomplete: false,
                confirmed: Some(Confirmed {
                    step: i + 1,
                    declared: link.declared.clone(),
                    profile: trail_eval::profile(
                        &trail_eval::Hop {
                            from: &link.from.table,
                            to: &link.to.table,
                            pairs: link.pairs,
                        },
                        &mut cells_left,
                    ),
                }),
            });
        }
        for (shape, tab) in shape.iter_mut().zip(tabs) {
            shape.overlay = Some(key_edits(&tab.table, &shape.keys)?);
        }
        let canvas = Canvas::for_map(&map, true);
        Some(Self {
            map,
            edges,
            canvas,
            shape,
            catalog_scan,
        })
    }

    /// The caller also holds edit/reload anchors from the confirmed trail.
    /// Check the current source identity, spelling, types and size rather
    /// than keeping a dangling reference to an index in the current tabs.
    pub(super) fn shape_current(&self, app: &OctaApp) -> bool {
        self.shape.iter().zip(&self.map.nodes).all(|(shape, node)| {
            app.tabs
                .iter()
                .find(|t| t.id == shape.id)
                .is_some_and(|tab| {
                    node.rows == tab.table.row_count()
                        && shape.row_storage == tab.table.rows.as_ptr() as usize
                        && key_edits(&tab.table, &shape.keys) == shape.overlay
                        && node.name == trail::label(tab)
                        && shape.columns.len() == tab.table.columns.len()
                        && shape.columns.iter().zip(&tab.table.columns).all(
                            |((name, data_type), column)| {
                                name == &column.name && data_type == &column.data_type
                            },
                        )
                })
        })
    }

    /// Recompute on explicit export. Besides the fast overlay proof used
    /// on repaint, check the exact tuples again before writing a file.
    pub(super) fn profiles_current(&self, app: &OctaApp) -> bool {
        let mut remaining = 1_000_000;
        self.edges.iter().all(|edge| {
            let first = &self.map.edges[edge.index];
            let lookup = |node: usize| {
                let id = self.shape.get(node)?.id;
                app.tabs.iter().find(|tab| tab.id == id)
            };
            let (Some(left), Some(right), Some(confirmed)) = (
                lookup(first.left_table),
                lookup(first.right_table),
                &edge.confirmed,
            ) else {
                return false;
            };
            let pairs: Vec<_> = edge
                .parts
                .iter()
                .map(|&i| {
                    let e = &self.map.edges[i];
                    (e.left_col, e.right_col)
                })
                .collect();
            trail_eval::profile(
                &trail_eval::Hop {
                    from: &left.table,
                    to: &right.table,
                    pairs: &pairs,
                },
                &mut remaining,
            ) == confirmed.profile
        })
    }

    pub(super) fn binding(&self, index: usize) -> Option<super::unassigned::Binding> {
        let visual = self
            .edges
            .iter()
            .find(|edge| edge.index == index && edge.confirmed.is_some())?;
        let first = self.map.edges.get(index)?;
        let tabs = [
            self.shape.get(first.left_table)?.id,
            self.shape.get(first.right_table)?.id,
        ];
        let pairs = visual
            .parts
            .iter()
            .map(|&i| {
                let e = &self.map.edges[i];
                (e.left_col, e.right_col)
            })
            .collect();
        Some(super::unassigned::Binding { tabs, pairs })
    }

    pub(super) fn render(&mut self, ui: &mut egui::Ui) -> Option<usize> {
        let mut inspect = None;
        if let Some(selected) = self.canvas.inspected_edge
            && let Some(edge) = self.edges.iter().find(|e| e.index == selected)
        {
            if draw::inspect_edge(ui, &self.map, edge) {
                self.canvas.inspected_edge = None;
            } else if ui
                .button(t("relmap_unassigned.inspect"))
                .on_hover_text(t("relmap_unassigned.inspect_hint"))
                .clicked()
            {
                inspect = Some(selected);
            }
        }
        egui::ScrollArea::both()
            .id_salt("relmap_verified_canvas")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                draw_map(ui, &mut self.canvas, &self.map, &self.edges);
            });
        inspect
    }

    pub(super) fn layout(&self, visuals: &egui::Visuals, ctx: &egui::Context) -> MapLayout {
        build_visual_layout(&self.canvas, &self.map, &self.edges, visuals, ctx)
    }
}

#[cfg(test)]
#[path = "verified_map_tests.rs"]
mod tests;
