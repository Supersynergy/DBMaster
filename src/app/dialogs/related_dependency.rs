//! Prospective calculation dependencies, independently of row-level lineage.
//! Nodes are keyed by physical tab and a proven recipe ID, never by a title.

use std::collections::{BTreeMap, HashMap, VecDeque};

use eframe::egui;
use dbmaster::i18n::t;

use super::{
    Draft, Identity, OctaApp, Operation, Recipe, RefreshBinding, ResolvedFields, Spec, TabState,
    caption,
    lineage::{self, Mark},
};

#[path = "related_dependency_topology.rs"]
mod topology;

pub(super) fn verified_order(edges: &[Vec<usize>]) -> Option<Vec<usize>> {
    let report = topology::analyze(edges);
    report.cycles.is_empty().then_some(report.order)
}

const MAX_NODES: usize = 192;
const MAX_USES: usize = 768;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum NodeKey {
    Draft(u64),
    Formula { tab: u64, recipe: u64 },
    Field { tab: u64, index: usize },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Draft,
    Formula,
    Input,
    Unknown,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Draft => "formula_deps.draft",
            Self::Formula => "formula_deps.formula",
            Self::Input => "formula_deps.input",
            Self::Unknown => "formula_deps.unverified",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct Node {
    key: NodeKey,
    tab: String,
    field: String,
    data_type: String,
    generation: Option<u64>,
    kind: Kind,
}

impl Node {
    fn title(&self) -> String {
        format!("{} / {}", self.tab, self.field)
    }
}

fn tab_caption(tab: &TabState) -> String {
    format!("{} [#{}]", caption(tab), tab.id.0)
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct Input {
    formula: usize,
    producer: usize,
    column: Option<usize>,
    name: String,
    data_type: String,
    role: &'static str,
}

const ROLES: [&str; 4] = [
    "formula_deps.destination_key",
    "formula_deps.reference_key",
    "formula_deps.reference_value",
    "formula_deps.criterion",
];

#[derive(Clone, PartialEq, Eq, Debug)]
struct Issue {
    node: Option<usize>,
    message: String,
}

#[derive(PartialEq, Eq, Debug)]
pub(super) struct Report {
    nodes: Vec<Node>,
    inputs: Vec<Input>,
    issues: Vec<Issue>,
    topology: topology::Topology,
    capped: bool,
}

impl Report {
    pub(super) fn failure(error: anyhow::Error) -> Self {
        Self {
            nodes: Vec::new(),
            inputs: Vec::new(),
            issues: vec![Issue {
                node: None,
                message: format!("{error:#}"),
            }],
            topology: topology::analyze(&[]),
            capped: false,
        }
    }

    pub(super) fn refusal(&self) -> Option<&'static str> {
        if !self.topology.cycles.is_empty() {
            Some("formula_deps.cycle")
        } else if self.capped {
            Some("formula_deps.limit")
        } else if !self.issues.is_empty() || self.nodes.is_empty() {
            Some("formula_deps.unknown")
        } else {
            None
        }
    }

    pub(super) fn ensure_verified(&self) -> anyhow::Result<()> {
        if let Some(key) = self.refusal() {
            anyhow::bail!("{}", t(key));
        }
        Ok(())
    }

    pub(super) fn render(&self, ui: &mut egui::Ui) {
        use egui::RichText;

        ui.strong(t("formula_deps.title"));
        ui.add(egui::Label::new(t("formula_deps.scope")).wrap());
        if let Some(reason) = self.refusal() {
            ui.label(RichText::new(t(reason)).color(ui.visuals().warn_fg_color));
        } else {
            ui.strong(t("formula_deps.complete"));
        }
        if !self.nodes.is_empty() {
            if self.inputs.iter().all(|edge| {
                self.topology.levels[edge.formula] < self.topology.levels[edge.producer]
            }) {
                ui.label(t("formula_deps.legend"));
            }
            egui::ScrollArea::both()
                .id_salt("dependency_diagram")
                .max_height(205.0)
                .auto_shrink([false, true])
                .show(ui, |ui| self.draw(ui));
        }
        egui::ScrollArea::vertical()
            .id_salt("dependency_details")
            .max_height(182.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if !self.topology.cycles.is_empty() {
                    ui.strong(t("formula_deps.groups"));
                    for cycle in &self.topology.cycles {
                        let group = cycle
                            .iter()
                            .map(|&i| self.nodes[i].title())
                            .collect::<Vec<_>>()
                            .join(" / ");
                        ui.add(egui::Label::new(group).wrap());
                    }
                }
                for issue in &self.issues {
                    let line = issue.node.map_or_else(
                        || issue.message.clone(),
                        |i| format!("{}: {}", self.nodes[i].title(), issue.message),
                    );
                    ui.add(
                        egui::Label::new(RichText::new(line).color(ui.visuals().warn_fg_color))
                            .wrap(),
                    );
                }
                if self.refusal().is_none() {
                    ui.strong(t("formula_deps.order"));
                    for (n, &index) in self
                        .topology
                        .order
                        .iter()
                        .filter(|&&i| matches!(self.nodes[i].kind, Kind::Formula | Kind::Draft))
                        .enumerate()
                    {
                        ui.label(format!("{}. {}", n + 1, self.nodes[index].title()));
                    }
                }
                if !self.inputs.is_empty() {
                    ui.strong(t("formula_deps.details"));
                    for edge in &self.inputs {
                        let line = format!(
                            "{} -> {} / {} [{}] ({})",
                            self.nodes[edge.formula].title(),
                            self.nodes[edge.producer].tab,
                            edge.name,
                            edge.data_type,
                            t(edge.role)
                        );
                        ui.add(egui::Label::new(line).wrap());
                    }
                }
            });
    }

    fn draw(&self, ui: &mut egui::Ui) {
        use egui::{Align2, FontId, Pos2, Rect, Stroke, Vec2};

        let mut lane_rows = BTreeMap::<usize, usize>::new();
        let geometry = self
            .topology
            .levels
            .iter()
            .map(|&lane| {
                let row = lane_rows.entry(lane).or_default();
                let at = Vec2::new(8.0 + lane as f32 * 235.0, 8.0 + *row as f32 * 80.0);
                *row += 1;
                at
            })
            .collect::<Vec<_>>();
        let maximum = geometry.iter().fold(Vec2::ZERO, |max, &at| max.max(at));
        let size = maximum + Vec2::new(200.0, 74.0);
        let (outer, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let rects = geometry
            .iter()
            .map(|&at| Rect::from_min_size(outer.min + at, Vec2::new(188.0, 63.0)))
            .collect::<Vec<_>>();
        let painter = ui.painter();
        let viz = ui.visuals();
        let mut group = vec![None; rects.len()];
        for (i, cycle) in self.topology.cycles.iter().enumerate() {
            for &member in cycle {
                group[member] = Some(i);
            }
        }
        let unknown = self
            .issues
            .iter()
            .filter_map(|issue| issue.node)
            .collect::<std::collections::HashSet<_>>();
        let mut drawn = std::collections::HashSet::new();
        for edge in &self.inputs {
            if !drawn.insert((edge.formula, edge.producer)) {
                continue;
            }
            let a = rects[edge.formula];
            let b = rects[edge.producer];
            let same_cycle =
                group[edge.formula].is_some() && group[edge.formula] == group[edge.producer];
            let color = if same_cycle {
                viz.error_fg_color
            } else {
                viz.weak_text_color()
            };
            let stroke = Stroke::new(1.45, color);
            if edge.formula == edge.producer {
                let left = a.min + Vec2::new(14.0, 0.0);
                let peak = a.min + Vec2::new(8.0, -6.0);
                let turn = a.min + Vec2::new(2.0, -2.0);
                painter.line_segment([left, peak], stroke);
                painter.line_segment([peak, turn], stroke);
                painter.arrow(turn, Vec2::new(-2.0, 8.0), stroke);
            } else {
                let (from, to, x) = if a.left() < b.left() {
                    let from = Pos2::new(a.right(), a.center().y);
                    let to = Pos2::new(b.left(), b.center().y);
                    (from, to, (from.x + to.x) * 0.5)
                } else if a.left() > b.left() {
                    let from = Pos2::new(a.left(), a.center().y);
                    let to = Pos2::new(b.right(), b.center().y);
                    (from, to, (from.x + to.x) * 0.5)
                } else {
                    let from = Pos2::new(a.right(), a.center().y);
                    let to = Pos2::new(b.right(), b.center().y);
                    (from, to, from.x + 14.0)
                };
                let elbow_a = Pos2::new(x, from.y);
                let elbow_b = Pos2::new(x, to.y);
                painter.line_segment([from, elbow_a], stroke);
                painter.line_segment([elbow_a, elbow_b], stroke);
                painter.arrow(elbow_b, to - elbow_b, stroke);
            }
        }
        for (i, node) in self.nodes.iter().enumerate() {
            let rect = rects[i];
            if !painter.clip_rect().intersects(rect) {
                continue;
            }
            let color = if group[i].is_some() {
                viz.error_fg_color
            } else if node.kind == Kind::Unknown || unknown.contains(&i) {
                viz.warn_fg_color
            } else {
                viz.widgets.noninteractive.bg_stroke.color
            };
            painter.rect(
                rect,
                4.0,
                viz.extreme_bg_color,
                Stroke::new(1.0, color),
                egui::StrokeKind::Inside,
            );
            let card = painter.with_clip_rect(rect.shrink(5.0));
            for (y, line, font, color) in [
                (8.0, short(&node.field, 28), 13.0, viz.text_color()),
                (26.0, short(&node.tab, 28), 11.0, viz.text_color()),
                (43.0, short(&t(node.kind.label()), 26), 11.0, color),
            ] {
                card.text(
                    rect.min + Vec2::new(8.0, y),
                    Align2::LEFT_TOP,
                    line,
                    FontId::proportional(font),
                    color,
                );
            }
        }
    }
}

fn short(value: &str, chars: usize) -> String {
    let mut iter = value.chars();
    let mut out: String = iter
        .by_ref()
        .take(chars)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if iter.next().is_some() {
        out.push_str("...");
    }
    out
}

struct Planned<'a> {
    tab: &'a TabState,
    value: String,
    status: String,
    value_type: Option<String>,
}

struct Builder<'a> {
    app: &'a OctaApp,
    planned: Option<Planned<'a>>,
    de: bool,
    nodes: Vec<Node>,
    inputs: Vec<Input>,
    indices: HashMap<NodeKey, usize>,
    edges: Vec<Vec<usize>>,
    pending: VecDeque<(usize, &'a TabState, &'a Recipe)>,
    issues: Vec<Issue>,
    capped: bool,
}

impl<'a> Builder<'a> {
    fn new(app: &'a OctaApp, de: bool) -> Self {
        Self {
            app,
            planned: None,
            de,
            nodes: Vec::new(),
            inputs: Vec::new(),
            indices: HashMap::new(),
            edges: Vec::new(),
            pending: VecDeque::new(),
            issues: Vec::new(),
            capped: false,
        }
    }

    fn put(&mut self, node: Node) -> Option<(usize, bool)> {
        if let Some(&known) = self.indices.get(&node.key) {
            return Some((known, false));
        }
        if self.nodes.len() >= MAX_NODES {
            self.capped = true;
            return None;
        }
        let i = self.nodes.len();
        self.indices.insert(node.key, i);
        self.nodes.push(node);
        self.edges.push(Vec::new());
        Some((i, true))
    }

    fn issue(&mut self, at: usize, message: String) {
        self.issues.push(Issue {
            node: Some(at),
            message,
        });
    }

    fn formula_node(tab: &TabState, recipe: &Recipe) -> Node {
        Node {
            key: NodeKey::Formula {
                tab: tab.id.0,
                recipe: recipe.lineage.id,
            },
            tab: tab_caption(tab),
            field: recipe.spec.name.clone(),
            data_type: recipe.output_type.clone(),
            generation: Some(recipe.generation),
            kind: Kind::Formula,
        }
    }

    fn input(&mut self, at: usize, tab: &'a TabState, col: usize, role: &'static str) {
        if self.inputs.len() >= MAX_USES {
            self.capped = true;
            return;
        }
        let Some(meta) = tab.table.columns.get(col) else {
            self.issue(at, t("formula_deps.missing_column"));
            return;
        };
        let mark = lineage::dependency_owner(tab, col);
        let existing = match mark {
            Mark::Formula { id, .. } => tab.related_recipes.iter().find(|r| r.lineage.id == id),
            Mark::Raw | Mark::Unproven => None,
        };
        let node = if let Some(recipe) = existing {
            Self::formula_node(tab, recipe)
        } else {
            let kind = if matches!(mark, Mark::Raw) {
                Kind::Input
            } else {
                self.issue(
                    at,
                    format!("{}: {}", meta.name, t("formula_deps.missing_column")),
                );
                Kind::Unknown
            };
            Node {
                key: NodeKey::Field {
                    tab: tab.id.0,
                    index: col,
                },
                tab: tab_caption(tab),
                field: meta.name.clone(),
                data_type: meta.data_type.clone(),
                generation: None,
                kind,
            }
        };
        let Some((producer, new)) = self.put(node) else {
            return;
        };
        if new && let Some(recipe) = existing {
            self.pending.push_back((producer, tab, recipe));
        }
        if !self.edges[at].contains(&producer) {
            self.edges[at].push(producer);
        }
        self.inputs.push(Input {
            formula: at,
            producer,
            column: Some(col),
            name: meta.name.clone(),
            data_type: meta.data_type.clone(),
            role,
        });
    }

    fn inputs(
        &mut self,
        at: usize,
        fields: ResolvedFields<'_>,
        source: &'a TabState,
        reference: &'a TabState,
    ) {
        for (i, column) in lineage::field_columns(fields).into_iter().enumerate() {
            if let Some(col) = column {
                let tab = if i == 0 { source } else { reference };
                self.input(at, tab, col, ROLES[i.min(3)]);
            }
        }
    }

    fn bound(&mut self, at: usize, binding: RefreshBinding<'a>) {
        // Follow the current, resolvable read plan even when the previous
        // physical binding was changed. That can expose a newly formed
        // cycle, but it does not certify the changed edge.
        if !binding.recipe.lineage.confirms_columns(
            binding.fields,
            binding.source,
            binding.reference,
        ) {
            self.issue(at, t("formula_deps.changed_identity"));
        }
        self.inputs(at, binding.fields, binding.source, binding.reference);
    }

    fn partial_inputs(&mut self, at: usize, recipe: &Recipe) {
        let spec = &recipe.spec;
        let choice = &spec.choice;
        let types = [
            Some(recipe.input_types.key.as_str()),
            Some(recipe.input_types.ref_key.as_str()),
            recipe.input_types.value.as_deref(),
        ]
        .into_iter()
        .chain(recipe.input_types.filters.iter().map(Option::as_deref));
        for (i, (name, ty)) in choice.named_inputs().into_iter().zip(types).enumerate() {
            let source = if i == 0 {
                &spec.source
            } else {
                &spec.reference
            };
            let (Some(name), Some(ty)) = (name, ty) else {
                continue;
            };
            if i != 0 && choice.reference != Some(source.tab) {
                continue;
            }
            let Some(tab) = self.app.tabs.iter().find(|t| t.id.0 == source.tab) else {
                continue;
            };
            if *source != Identity::of(tab) || !super::complete(tab) {
                continue;
            }
            let mut candidates = tab
                .table
                .columns
                .iter()
                .enumerate()
                .filter(|(_, c)| c.name == name);
            if let Some((col, meta)) = candidates.next() {
                if candidates.next().is_none() && meta.data_type == ty {
                    self.input(at, tab, col, ROLES[i.min(3)]);
                }
                continue;
            }
            let Some(planned) = &self.planned else {
                continue;
            };
            let compatible = if name == planned.status {
                ty == "Utf8"
            } else {
                name == planned.value && planned.value_type.as_deref() == Some(ty)
            };
            if tab.id != planned.tab.id || !compatible {
                continue;
            }
            if self.inputs.len() == MAX_USES {
                self.capped = true;
                return;
            }
            // Only a draft output with an exact type is a prospective
            // edge. It cannot certify the as-yet nonexistent column.
            if !self.edges[at].contains(&0) {
                self.edges[at].push(0);
            }
            self.inputs.push(Input {
                formula: at,
                producer: 0,
                column: None,
                name: name.into(),
                data_type: ty.into(),
                role: ROLES[i.min(3)],
            });
        }
    }

    fn finish(mut self) -> Report {
        while let Some((at, tab, recipe)) = self.pending.pop_front() {
            match Draft::bind_tracked(self.app, tab, &recipe.spec.name, self.de) {
                Ok(binding) if binding.recipe.lineage.id == recipe.lineage.id => {
                    self.bound(at, binding)
                }
                Ok(_) => self.issue(at, t("formula_deps.missing_column")),
                Err(error) => {
                    self.partial_inputs(at, recipe);
                    self.issue(at, format!("{error:#}"));
                }
            }
        }
        Report {
            nodes: self.nodes,
            inputs: self.inputs,
            issues: self.issues,
            topology: topology::analyze(&self.edges),
            capped: self.capped,
        }
    }
}

pub(super) fn draft<'a>(
    app: &'a OctaApp,
    spec: &Spec,
    fields: ResolvedFields<'_>,
    source: &'a TabState,
    reference: &'a TabState,
    de: bool,
) -> Report {
    let mut graph = Builder::new(app, de);
    graph.planned = Some(Planned {
        tab: source,
        value: spec.name.clone(),
        status: spec.status_name.clone(),
        value_type: match fields {
            ResolvedFields::Lookup(f) => {
                Some(reference.table.columns[f.reference_value].data_type.clone())
            }
            ResolvedFields::Aggregate(f) if f.value.is_none() => Some("Int64".into()),
            ResolvedFields::Aggregate(_) => None, // SUM's output type depends on actual results.
        },
    });
    let at = graph
        .put(Node {
            key: NodeKey::Draft(source.id.0),
            tab: tab_caption(source),
            field: spec.name.clone(),
            data_type: String::new(),
            generation: None,
            kind: Kind::Draft,
        })
        .expect("space for graph root")
        .0;
    graph.inputs(at, fields, source, reference);
    graph.finish()
}

pub(super) fn tracked<'a>(app: &'a OctaApp, binding: RefreshBinding<'a>, de: bool) -> Report {
    let mut graph = Builder::new(app, de);
    let at = graph
        .put(Builder::formula_node(binding.source, binding.recipe))
        .expect("space for graph root")
        .0;
    graph.bound(at, binding);
    graph.finish()
}

#[cfg(test)]
#[path = "related_dependency_tests.rs"]
mod tests;
