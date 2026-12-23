//! Follow explicitly chosen or declared key pairs from an actual loaded row.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::{Context, Result, ensure};
use eframe::egui;
use dbmaster::data::{CellValue, ColumnInfo, DataTable};
use dbmaster::i18n::t;
use dbmaster::ui::control_row::{control_line, control_row};

use super::{ForeignKey, OctaApp, trail_eval};
use crate::app::dialogs::add_column::hash_relation_cell;
use crate::app::{state::TabState, tabs::TabId};

#[path = "trail_compare.rs"]
mod comparison;

const STEPS: usize = 8;
const PAIRS: usize = 12;
const PROOF_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct CatalogScope {
    pub(super) connection: String,
    pub(super) engine: dbmaster::db::DbEngine,
    pub(super) tag: crate::app::db_conn_cache::ConnectorTag,
    /// Each completed metadata scan is a distinct proof, even on the same connection.
    pub(super) scan: u64,
    pub(super) catalog: Option<String>,
}

impl CatalogScope {
    pub(super) fn matches(&self, connection: Option<&str>, catalog: Option<&str>) -> bool {
        connection == Some(self.connection.as_str()) && catalog == self.catalog.as_deref()
    }

    pub(super) fn live(&self, app: &OctaApp) -> bool {
        app.settings
            .db_connections
            .iter()
            .find(|c| c.id == self.connection)
            .is_some_and(|c| app.db_conn_cache.current_tag(c) == Some(self.tag))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Metadata<'a> {
    pub(super) scope: &'a CatalogScope,
    pub(super) keys: &'a [ForeignKey],
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct Constraint {
    name: String,
    reverse: bool,
}

impl Constraint {
    fn label(&self) -> String {
        format!(
            "{}: {} ({})",
            t("relmap.chip_declared"),
            self.name,
            caption(
                if self.reverse {
                    "Rückwärts"
                } else {
                    "Vorwärts"
                },
                if self.reverse { "Reverse" } else { "Forward" }
            )
        )
    }
}

impl Metadata<'_> {
    fn options(
        self,
        from: &TabState,
        to: &TabState,
    ) -> BTreeMap<Constraint, Vec<(String, String)>> {
        use dbmaster::db::DbEngine;
        // A connector tag proves a session, not a local file opened anew
        // inside that wrapper, nor a session-relative default database. Until
        // those adapters expose a source proof, use explicit manual pairs for
        // them. Postgres resolves object OIDs inside one database; MySQL
        // qualifies each endpoint by its database (the schema shown in a tab).
        if !matches!(self.scope.engine, DbEngine::Postgres | DbEngine::MySql) {
            return BTreeMap::new();
        }
        let (Some(a), Some(b)) = (&from.db_origin, &to.db_origin) else {
            return BTreeMap::new();
        };
        if from.db_connector_tag != Some(self.scope.tag)
            || to.db_connector_tag != Some(self.scope.tag)
            || !self.scope.matches(Some(&a.conn_id), a.catalog.as_deref())
            || !self.scope.matches(Some(&b.conn_id), b.catalog.as_deref())
        {
            return BTreeMap::new();
        }
        let mut choices: BTreeMap<Constraint, Vec<(String, String)>> = BTreeMap::new();
        let endpoints = |fk: &ForeignKey,
                         left: &crate::app::state::DbOrigin,
                         right: &crate::app::state::DbOrigin| {
            fk.child_schema == left.schema
                && fk.child_table == left.table
                && fk.parent_schema == right.schema
                && fk.parent_table == right.table
        };
        for fk in self.keys {
            if fk.constraint.is_empty() {
                continue;
            }
            if endpoints(fk, a, b) {
                choices
                    .entry(Constraint {
                        name: fk.constraint.clone(),
                        reverse: false,
                    })
                    .or_default()
                    .push((fk.child_column.clone(), fk.parent_column.clone()));
            }
            if endpoints(fk, b, a) {
                choices
                    .entry(Constraint {
                        name: fk.constraint.clone(),
                        reverse: true,
                    })
                    .or_default()
                    .push((fk.parent_column.clone(), fk.child_column.clone()));
            }
        }
        for pairs in choices.values_mut() {
            pairs.sort();
        }
        choices
    }
}

fn caption(de: &'static str, en: &'static str) -> &'static str {
    if dbmaster::i18n::current_language() == "de" {
        de
    } else {
        en
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Field {
    pub(super) name: String,
    pub(super) data_type: String,
}

impl Field {
    pub(super) fn new(info: &ColumnInfo) -> Self {
        Self {
            name: info.name.clone(),
            data_type: info.data_type.clone(),
        }
    }

    pub(super) fn resolve(tab: &TabState, name: &str, data_type: Option<&str>) -> Result<usize> {
        let mut found = tab
            .table
            .columns
            .iter()
            .enumerate()
            .filter(|(_, c)| c.name == name);
        let (i, info) = found.next().context(t("relmap.trail_scope"))?;
        ensure!(
            found.next().is_none() && data_type.is_none_or(|ty| ty == info.data_type),
            "{}",
            t("relmap.trail_scope")
        );
        Ok(i)
    }
}

type Pair = (Option<Field>, Option<Field>);

#[derive(Clone, Debug, Eq, PartialEq)]
struct Step {
    target: Option<TabId>,
    declared: Option<Constraint>,
    manual: Vec<Pair>,
}

impl Default for Step {
    fn default() -> Self {
        Self {
            target: None,
            declared: None,
            manual: vec![(None, None)],
        }
    }
}

pub(super) struct Anchor {
    id: TabId,
    history: Arc<AtomicBool>,
    undo_len: usize,
    load: Arc<AtomicBool>,
}

impl Anchor {
    pub(super) fn capture(tab: &TabState) -> Self {
        Self {
            id: tab.id,
            history: tab.pin_related_history(),
            undo_len: tab.table.undo_stack.len(),
            load: tab.bg_loading_done.clone(),
        }
    }

    pub(super) fn confirms(&self, tab: &TabState) -> bool {
        self.id == tab.id
            && self.history.load(Ordering::Relaxed)
            && self.undo_len == tab.table.undo_stack.len()
            && Arc::ptr_eq(&self.load, &tab.bg_loading_done)
    }
}

struct Start {
    anchor: Anchor,
    row: usize,
    evidence: [u8; 32],
}

#[derive(Debug, Eq, PartialEq)]
struct Snapshot {
    report: trail_eval::Report,
    witnesses: HashMap<(TabId, usize), Witness>,
    /// Freeze the exact pairing used at confirmation independently of labels.
    bindings: Vec<(TabId, Vec<(usize, usize)>)>,
}

#[derive(Debug, Eq, PartialEq)]
struct Witness {
    digest: [u8; 32],
    preview: String,
}

struct Checked {
    snapshot: Snapshot,
    anchors: Vec<Anchor>,
}

pub(super) struct Draft {
    start: Start,
    steps: Vec<Step>,
    checked: Option<Checked>,
    diagram: Option<super::verified_map::VerifiedMap>,
    exceptions: Option<super::unassigned::Panel>,
    export_result: Option<(bool, String)>,
    comparison: comparison::State,
    error: Option<String>,
}

#[derive(Clone, Copy)]
pub(super) enum Action {
    Confirm,
    ShowMap,
    InspectUnassigned(usize),
    JumpUnassigned(super::unassigned::Jump),
    Jump { stage: usize, branch: usize },
    Compare(comparison::Action),
}

pub(super) fn complete(tab: &TabState) -> bool {
    tab.large.is_none()
        && !tab.source_has_more()
        && tab.table.row_offset == 0
        && tab.view_task.is_none()
        && tab.view_settle.is_none()
        && !tab.holds_rows()
        && !tab.bg_can_load_more
        && !tab.loading_all
        && tab.bg_loading_done.load(Ordering::Relaxed)
        && tab
            .server_view
            .as_ref()
            .is_none_or(|view| view.filters.is_empty())
        && !tab.is_chart_tab
        && !tab.raw_content_modified
        && tab.parse_error_banner.is_none()
        && tab.api_origin.is_none()
        && tab.protected_origin.is_none()
}

pub(super) fn label(tab: &TabState) -> String {
    let title = tab.title_display();
    let local = (tab.db_origin.is_none() && tab.cloud_origin.is_none() && tab.api_origin.is_none())
        .then_some(tab.table.source_path.as_deref())
        .flatten()
        .map_or_else(String::new, |path| format!(" ({path})"));
    format!("{title}{local} [#{}]", tab.id.0)
}

fn tab(app: &OctaApp, id: TabId) -> Result<&TabState> {
    app.tabs
        .iter()
        .find(|tab| tab.id == id)
        .context(t("relmap.trail_scope"))
}

fn row_fingerprint(table: &DataTable, row: usize, bytes: &mut usize) -> Result<[u8; 32]> {
    fingerprint_row(table, row, bytes, false)
}

/// Unassigned-row diagnostics must be able to identify a malformed record,
/// without treating a structurally absent cell as a real NULL.
pub(super) fn diagnostic_witness(
    table: &DataTable,
    row: usize,
    bytes: &mut usize,
) -> Result<[u8; 32]> {
    fingerprint_row(table, row, bytes, true)
}

fn fingerprint_row(
    table: &DataTable,
    row: usize,
    bytes: &mut usize,
    allow_missing: bool,
) -> Result<[u8; 32]> {
    let mut hash = blake3::Hasher::new();
    let count = table.col_count();
    ensure!(
        row < table.row_count() && count > 0,
        "{}",
        t("relmap.trail_scope")
    );
    hash.update(&(count as u64).to_le_bytes());
    for (col, meta) in table.columns.iter().enumerate() {
        let value = table.get(row, col);
        if !allow_missing && value.is_none() {
            anyhow::bail!("{}", t("relmap.trail_scope"));
        }
        let size = match value {
            Some(
                CellValue::String(s)
                | CellValue::Date(s)
                | CellValue::DateTime(s)
                | CellValue::Nested(s),
            ) => s.len(),
            Some(CellValue::Binary(b)) => b.len(),
            _ => 8,
        };
        let next = bytes
            .saturating_add(size)
            .saturating_add(meta.name.len())
            .saturating_add(meta.data_type.len())
            .saturating_add(32);
        ensure!(next <= PROOF_BYTES, "{}", t("relmap.trail_capped"));
        *bytes = next;
        for name in [&meta.name, &meta.data_type] {
            hash.update(&(name.len() as u64).to_le_bytes());
            hash.update(name.as_bytes());
        }
        if allow_missing {
            hash.update(&[
                u8::from(table.rows[row].get(col).is_some()),
                u8::from(value.is_some()),
            ]);
        }
        if let Some(value) = value {
            hash_relation_cell(&mut hash, value);
        }
    }
    Ok(*hash.finalize().as_bytes())
}

pub(super) fn snippet(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let mut out: String = chars
        .by_ref()
        .take(max)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if chars.next().is_some() {
        out.push_str("...");
    }
    out
}

fn row_preview(table: &DataTable, row: usize, pairs: &[(usize, usize)]) -> String {
    let context = table
        .columns
        .iter()
        .enumerate()
        .find(|(i, column)| {
            !pairs.iter().any(|pair| pair.1 == *i)
                && matches!(
                    column.name.to_ascii_lowercase().as_str(),
                    "name"
                        | "city"
                        | "stadt"
                        | "firma"
                        | "company"
                        | "company_name"
                        | "firmenname"
                        | "title"
                        | "ort"
                        | "email"
                )
        })
        .or_else(|| {
            table
                .columns
                .iter()
                .enumerate()
                .find(|(i, _)| !pairs.iter().any(|pair| pair.1 == *i))
        });
    pairs
        .iter()
        .take(2)
        .map(|pair| pair.1)
        .chain(context.map(|(i, _)| i))
        .filter_map(|i| {
            let value = match table.get(row, i)? {
                CellValue::String(s)
                | CellValue::Nested(s)
                | CellValue::Date(s)
                | CellValue::DateTime(s) => snippet(s, 36),
                CellValue::Binary(bytes) => format!("{} bytes", bytes.len()),
                CellValue::Null => "NULL".into(),
                value => value.to_string(),
            };
            Some(format!("{}={value}", snippet(&table.columns[i].name, 24)))
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

pub(super) fn can_start(app: &OctaApp) -> bool {
    app.tabs.get(app.active_tab).is_some_and(|tab| {
        complete(tab)
            && tab
                .table_state
                .selected_cell
                .is_some_and(|(row, _)| row < tab.table.row_count())
    })
}

impl Draft {
    pub(super) fn from_selection(app: &OctaApp) -> Option<Self> {
        let source = app.tabs.get(app.active_tab)?;
        let (row, _) = source.table_state.selected_cell?;
        let mut bytes = 0;
        let evidence = row_fingerprint(&source.table, row, &mut bytes);
        let (evidence, error) = match evidence {
            Ok(digest) => (digest, None),
            Err(error) => ([0; 32], Some(format!("{error:#}"))),
        };
        Some(Self {
            start: Start {
                anchor: Anchor::capture(source),
                row,
                evidence,
            },
            steps: vec![Step::default()],
            checked: None,
            diagram: None,
            exceptions: None,
            export_result: None,
            comparison: comparison::State::default(),
            error,
        })
    }

    fn snapshot_steps(
        &self,
        app: &OctaApp,
        metadata: Option<Metadata<'_>>,
        steps: &[Step],
    ) -> Result<Snapshot> {
        let mut from = tab(app, self.start.anchor.id)?;
        let mut bytes = 0;
        ensure!(
            complete(from)
                && self.start.anchor.confirms(from)
                && row_fingerprint(&from.table, self.start.row, &mut bytes)? == self.start.evidence,
            "{}",
            t("relmap.trail_stale")
        );
        let mut tables = vec![from];
        let mut bindings = Vec::with_capacity(steps.len());
        for step in steps {
            let to = tab(app, step.target.context(t("relmap.trail_scope"))?)?;
            ensure!(complete(to), "{}: {}", t("relmap.trail_scope"), label(to));
            let pairs: Vec<_> = if let Some(chosen) = &step.declared {
                let mut options = metadata.context(t("relmap.trail_stale"))?.options(from, to);
                let named = options.remove(chosen).context(t("relmap.trail_stale"))?;
                named
                    .iter()
                    .map(|(a, b)| {
                        Ok((Field::resolve(from, a, None)?, Field::resolve(to, b, None)?))
                    })
                    .collect::<Result<_>>()?
            } else {
                step.manual
                    .iter()
                    .map(|(a, b)| {
                        let a = a.as_ref().context(t("relmap.trail_scope"))?;
                        let b = b.as_ref().context(t("relmap.trail_scope"))?;
                        Ok((
                            Field::resolve(from, &a.name, Some(&a.data_type))?,
                            Field::resolve(to, &b.name, Some(&b.data_type))?,
                        ))
                    })
                    .collect::<Result<_>>()?
            };
            ensure!(
                !pairs.is_empty() && pairs.len() <= PAIRS,
                "{}",
                t("relmap.trail_scope")
            );
            let distinct = |side: fn(&(usize, usize)) -> usize| {
                pairs.iter().map(side).collect::<HashSet<_>>().len() == pairs.len()
            };
            ensure!(
                distinct(|p| p.0) && distinct(|p| p.1),
                "{}",
                t("relmap.trail_scope")
            );
            bindings.push((to.id, pairs));
            tables.push(to);
            from = to;
        }
        let hops = bindings
            .iter()
            .enumerate()
            .map(|(i, (_, pairs))| trail_eval::Hop {
                from: &tables[i].table,
                to: &tables[i + 1].table,
                pairs,
            })
            .collect::<Vec<_>>();
        let report = trail_eval::evaluate(self.start.row, &hops)?;
        let mut witnesses = HashMap::new();
        for (i, stage) in report.stages.iter().enumerate() {
            let target = tables[i + 1];
            for path in &stage.paths {
                let &row = path.last().context(t("relmap.trail_stale"))?;
                if let std::collections::hash_map::Entry::Vacant(slot) =
                    witnesses.entry((target.id, row))
                {
                    slot.insert(Witness {
                        digest: row_fingerprint(&target.table, row, &mut bytes)?,
                        preview: row_preview(&target.table, row, &bindings[i].1),
                    });
                }
            }
        }
        Ok(Snapshot {
            report,
            witnesses,
            bindings,
        })
    }

    fn check_steps(
        &self,
        app: &OctaApp,
        metadata: Option<Metadata<'_>>,
        steps: &[Step],
    ) -> Result<Checked> {
        let snapshot = self.snapshot_steps(app, metadata, steps)?;
        let mut seen = HashSet::new();
        let anchors = snapshot
            .bindings
            .iter()
            .filter(|(id, _)| seen.insert(*id))
            .map(|(id, _)| tab(app, *id).map(Anchor::capture))
            .collect::<Result<_>>()?;
        Ok(Checked { snapshot, anchors })
    }

    fn anchors_current(&self, app: &OctaApp, checked: &Checked) -> bool {
        tab(app, self.start.anchor.id)
            .is_ok_and(|tab| complete(tab) && self.start.anchor.confirms(tab))
            && checked
                .anchors
                .iter()
                .all(|a| tab(app, a.id).is_ok_and(|tab| complete(tab) && a.confirms(tab)))
    }

    fn recheck(
        &self,
        app: &OctaApp,
        metadata: Option<Metadata<'_>>,
        steps: &[Step],
        expected: &Checked,
    ) -> Result<()> {
        ensure!(
            self.anchors_current(app, expected),
            "{}",
            t("relmap.trail_stale")
        );
        let current = self.snapshot_steps(app, metadata, steps)?;
        ensure!(current == expected.snapshot, "{}", t("relmap.trail_stale"));
        Ok(())
    }

    fn diagram_ready(&self, app: &OctaApp) -> bool {
        self.checked.as_ref().is_some_and(|checked| {
            let report = &checked.snapshot.report;
            !report.capped
                && !report.stages.is_empty()
                && report.stages.len() == checked.snapshot.bindings.len()
                && report
                    .stages
                    .iter()
                    .all(|s| s.matches > 0 && s.invalid == 0)
                && self.anchors_current(app, checked)
        })
    }

    fn show_map(&mut self, app: &OctaApp, metadata: Option<Metadata<'_>>) -> Result<()> {
        use super::verified_map::{Link, VerifiedMap};
        self.diagram = None;
        self.exceptions = None;
        self.export_result = None;
        ensure!(self.diagram_ready(app), "{}", t("relmap.trail_stale"));
        let checked = self.checked.as_ref().context(t("relmap.trail_stale"))?;
        self.recheck(app, metadata, &self.steps, checked)?;
        let mut from = tab(app, self.start.anchor.id)?;
        let mut links = Vec::new();
        for ((target, pairs), step) in checked.snapshot.bindings.iter().zip(&self.steps) {
            let to = tab(app, *target)?;
            links.push(Link {
                from,
                to,
                pairs,
                declared: step.declared.as_ref().map(Constraint::label),
            });
            from = to;
        }
        let catalog_scan = links
            .iter()
            .any(|link| link.declared.is_some())
            .then(|| metadata.map(|m| m.scope.scan))
            .flatten();
        self.diagram =
            Some(VerifiedMap::build(&links, catalog_scan).context(t("relmap.trail_capped"))?);
        Ok(())
    }

    pub(super) fn diagram_open(&self) -> bool {
        self.diagram.is_some()
    }

    fn diagram_current(&self, app: &OctaApp, metadata: Option<Metadata<'_>>) -> bool {
        self.diagram_ready(app)
            && self.diagram.as_ref().is_some_and(|map| {
                map.catalog_scan
                    .is_none_or(|scan| metadata.is_some_and(|m| m.scope.scan == scan))
                    && map.shape_current(app)
            })
    }

    pub(super) fn set_diagram_export(&mut self, result: (bool, String)) {
        self.export_result = Some(result);
    }

    pub(super) fn render_diagram(
        &mut self,
        app: &OctaApp,
        metadata: Option<Metadata<'_>>,
        ui: &mut egui::Ui,
        format: &mut super::RelMapExportFormat,
    ) -> (Option<super::MapLayout>, Option<Action>) {
        let current = self.diagram_current(app, metadata);
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().warn_fg_color, error);
        }
        if current && let Some(panel) = &mut self.exceptions {
            use super::unassigned::PanelAction;
            let act = panel.render(app, ui);
            match act {
                Some(PanelAction::Back) => {
                    self.exceptions = None;
                    self.error = None;
                }
                Some(PanelAction::Open(row)) => return (None, Some(Action::JumpUnassigned(row))),
                None => {}
            }
            return (None, None);
        }
        let mut back = false;
        let mut export = false;
        control_row(ui, |ui| {
            back = ui
                .button(t("relmap_verified.back"))
                .on_hover_text(t("relmap_verified.back_hint"))
                .clicked();
            egui::ComboBox::from_id_salt("relmap_verified_format")
                .selected_text(format.label())
                .width(78.0)
                .show_ui(ui, |ui| {
                    for choice in super::RelMapExportFormat::ALL {
                        ui.selectable_value(format, choice, choice.label())
                            .on_hover_text(t("relmap.export_format_hint"));
                    }
                })
                .response
                .on_hover_text(t("relmap.export_format_hint"));
            export = ui
                .add_enabled(current, egui::Button::new(t("relmap.export")))
                .on_hover_text(t("relmap.export_hint"))
                .on_disabled_hover_text(t("relmap.trail_stale"))
                .clicked();
        });
        if back {
            self.diagram = None;
            self.exceptions = None;
            self.export_result = None;
            return (None, None);
        }
        if !current {
            ui.colored_label(ui.visuals().warn_fg_color, t("relmap.trail_stale"));
            return (None, None);
        }
        if let Some((ok, message)) = &self.export_result {
            super::draw_result_message(ui, *ok, message);
        }
        if export {
            let result = self
                .checked
                .as_ref()
                .context(t("relmap.trail_stale"))
                .and_then(|checked| self.recheck(app, metadata, &self.steps, checked));
            if result.is_err()
                || !self
                    .diagram
                    .as_ref()
                    .is_some_and(|diagram| diagram.profiles_current(app))
            {
                self.diagram = None;
                self.checked = None;
                self.error = Some(t("relmap.trail_stale"));
                return (None, None);
            }
        }
        let Some(diagram) = self.diagram.as_mut() else {
            return (None, None);
        };
        let request = diagram.render(ui).map(Action::InspectUnassigned);
        (
            export.then(|| diagram.layout(ui.visuals(), ui.ctx())),
            request,
        )
    }

    fn inspect_unassigned(
        &mut self,
        app: &OctaApp,
        metadata: Option<Metadata<'_>>,
        edge: usize,
    ) -> Result<()> {
        self.exceptions = None;
        ensure!(
            self.diagram_current(app, metadata),
            "{}",
            t("relmap.trail_stale")
        );
        let checked = self.checked.as_ref().context(t("relmap.trail_stale"))?;
        self.recheck(app, metadata, &self.steps, checked)?;
        let binding = self
            .diagram
            .as_ref()
            .and_then(|d| d.binding(edge))
            .context(t("relmap.trail_stale"))?;
        self.exceptions = Some(super::unassigned::Panel::inspect(app, edge, binding)?);
        Ok(())
    }

    fn jump_unassigned(
        &self,
        app: &mut OctaApp,
        metadata: Option<Metadata<'_>>,
        request: super::unassigned::Jump,
    ) -> Result<()> {
        use dbmaster::data::ViewMode;
        ensure!(
            self.diagram_current(app, metadata),
            "{}",
            t("relmap.trail_stale")
        );
        let panel = self.exceptions.as_ref().context(t("relmap.trail_stale"))?;
        ensure!(
            self.diagram
                .as_ref()
                .and_then(|d| d.binding(request.edge))
                .as_ref()
                == Some(&panel.binding),
            "{}",
            t("relmap.trail_stale")
        );
        let (id, row, key_col) = panel.verify_jump(app, request)?;
        let index = app
            .tabs
            .iter()
            .position(|tab| tab.id == id)
            .context(t("relmap.trail_stale"))?;
        let source = &app.tabs[index];
        ensure!(
            source.view_mode == ViewMode::Table,
            "{}",
            t("relmap_unassigned.table_view")
        );
        ensure!(
            !source.table.hidden_rows.contains(&row),
            "{}",
            t("relmap.trail_hidden")
        );
        let col = std::iter::once(key_col)
            .chain(0..source.table.col_count())
            .find(|col| !source.hidden_columns.contains(col))
            .context(t("relmap.trail_hidden"))?;
        let dirty = source.filter_dirty;
        ensure!(
            !dirty || source.colour_filters.is_empty() || !source.colour_filter_needs_full_table(),
            "{}",
            t("relmap.trail_hidden")
        );
        let previous = app.active_tab;
        app.active_tab = index;
        if dirty {
            // Refresh membership using the existing filter settings. Do not
            // reveal filtered rows by clearing or replacing those settings.
            app.recompute_filter();
        }
        if !app.tabs[index].filtered_rows.contains(&row) {
            app.active_tab = previous;
            anyhow::bail!("{}", t("relmap.trail_hidden"));
        }
        app.jump_to_cell(row, col);
        Ok(())
    }

    fn confirm(&mut self, app: &OctaApp, metadata: Option<Metadata<'_>>) -> Result<()> {
        self.diagram = None;
        self.exceptions = None;
        self.export_result = None;
        self.checked = None;
        self.checked = Some(self.check_steps(app, metadata, &self.steps)?);
        Ok(())
    }

    fn jump(
        &self,
        app: &mut OctaApp,
        metadata: Option<Metadata<'_>>,
        stage: usize,
        branch: usize,
    ) -> Result<()> {
        let expected = self.checked.as_ref().context(t("relmap.trail_stale"))?;
        self.recheck(app, metadata, &self.steps, expected)?;
        let current = &expected.snapshot;
        let (id, pairs) = current
            .bindings
            .get(stage)
            .context(t("relmap.trail_stale"))?;
        let &row = current
            .report
            .stages
            .get(stage)
            .and_then(|s| s.paths.get(branch))
            .and_then(|p| p.last())
            .context(t("relmap.trail_stale"))?;
        let index = app
            .tabs
            .iter()
            .position(|tab| tab.id == *id)
            .context(t("relmap.trail_stale"))?;
        let previous = app.active_tab;
        app.active_tab = index;
        app.recompute_filter();
        if !app.tabs[index].filtered_rows.contains(&row) {
            app.active_tab = previous;
            anyhow::bail!("{}", t("relmap.trail_hidden"));
        }
        app.jump_to_cell(row, pairs[0].1);
        Ok(())
    }

    pub(super) fn perform(
        &mut self,
        app: &mut OctaApp,
        metadata: Option<Metadata<'_>>,
        action: Action,
    ) -> bool {
        self.error = None;
        let outcome = match action {
            Action::Confirm => {
                self.comparison.clear_result();
                self.confirm(app, metadata)
            }
            Action::ShowMap => self.show_map(app, metadata),
            Action::InspectUnassigned(edge) => self.inspect_unassigned(app, metadata, edge),
            Action::JumpUnassigned(row) => self.jump_unassigned(app, metadata, row),
            Action::Jump { stage, branch } => self.jump(app, metadata, stage, branch),
            Action::Compare(action) => {
                let mut comparison = std::mem::take(&mut self.comparison);
                let result = comparison.perform(self, app, metadata, action);
                self.comparison = comparison;
                result
            }
        };
        match outcome {
            Ok(()) => matches!(action, Action::Jump { .. } | Action::JumpUnassigned(_)),
            Err(error) => {
                self.error = Some(format!("{error:#}"));
                false
            }
        }
    }

    pub(super) fn render(
        &mut self,
        app: &OctaApp,
        metadata: Option<Metadata<'_>>,
        ui: &mut egui::Ui,
    ) -> Option<Action> {
        let mut action = None;
        let source = tab(app, self.start.anchor.id).ok();
        let prior = self.steps.clone();
        let start = source.map_or_else(|| t("relmap.trail_stale"), label);
        ui.strong(format!(
            "{start} / {} {}",
            t("relmap.trail_row"),
            self.start.row + 1
        ));
        ui.small(t("relmap.trail_hint"));
        let mut previous = source;
        let mut truncate_at = None;
        let mut ready = source.is_some_and(|tab| complete(tab) && self.start.anchor.confirms(tab));
        egui::ScrollArea::vertical()
            .id_salt("relmap_trail_form")
            .max_height(if self.comparison.has_base() {
                186.0
            } else {
                240.0
            })
            .show(ui, |ui| {
                for (i, step) in self.steps.iter_mut().enumerate() {
                    ui.separator();
                    ui.push_id(i, |ui| {
                        let mut target = step.target;
                        let old_label = target
                            .and_then(|id| tab(app, id).ok())
                            .map_or_else(|| t("dialog.pv_pick"), label);
                        control_line(ui, |ui| {
                            ui.strong((i + 1).to_string());
                            egui::ComboBox::from_id_salt("target")
                                .selected_text(old_label)
                                .width(260.0)
                                .show_ui(ui, |ui| {
                                    for choice in &app.tabs {
                                        if complete(choice) && choice.table.col_count() > 0 {
                                            ui.selectable_value(
                                                &mut target,
                                                Some(choice.id),
                                                label(choice),
                                            );
                                        }
                                    }
                                })
                                .response
                                .on_hover_text(t("relmap.trail_scope"));
                        });
                        if target != step.target {
                            *step = Step {
                                target,
                                ..Step::default()
                            };
                            truncate_at = Some(i + 1);
                        }
                        let (Some(from), Some(to)) =
                            (previous, target.and_then(|id| tab(app, id).ok()))
                        else {
                            ready = false;
                            previous = None;
                            return;
                        };
                        previous = Some(to);
                        ready &= complete(from) && complete(to);
                        let choices = metadata.map_or_else(BTreeMap::new, |m| m.options(from, to));
                        if !choices.is_empty() || step.declared.is_some() {
                            control_line(ui, |ui| {
                                egui::ComboBox::from_id_salt("constraint")
                                    .selected_text(step.declared.as_ref().map_or_else(
                                        || t("relmap.trail_manual"),
                                        Constraint::label,
                                    ))
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut step.declared,
                                            None,
                                            t("relmap.trail_manual"),
                                        );
                                        for key in choices.keys() {
                                            ui.selectable_value(
                                                &mut step.declared,
                                                Some(key.clone()),
                                                key.label(),
                                            );
                                        }
                                    })
                                    .response
                                    .on_hover_text(t("relmap.db_scan_hint"));
                            });
                        }
                        if let Some(chosen) = &step.declared {
                            if let Some(pairs) = choices.get(chosen) {
                                for (a, b) in pairs {
                                    ui.small(format!("{a} -> {b}"));
                                }
                            } else {
                                ready = false;
                                ui.small(t("relmap.trail_stale"));
                            }
                        } else {
                            control_line(ui, |ui| {
                                ui.small(format!(
                                    "{} -> {}",
                                    from.title_display(),
                                    to.title_display()
                                ));
                            });
                            for (j, (a, b)) in step.manual.iter_mut().enumerate() {
                                ui.push_id(j, |ui| {
                                    control_line(ui, |ui| {
                                        field_picker(ui, "left", from, a);
                                        ui.label("=");
                                        field_picker(ui, "right", to, b);
                                    })
                                });
                            }
                            ready &= step.manual.iter().all(|(a, b)| a.is_some() && b.is_some());
                            control_row(ui, |ui| {
                                if ui
                                    .add_enabled(
                                        step.manual.len() < PAIRS,
                                        egui::Button::new(t("relmap.trail_add_pair")),
                                    )
                                    .on_hover_text(t("relmap.trail_hint"))
                                    .clicked()
                                {
                                    step.manual.push((None, None));
                                    ready = false;
                                }
                                if ui
                                    .add_enabled(step.manual.len() > 1, egui::Button::new("-"))
                                    .on_hover_text(t("relmap.trail_remove"))
                                    .clicked()
                                {
                                    step.manual.pop();
                                }
                            });
                        }
                    });
                    if truncate_at.is_some() {
                        break;
                    }
                }
            });
        if let Some(len) = truncate_at {
            self.steps.truncate(len);
        }
        control_row(ui, |ui| {
            if ui
                .add_enabled(
                    self.steps.len() < STEPS
                        && self.steps.last().is_some_and(|s| s.target.is_some()),
                    egui::Button::new(t("relmap.trail_add")),
                )
                .on_hover_text(t("relmap.trail_hint"))
                .clicked()
            {
                self.steps.push(Step::default());
                ready = false;
            }
            if ui
                .add_enabled(self.steps.len() > 1, egui::Button::new("-"))
                .on_hover_text(t("relmap.trail_remove"))
                .clicked()
            {
                self.steps.pop();
            }
            let check = ui
                .add_enabled(ready, egui::Button::new(t("relmap.trail_run")))
                .on_hover_text(t("relmap.trail_hint"))
                .on_disabled_hover_text(t("relmap.trail_scope"));
            if check.clicked() {
                action = Some(Action::Confirm);
            }
        });
        if self.steps != prior {
            self.checked = None;
            self.comparison.clear_result();
            self.error = None;
        }
        if ui
            .add_enabled(
                self.diagram_ready(app),
                egui::Button::new(t("relmap_verified.show")),
            )
            .on_hover_text(t("relmap_verified.show_hint"))
            .on_disabled_hover_text(t("relmap.trail_scope"))
            .clicked()
        {
            action = Some(Action::ShowMap);
        }
        let mut comparison = std::mem::take(&mut self.comparison);
        let compare_action = comparison.render(self, app, metadata, ready, ui);
        let showing_compare = comparison.has_review();
        self.comparison = comparison;
        if let Some(compare_action) = compare_action {
            action = Some(Action::Compare(compare_action));
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().warn_fg_color, error);
        }
        if !showing_compare && let Some(checked) = &self.checked {
            let snapshot = &checked.snapshot;
            egui::ScrollArea::vertical()
                .id_salt("relmap_trail_results")
                .max_height(230.0)
                .show(ui, |ui| {
                    for (i, stage) in snapshot.report.stages.iter().enumerate() {
                        let target = tab(app, snapshot.bindings[i].0)
                            .map_or_else(|_| t("relmap.trail_stale"), label);
                        ui.strong(format!("{} / {target}", i + 1));
                        ui.small(
                            t("relmap.trail_counts")
                                .replace("{matched}", &stage.matches.to_string())
                                .replace("{missing}", &stage.missing.to_string())
                                .replace("{blank}", &stage.blank.to_string())
                                .replace("{invalid}", &stage.invalid.to_string()),
                        );
                        for (branch, path) in stage.paths.iter().enumerate() {
                            let shown = path
                                .iter()
                                .map(|r| (r + 1).to_string())
                                .collect::<Vec<_>>()
                                .join(" -> ");
                            control_line(ui, |ui| {
                                if ui
                                    .button(format!("{}: {shown}", t("relmap.trail_open")))
                                    .on_hover_text(t("relmap.trail_open_hint"))
                                    .clicked()
                                {
                                    action = Some(Action::Jump { stage: i, branch });
                                }
                                if let Some(row) = path.last()
                                    && let Some(witness) =
                                        snapshot.witnesses.get(&(snapshot.bindings[i].0, *row))
                                {
                                    ui.small(&witness.preview);
                                }
                            });
                        }
                    }
                    if snapshot.report.capped {
                        ui.strong(t("relmap.trail_capped"));
                    }
                });
        }
        action
    }
}

fn field_picker(ui: &mut egui::Ui, id: &str, tab: &TabState, chosen: &mut Option<Field>) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(
            chosen
                .as_ref()
                .map_or_else(|| t("dialog.pv_pick"), |f| f.name.clone()),
        )
        .width(150.0)
        .show_ui(ui, |ui| {
            for column in &tab.table.columns {
                if Field::resolve(tab, &column.name, None).is_ok() {
                    let _ = ui.selectable_value(chosen, Some(Field::new(column)), &column.name);
                }
            }
        })
        .response
        .on_hover_text(t("relmap.trail_hint"));
}

#[cfg(test)]
#[path = "trail_tests.rs"]
mod tests;
