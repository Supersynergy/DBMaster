//! Comparison and explicitly confirmed calculations over one session's paths.

use super::*;
use crate::app::dialogs::add_column::sum_proven_cells;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::app::dialogs::rel_map) enum Side {
    A,
    B,
}

impl Side {
    fn name(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
        }
    }
}

#[derive(Clone, Copy)]
pub(in crate::app::dialogs::rel_map) enum Action {
    PinA,
    RestoreA,
    Compare,
    Choose(Side),
    Calculate,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Operation {
    #[default]
    TargetCount,
    PathCount,
    Sum,
}

impl Operation {
    fn title(self) -> String {
        t(match self {
            Self::TargetCount => "relmap.trail_count_targets",
            Self::PathCount => "relmap.trail_count_paths",
            Self::Sum => "relmap.trail_sum",
        })
    }
}

/// A route definition is not a set of terminal rows. Preserve its individual
/// column pairs, the order of its hops, and how the user chose them.
struct Route {
    steps: Vec<Step>,
    checked: Checked,
    catalog: Option<CatalogScope>,
    detail: Vec<String>,
    endpoint: TabId,
}

impl Route {
    fn capture(draft: &Draft, app: &OctaApp, metadata: Option<Metadata<'_>>) -> Result<Self> {
        let steps = draft.steps.clone();
        let checked = draft.check_steps(app, metadata, &steps)?;
        let mut from = tab(app, draft.start.anchor.id)?;
        let mut detail = Vec::with_capacity(steps.len());
        for (i, ((id, pairs), step)) in checked.snapshot.bindings.iter().zip(&steps).enumerate() {
            let to = tab(app, *id)?;
            let chosen = step
                .declared
                .as_ref()
                .map_or_else(|| t("relmap.trail_manual"), Constraint::label);
            let columns = pairs
                .iter()
                .map(|&(left, right)| {
                    let left = &from.table.columns[left].name;
                    let right = &to.table.columns[right].name;
                    format!("{left} = {right}")
                })
                .collect::<Vec<_>>()
                .join(", ");
            detail.push(format!(
                "{}. {} -> {}: {chosen} ({columns})",
                i + 1,
                label(from),
                label(to)
            ));
            from = to;
        }
        let catalog = steps
            .iter()
            .any(|s| s.declared.is_some())
            .then(|| metadata.map(|m| m.scope.clone()))
            .flatten();
        Ok(Self {
            steps,
            checked,
            catalog,
            detail,
            endpoint: from.id,
        })
    }

    fn current(&self, draft: &Draft, app: &OctaApp, metadata: Option<Metadata<'_>>) -> bool {
        draft.anchors_current(app, &self.checked)
            && self
                .catalog
                .as_ref()
                .is_none_or(|c| metadata.is_some_and(|m| m.scope == c))
    }

    fn recheck(&self, draft: &Draft, app: &OctaApp, metadata: Option<Metadata<'_>>) -> Result<()> {
        ensure!(
            self.current(draft, app, metadata),
            "{}",
            t("relmap.trail_stale")
        );
        draft.recheck(app, metadata, &self.steps, &self.checked)
    }

    fn end(&self) -> End<'_> {
        End::read(self.endpoint, &self.checked.snapshot)
    }
}

/// End rows from the last *configured* step only. A stopped intermediate
/// frontier is never interpreted as an answer about the destination.
struct End<'a> {
    tab: TabId,
    full: bool,
    rows: BTreeMap<usize, usize>,
    paths: usize,
    witnesses: &'a HashMap<(TabId, usize), Witness>,
}

impl<'a> End<'a> {
    fn read(tab: TabId, snapshot: &'a Snapshot) -> Self {
        let stages = &snapshot.report.stages;
        let last = (stages.len() == snapshot.bindings.len())
            .then(|| stages.last())
            .flatten();
        let full = last.is_some()
            && !snapshot.report.capped
            && stages.iter().all(|stage| stage.invalid == 0);
        let mut rows = BTreeMap::new();
        if let Some(last) = last {
            for path in &last.paths {
                if let Some(&row) = path.last() {
                    *rows.entry(row).or_default() += 1;
                }
            }
        }
        // When clipped, matches can still be an exact number for this stage,
        // but the distinct row set consists only of its witnesses.
        let paths = last.map_or(0, |stage| stage.matches);
        Self {
            tab,
            full,
            rows,
            paths,
            witnesses: &snapshot.witnesses,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Finding {
    Both,
    OnlyA,
    OnlyB,
    BUnverified,
    AUnverified,
}

impl Finding {
    fn title(self) -> &'static str {
        match self {
            Self::Both => caption("In beiden Pfaden", "In both paths"),
            Self::OnlyA => caption("Nur in A", "Only in A"),
            Self::OnlyB => caption("Nur in B", "Only in B"),
            Self::BUnverified => caption("In A belegt; B unklar", "Proven in A; B unverified"),
            Self::AUnverified => caption("In B belegt; A unklar", "Proven in B; A unverified"),
        }
    }
    const ALL: [Self; 5] = [
        Self::Both,
        Self::OnlyA,
        Self::OnlyB,
        Self::BUnverified,
        Self::AUnverified,
    ];
}

#[derive(Debug, Eq, PartialEq)]
struct Delta {
    row: usize,
    finding: Finding,
    in_a: Option<usize>,
    in_b: Option<usize>,
    preview: String,
}

struct ResultSet {
    different_tabs: bool,
    rows: Vec<Delta>,
}

fn compare(a: Option<End<'_>>, b: Option<End<'_>>) -> ResultSet {
    if let (Some(a), Some(b)) = (&a, &b)
        && a.tab != b.tab
    {
        return ResultSet {
            different_tabs: true,
            rows: Vec::new(),
        };
    }
    let mut keys = BTreeMap::<usize, (Option<usize>, Option<usize>)>::new();
    if let Some(a) = &a {
        for (&row, &count) in &a.rows {
            keys.entry(row).or_default().0 = Some(count);
        }
    }
    if let Some(b) = &b {
        for (&row, &count) in &b.rows {
            keys.entry(row).or_default().1 = Some(count);
        }
    }
    let rows = keys
        .into_iter()
        .map(|(row, (in_a, in_b))| {
            let finding = match (in_a, in_b) {
                (Some(_), Some(_)) => Finding::Both,
                (Some(_), None) if b.as_ref().is_some_and(|b| b.full) => Finding::OnlyA,
                (None, Some(_)) if a.as_ref().is_some_and(|a| a.full) => Finding::OnlyB,
                (Some(_), None) => Finding::BUnverified,
                (None, Some(_)) => Finding::AUnverified,
                (None, None) => unreachable!("only rows with proof are in keys"),
            };
            let preview = [&a, &b]
                .into_iter()
                .flatten()
                .find_map(|end| end.witnesses.get(&(end.tab, row)))
                .map_or_else(String::new, |w| w.preview.clone());
            Delta {
                row,
                finding,
                in_a,
                in_b,
                preview,
            }
        })
        .collect();
    ResultSet {
        different_tabs: false,
        rows,
    }
}

struct Review {
    a_error: Option<String>,
    b: Result<Route, String>,
    compared_steps: Vec<Step>,
    result: ResultSet,
}

#[derive(Debug, PartialEq)]
struct Calculation {
    side: Side,
    operation: Operation,
    field: Option<String>,
    value: CellValue,
    status: &'static str,
}

#[derive(Default)]
pub(super) struct State {
    base: Option<Route>,
    review: Option<Review>,
    selected: Option<Side>,
    operation: Operation,
    field: Option<Field>,
    calculation: Option<Calculation>,
}

impl State {
    pub(super) fn clear_result(&mut self) {
        self.review = None;
        self.selected = None;
        self.field = None;
        self.calculation = None;
    }

    pub(super) fn has_base(&self) -> bool {
        self.base.is_some()
    }

    pub(super) fn has_review(&self) -> bool {
        self.review.is_some()
    }

    fn route(&self, side: Side) -> Option<&Route> {
        let review = self.review.as_ref()?;
        match side {
            Side::A if review.a_error.is_none() => self.base.as_ref(),
            Side::A => None,
            Side::B => review.b.as_ref().ok(),
        }
    }

    fn pick(
        &mut self,
        draft: &Draft,
        app: &OctaApp,
        metadata: Option<Metadata<'_>>,
        side: Side,
    ) -> Result<()> {
        // An unsuccessful choice does not keep a previous authorization.
        self.selected = None;
        self.field = None;
        self.calculation = None;
        ensure!(
            self.review
                .as_ref()
                .is_some_and(|r| r.compared_steps == draft.steps),
            "{}",
            t("relmap.trail_stale")
        );
        let route = self.route(side).context(t("relmap.trail_scope"))?;
        ensure!(route.end().full, "{}", t("relmap.trail_capped"));
        route.recheck(draft, app, metadata)?;
        self.selected = Some(side);
        Ok(())
    }

    fn evaluate(
        &self,
        draft: &Draft,
        app: &OctaApp,
        metadata: Option<Metadata<'_>>,
    ) -> Result<Calculation> {
        let side = self.selected.context(t("relmap.trail_calculate_hint"))?;
        ensure!(
            self.review
                .as_ref()
                .is_some_and(|r| r.compared_steps == draft.steps),
            "{}",
            t("relmap.trail_stale")
        );
        let route = self.route(side).context(t("relmap.trail_stale"))?;
        let end = route.end();
        ensure!(end.full, "{}", t("relmap.trail_capped"));
        route.recheck(draft, app, metadata)?;
        let mut field = None;
        let (value, status) = match self.operation {
            Operation::TargetCount => (CellValue::Int(end.rows.len() as i64), "value"),
            Operation::PathCount => (CellValue::Int(end.paths as i64), "value"),
            Operation::Sum => {
                let selected = self
                    .field
                    .as_ref()
                    .context(t("relmap.trail_calculate_hint"))?;
                let tab = tab(app, end.tab)?;
                let idx = Field::resolve(tab, &selected.name, Some(&selected.data_type))?;
                let values = end
                    .rows
                    .keys()
                    .map(|&row| tab.table.get(row, idx).context(t("relmap.trail_stale")))
                    .collect::<Result<Vec<_>>>()?;
                field = Some(selected.name.clone());
                sum_proven_cells(values)
            }
        };
        Ok(Calculation {
            side,
            operation: self.operation,
            field,
            value,
            status,
        })
    }

    pub(super) fn perform(
        &mut self,
        draft: &mut Draft,
        app: &OctaApp,
        metadata: Option<Metadata<'_>>,
        action: Action,
    ) -> Result<()> {
        match action {
            Action::PinA => {
                self.clear_result();
                let route = Route::capture(draft, app, metadata)?;
                self.base = Some(route);
            }
            Action::RestoreA => {
                let base = self.base.as_ref().context(t("relmap.trail_scope"))?;
                draft.steps = base.steps.clone();
                draft.checked = None;
                self.clear_result();
            }
            Action::Compare => {
                self.clear_result();
                let a = self.base.as_ref().context(t("relmap.trail_compare_hint"))?;
                let a_error = a
                    .recheck(draft, app, metadata)
                    .err()
                    .map(|e| format!("{e:#}"));
                let b = Route::capture(draft, app, metadata).map_err(|e| format!("{e:#}"));
                let left = a_error.is_none().then(|| a.end());
                let right = b.as_ref().ok().map(Route::end);
                let result = compare(left, right);
                self.review = Some(Review {
                    a_error,
                    b,
                    compared_steps: draft.steps.clone(),
                    result,
                });
            }
            Action::Choose(side) => self.pick(draft, app, metadata, side)?,
            Action::Calculate => {
                self.calculation = None;
                self.calculation = Some(self.evaluate(draft, app, metadata)?);
            }
        }
        Ok(())
    }

    pub(super) fn render(
        &mut self,
        draft: &Draft,
        app: &OctaApp,
        metadata: Option<Metadata<'_>>,
        ready: bool,
        ui: &mut egui::Ui,
    ) -> Option<Action> {
        let mut action = None;
        ui.separator();
        control_row(ui, |ui| {
            let hint = t("relmap.trail_compare_hint");
            if ui
                .add_enabled(ready, egui::Button::new(t("relmap.trail_pin_a")))
                .on_hover_text(hint.clone())
                .on_disabled_hover_text(t("relmap.trail_scope"))
                .clicked()
            {
                action = Some(Action::PinA);
            }
            if ui
                .add_enabled(
                    self.base.is_some(),
                    egui::Button::new(t("relmap.trail_edit_a")),
                )
                .on_hover_text(hint.clone())
                .on_disabled_hover_text(hint.clone())
                .clicked()
            {
                action = Some(Action::RestoreA);
            }
            if ui
                .add_enabled(
                    ready && self.base.is_some(),
                    egui::Button::new(t("relmap.trail_compare")),
                )
                .on_hover_text(hint.clone())
                .on_disabled_hover_text(hint)
                .clicked()
            {
                action = Some(Action::Compare);
            }
        });
        if let Some(a) = &self.base {
            ui.small(format!(
                "A: {} / {}",
                a.detail.len(),
                tab(app, a.endpoint).map_or_else(|_| t("relmap.trail_stale"), label)
            ));
        }
        let Some(review) = self.review.as_ref() else {
            return action;
        };
        let a = self.route(Side::A);
        let b = self.route(Side::B);
        let stale_a = a.is_some_and(|r| !r.current(draft, app, metadata));
        let stale_b = b.is_some_and(|r| !r.current(draft, app, metadata));
        if stale_a || stale_b {
            self.selected = None;
            self.calculation = None;
            ui.colored_label(ui.visuals().warn_fg_color, t("relmap.trail_stale"));
            return action;
        }

        let enabled = [
            a.is_some_and(|r| r.end().full),
            b.is_some_and(|r| r.end().full),
        ];
        control_row(ui, |ui| {
            let hint = t("relmap.trail_calculate_hint");
            for (i, side) in [Side::A, Side::B].into_iter().enumerate() {
                let name = t("relmap.trail_choose").replace("{side}", side.name());
                if ui
                    .add_enabled(
                        enabled[i],
                        egui::Button::new(name).selected(self.selected == Some(side)),
                    )
                    .on_hover_text(hint.clone())
                    .on_disabled_hover_text(hint.clone())
                    .clicked()
                {
                    action = Some(Action::Choose(side));
                }
            }
        });
        let reserve = if self.selected.is_some() { 80.0 } else { 8.0 };
        let remaining = (ui.available_height() - reserve).clamp(112.0, 245.0);
        egui::ScrollArea::vertical()
            .id_salt("relmap_compare_review")
            .max_height(remaining)
            .show(ui, |ui| {
                render_route(ui, Side::A, a, review.a_error.as_deref());
                render_route(ui, Side::B, b, review.b.as_ref().err().map(String::as_str));
                if review.result.different_tabs {
                    ui.label(caption(
                        "Die Ziel-Tabs sind verschieden. Zeilen werden nicht gleichgesetzt.",
                        "The destination tabs differ. Their rows are not treated as identical.",
                    ));
                } else {
                    control_row(ui, |ui| {
                        for finding in Finding::ALL {
                            let count = review
                                .result
                                .rows
                                .iter()
                                .filter(|row| row.finding == finding)
                                .count();
                            if count > 0 {
                                ui.small(format!("{}: {count}", finding.title()));
                            }
                        }
                    });
                    for row in &review.result.rows {
                        let tally = |val: Option<usize>, complete: bool| match val {
                            Some(n) if complete => n.to_string(),
                            Some(n) => format!(">={n}"),
                            None if complete => "0".into(),
                            None => "?".into(),
                        };
                        ui.small(format!(
                            "{} {} | {} | A: {} / B: {} | {}",
                            t("relmap.trail_row"),
                            row.row + 1,
                            row.finding.title(),
                            tally(row.in_a, enabled[0]),
                            tally(row.in_b, enabled[1]),
                            row.preview
                        ));
                    }
                }
            });
        if let Some(side) = self.selected {
            // Extract the endpoint before mutably borrowing the editor fields.
            if let Some(endpoint) = self.route(side).map(|r| r.endpoint)
                && let Ok(tab) = tab(app, endpoint)
            {
                let before = self.operation;
                let old_field = self.field.clone();
                control_row(ui, |ui| {
                    let hint = t("relmap.trail_calculate_hint");
                    ui.strong(t("relmap.trail_choose").replace("{side}", side.name()));
                    egui::ComboBox::from_id_salt("trail_operation")
                        .selected_text(self.operation.title())
                        .show_ui(ui, |ui| {
                            for op in [Operation::TargetCount, Operation::PathCount, Operation::Sum]
                            {
                                ui.selectable_value(&mut self.operation, op, op.title());
                            }
                        })
                        .response
                        .on_hover_text(hint.clone());
                    if self.operation == Operation::Sum {
                        super::field_picker(ui, "trail_sum_field", tab, &mut self.field);
                    }
                    let ready = self.operation != Operation::Sum || self.field.is_some();
                    if ui
                        .add_enabled(ready, egui::Button::new(t("relmap.trail_calculate")))
                        .on_hover_text(hint.clone())
                        .on_disabled_hover_text(hint)
                        .clicked()
                    {
                        action = Some(Action::Calculate);
                    }
                });
                if before != self.operation || old_field != self.field {
                    self.calculation = None;
                }
            }
        }
        if let Some(answer) = &self.calculation {
            let field = answer
                .field
                .as_ref()
                .map_or_else(String::new, |n| format!(" ({n})"));
            let value = if answer.value == CellValue::Null {
                "NULL".into()
            } else {
                answer.value.to_string()
            };
            let status = match answer.status {
                "value" => "",
                "missing" => caption("Keine Treffer", "No matches"),
                "all_values_missing" => caption("Alle Beträge leer", "All amounts empty"),
                "invalid_amount" => caption("Ungültiger Betrag", "Invalid amount"),
                "overflow" => caption(
                    "Summe nicht exakt darstellbar",
                    "Sum is not exactly representable",
                ),
                other => other,
            };
            ui.label(format!(
                "{} / {}{field}: {value} {status}",
                answer.side.name(),
                answer.operation.title()
            ));
        }
        action
    }
}

fn render_route(ui: &mut egui::Ui, side: Side, route: Option<&Route>, error: Option<&str>) {
    if let Some(route) = route {
        let end = route.end();
        let qualified = if end.full {
            format!(
                "{}: {} / {}: {}",
                t("relmap.trail_count_targets"),
                end.rows.len(),
                t("relmap.trail_count_paths"),
                end.paths
            )
        } else {
            t("relmap.trail_capped")
        };
        egui::CollapsingHeader::new(format!("{} | {qualified}", side.name()))
            .id_salt(("comparison_route", side.name()))
            .show(ui, |ui| {
                for step in &route.detail {
                    ui.small(step);
                }
            });
    } else if let Some(error) = error {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            format!("{}: {error}", side.name()),
        );
    }
}

#[cfg(test)]
#[path = "trail_compare_tests.rs"]
mod tests;
