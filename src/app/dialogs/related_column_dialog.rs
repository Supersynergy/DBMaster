//! Materialised formula columns over a confirmed relationship between loaded tabs.

use std::{borrow::Cow, sync::Arc};

use anyhow::{Context, Result, bail, ensure};
use eframe::egui;
use dbmaster::data::{
    CellValue, DataTable, UndoAction,
    decimal::{Exact, decimal_parts},
    times::{TimeKind, parse_time},
};
use dbmaster::i18n::t;
use dbmaster::ui::control_row::{control_line, control_row};

use super::related_column::{self, Fields, Report, Status, aggregate, refresh};
use crate::app::state::{OctaApp, TabState};

#[path = "related_cases.rs"]
mod cases;
#[path = "related_dependency.rs"]
mod dependency;
#[path = "related_filter_groups.rs"]
mod filter_groups;
#[path = "related_import.rs"]
mod import;

const INPUT_SLOTS: usize = 3 + aggregate::FILTER_LEAVES;
#[path = "related_lineage.rs"]
mod lineage;
#[path = "related_model.rs"]
mod portable_model;
#[path = "related_versions.rs"]
mod versions;

const LOOKUP_STATUSES: [Status; 6] = [
    Status::Value,
    Status::NullValue,
    Status::Missing,
    Status::Ambiguous,
    Status::BlankKey,
    Status::InvalidKey,
];

const AGGREGATE_STATUSES: [aggregate::Status; 8] = [
    aggregate::Status::Value,
    aggregate::Status::Missing,
    aggregate::Status::FilteredOut,
    aggregate::Status::AllValuesMissing,
    aggregate::Status::InvalidAmount,
    aggregate::Status::Overflow,
    aggregate::Status::BlankKey,
    aggregate::Status::InvalidKey,
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Operation {
    #[default]
    Lookup,
    Count,
    Sum,
}

impl Operation {
    fn title(self, de: bool) -> &'static str {
        match self {
            Self::Lookup => label(de, "Einzelwert übernehmen", "Take a single value"),
            Self::Count => label(de, "Zeilen zählen", "Count rows"),
            Self::Sum => label(de, "Werte summieren", "Sum values"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum FilterKind {
    #[default]
    Text,
    TextContains,
    Integer,
    IntegerCompare(aggregate::NumberOrder),
    DecimalCompare(aggregate::NumberOrder),
    DateCompare(aggregate::NumberOrder),
    ClockCompare(aggregate::NumberOrder),
    TimestampCompare(aggregate::NumberOrder),
    True,
    False,
    Null,
}

impl FilterKind {
    const SIMPLE: [Self; 5] = [
        Self::Text,
        Self::Integer,
        Self::True,
        Self::False,
        Self::Null,
    ];
    const GROUP_ONLY: [Self; 25] = [
        Self::TextContains,
        Self::IntegerCompare(aggregate::NumberOrder::Less),
        Self::IntegerCompare(aggregate::NumberOrder::AtMost),
        Self::IntegerCompare(aggregate::NumberOrder::Greater),
        Self::IntegerCompare(aggregate::NumberOrder::AtLeast),
        Self::DecimalCompare(aggregate::NumberOrder::Equal),
        Self::DecimalCompare(aggregate::NumberOrder::Less),
        Self::DecimalCompare(aggregate::NumberOrder::AtMost),
        Self::DecimalCompare(aggregate::NumberOrder::Greater),
        Self::DecimalCompare(aggregate::NumberOrder::AtLeast),
        Self::DateCompare(aggregate::NumberOrder::Equal),
        Self::DateCompare(aggregate::NumberOrder::Less),
        Self::DateCompare(aggregate::NumberOrder::AtMost),
        Self::DateCompare(aggregate::NumberOrder::Greater),
        Self::DateCompare(aggregate::NumberOrder::AtLeast),
        Self::ClockCompare(aggregate::NumberOrder::Equal),
        Self::ClockCompare(aggregate::NumberOrder::Less),
        Self::ClockCompare(aggregate::NumberOrder::AtMost),
        Self::ClockCompare(aggregate::NumberOrder::Greater),
        Self::ClockCompare(aggregate::NumberOrder::AtLeast),
        Self::TimestampCompare(aggregate::NumberOrder::Equal),
        Self::TimestampCompare(aggregate::NumberOrder::Less),
        Self::TimestampCompare(aggregate::NumberOrder::AtMost),
        Self::TimestampCompare(aggregate::NumberOrder::Greater),
        Self::TimestampCompare(aggregate::NumberOrder::AtLeast),
    ];

    fn title(self, de: bool) -> Cow<'static, str> {
        match self {
            Self::Text => "Text".into(),
            Self::TextContains => format!("Text: {}", t("cond_op.contains")).into(),
            Self::Integer => label(de, "Ganze Zahl", "Whole number").into(),
            Self::IntegerCompare(order) => format!(
                "{} {}",
                label(de, "Ganze Zahl", "Whole number"),
                order.symbol()
            )
            .into(),
            Self::DecimalCompare(order) => {
                format!("{} {}", t("related_group.decimal_filter"), order.symbol()).into()
            }
            Self::DateCompare(order) => {
                format!("{} {}", t("related_group.date_filter"), order.symbol()).into()
            }
            Self::ClockCompare(order) => {
                format!("{} {}", t("related_group.clock_filter"), order.symbol()).into()
            }
            Self::TimestampCompare(order) => {
                format!("{} {}", t("related_group.timestamp_filter"), order.symbol()).into()
            }
            Self::True => label(de, "Wahr", "True").into(),
            Self::False => label(de, "Falsch", "False").into(),
            Self::Null => "NULL".into(),
        }
    }

    fn comparison_title(self, de: bool, grouped: bool) -> Cow<'static, str> {
        match (self, grouped) {
            (Self::Text, true) => format!("Text: {}", t("cond_op.eq")).into(),
            (Self::Integer, true) => format!("{} =", self.title(de)).into(),
            _ => self.title(de),
        }
    }

    fn term_hint(self) -> Option<&'static str> {
        match self {
            Self::DecimalCompare(_) => Some("related_group.decimal_filter_hint"),
            Self::DateCompare(_) => Some("related_group.date_filter_hint"),
            Self::ClockCompare(_) => Some("related_group.clock_filter_hint"),
            Self::TimestampCompare(_) => Some("related_group.timestamp_filter_hint"),
            _ => None,
        }
    }

    /// Only exclude comparisons whose binding requires declared metadata.
    /// The general comparisons still work on typed cells in mixed columns.
    fn available_for(self, column_type: Option<&str>) -> bool {
        match self {
            Self::DecimalCompare(_) => column_type.and_then(decimal_parts).is_some(),
            Self::DateCompare(_) => matches!(column_type, Some("Date" | "Date32" | "Date64")),
            Self::ClockCompare(_) => {
                column_type.and_then(TimeKind::of_type) == Some(TimeKind::Time)
            }
            Self::TimestampCompare(_) => column_type.is_some_and(unzoned_timestamp),
            _ => true,
        }
    }

    fn has_term(self) -> bool {
        matches!(
            self,
            Self::Text
                | Self::TextContains
                | Self::Integer
                | Self::IntegerCompare(_)
                | Self::DecimalCompare(_)
                | Self::DateCompare(_)
                | Self::ClockCompare(_)
                | Self::TimestampCompare(_)
        )
    }
}

fn unzoned_timestamp(column_type: &str) -> bool {
    let Some(inner) = column_type
        .strip_prefix("Timestamp(")
        .and_then(|s| s.strip_suffix(')'))
    else {
        return false;
    };
    let (unit, zone) = inner.split_once(',').unwrap_or((inner, "None"));
    zone.trim() == "None"
        && matches!(
            unit.trim(),
            "Second"
                | "Millisecond"
                | "Microsecond"
                | "Nanosecond"
                | "s"
                | "ms"
                | "µs"
                | "us"
                | "ns"
        )
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Filter {
    enabled: bool,
    column: Option<String>,
    kind: FilterKind,
    term: String,
}

impl Filter {
    fn bind(
        &self,
        reference: &DataTable,
        followed: Option<usize>,
        de: bool,
    ) -> Result<Option<(usize, aggregate::Criterion<'_>)>> {
        if !self.enabled {
            return Ok(None);
        }
        ensure!(
            FilterKind::SIMPLE.contains(&self.kind),
            "{}",
            label(
                de,
                "Dieser Vergleich braucht eine Filtergruppe.",
                "This comparison requires a filter group."
            )
        );
        self.bind_condition(reference, followed, de).map(Some)
    }

    fn bind_condition(
        &self,
        reference: &DataTable,
        followed: Option<usize>,
        de: bool,
    ) -> Result<(usize, aggregate::Criterion<'_>)> {
        let index = input_column(
            reference,
            self.column.as_deref(),
            followed,
            label(
                de,
                "Wähle die eindeutige Filterspalte im Referenztab.",
                "Select a unique filter column in the reference tab.",
            ),
        )?;
        let criterion = match self.kind {
            FilterKind::Text => aggregate::Criterion::Text(&self.term),
            FilterKind::TextContains => {
                ensure!(
                    !self.term.is_empty(),
                    "{}",
                    label(
                        de,
                        "Gib einen nicht leeren Textteil ein.",
                        "Enter non-empty text to find."
                    )
                );
                aggregate::Criterion::TextContains(&self.term)
            }
            FilterKind::Integer | FilterKind::IntegerCompare(_) => {
                let value = self.term.trim().parse::<i64>().context(label(
                    de,
                    "Gib eine gültige ganze Zahl ein.",
                    "Enter a valid whole number.",
                ))?;
                match self.kind {
                    FilterKind::IntegerCompare(order) => {
                        aggregate::Criterion::IntegerCompare(order, value)
                    }
                    _ => aggregate::Criterion::Integer(value),
                }
            }
            FilterKind::DecimalCompare(order) => {
                use dbmaster::data::decimal::{Exact, decimal_parts};
                let (precision, scale) = decimal_parts(&reference.columns[index].data_type)
                    .context(label(
                        de,
                        "Wähle für den Dezimalvergleich eine Decimal128-Spalte.",
                        "Select a Decimal128 column for decimal comparison.",
                    ))?;
                let term = self.term.trim();
                let normalized = if term.contains(',') {
                    term.replace(',', ".").into()
                } else {
                    Cow::Borrowed(term)
                };
                let limit = Exact::parse(&normalized)
                    .and_then(|value| aggregate::DecimalLimit::new(order, value, precision, scale))
                    .with_context(|| t("related_group.decimal_filter_hint"))?;
                aggregate::Criterion::DecimalCompare(limit)
            }
            FilterKind::DateCompare(order) => {
                let column_type = reference.columns[index].data_type.as_str();
                ensure!(
                    self.kind.available_for(Some(column_type)),
                    "{}",
                    t("related_group.date_filter_hint")
                );
                let term = self.term.trim();
                let date = chrono::NaiveDate::parse_from_str(term, "%Y-%m-%d")
                    .ok()
                    .filter(|date| date.to_string() == term && term.len() == 10)
                    .with_context(|| t("related_group.date_filter_hint"))?;
                aggregate::Criterion::DateCompare(order, date)
            }
            FilterKind::ClockCompare(order) => {
                ensure!(
                    self.kind
                        .available_for(Some(&reference.columns[index].data_type)),
                    "{}",
                    t("related_group.clock_filter_hint")
                );
                let term = self.term.trim();
                let time = (term.len() <= 24)
                    .then(|| parse_time(term))
                    .flatten()
                    .with_context(|| t("related_group.clock_filter_hint"))?;
                aggregate::Criterion::ClockCompare(order, time)
            }
            FilterKind::TimestampCompare(order) => {
                ensure!(
                    self.kind
                        .available_for(Some(&reference.columns[index].data_type)),
                    "{}",
                    t("related_group.timestamp_filter_hint")
                );
                let timestamp = aggregate::local_timestamp(self.term.trim())
                    .with_context(|| t("related_group.timestamp_filter_hint"))?;
                aggregate::Criterion::TimestampCompare(order, timestamp)
            }
            FilterKind::True => aggregate::Criterion::Boolean(true),
            FilterKind::False => aggregate::Criterion::Boolean(false),
            FilterKind::Null => aggregate::Criterion::Null,
        };
        Ok((index, criterion))
    }

    fn render(&mut self, table: &DataTable, ui: &mut egui::Ui, de: bool) {
        control_line(ui, |ui| {
            ui.checkbox(
                &mut self.enabled,
                label(de, "Referenzzeilen filtern", "Filter reference rows"),
            );
        });
        if !self.enabled {
            return;
        }
        self.render_condition(table, ui, de, false);
        ui.small(label(
            de,
            "Text wird nicht umgewandelt; Leertext ist nicht NULL.",
            "Text is not converted; empty text is not NULL.",
        ));
    }

    fn render_condition(&mut self, table: &DataTable, ui: &mut egui::Ui, de: bool, grouped: bool) {
        pick_column(
            ui,
            "related_filter",
            label(de, "Filterspalte", "Filter column"),
            &mut self.column,
            table,
            de,
        );
        let column_type = self.column.as_deref().and_then(|name| {
            let mut matching = table.columns.iter().filter(|col| col.name == name);
            let col = matching.next()?;
            matching.next().is_none().then_some(col.data_type.as_str())
        });
        control_row(ui, |ui| {
            ui.label(if grouped {
                label(de, "Vergleich", "Comparison")
            } else {
                label(de, "Ist exakt", "Exactly matches")
            });
            egui::ComboBox::from_id_salt("related_filter_kind")
                .selected_text(self.kind.comparison_title(de, grouped).as_ref())
                .show_ui(ui, |ui| {
                    let extra = if grouped {
                        &FilterKind::GROUP_ONLY[..]
                    } else {
                        &[]
                    };
                    for &kind in FilterKind::SIMPLE
                        .iter()
                        .chain(extra)
                        .filter(|kind| kind.available_for(column_type))
                    {
                        let option = ui.selectable_value(
                            &mut self.kind,
                            kind,
                            kind.comparison_title(de, grouped).as_ref(),
                        );
                        if let Some(hint) = kind.term_hint() {
                            option.on_hover_text(t(hint));
                        }
                    }
                })
                .response
                .on_hover_text(label(
                    de,
                    "Vergleicht Werte ohne Umwandlung der Spaltentypen.",
                    "Compares values without converting column types.",
                ));
            if self.kind.has_term() {
                let input = dbmaster::ui::control_row::control_text_edit(
                    ui,
                    128.0,
                    egui::TextEdit::singleline(&mut self.term)
                        .char_limit(4096)
                        .hint_text(match self.kind {
                            FilterKind::ClockCompare(_) => "09:30",
                            FilterKind::TimestampCompare(_) => "2026-03-01 09:30",
                            _ => label(de, "Vergleichswert", "Compare with"),
                        }),
                );
                if let Some(hint) = self.kind.term_hint() {
                    input.on_hover_text(t(hint));
                }
            }
        });
        if !self.kind.available_for(column_type)
            && let Some(hint) = self.kind.term_hint()
        {
            ui.weak(t(hint));
        }
    }
}

fn current_input_names<'a>(
    fields: ResolvedFields<'_>,
    source: &'a TabState,
    reference: &'a TabState,
) -> [Option<&'a str>; INPUT_SLOTS] {
    let columns = lineage::field_columns(fields);
    std::array::from_fn(|i| {
        let table = if i == 0 {
            &source.table
        } else {
            &reference.table
        };
        columns[i].map(|column| table.columns[column].name.as_str())
    })
}

#[derive(Clone, Copy)]
enum ResolvedFields<'a> {
    Lookup(Fields),
    Aggregate(aggregate::Spec<'a>),
}

#[derive(Clone, Copy)]
enum RowStatus {
    Lookup(Status),
    Aggregate(aggregate::Status),
}

impl RowStatus {
    fn code(self) -> &'static str {
        match self {
            Self::Lookup(status) => status.code(),
            Self::Aggregate(status) => status.code(),
        }
    }

    fn title(self, de: bool) -> &'static str {
        match self {
            Self::Lookup(status) => status_label(status, de),
            Self::Aggregate(status) => match status {
                aggregate::Status::Value => label(de, "Berechnet", "Calculated"),
                aggregate::Status::Missing => {
                    label(de, "Keine verknüpften Zeilen", "No related rows")
                }
                aggregate::Status::FilteredOut => {
                    label(de, "Keine Zeile im Filter", "No rows pass the filter")
                }
                aggregate::Status::AllValuesMissing => {
                    label(de, "Alle Werte leer", "All values blank")
                }
                aggregate::Status::InvalidAmount => {
                    label(de, "Ungültiger Betrag", "Invalid amount")
                }
                aggregate::Status::Overflow => {
                    label(de, "Nicht exakt darstellbar", "Cannot represent exactly")
                }
                aggregate::Status::BlankKey => status_label(Status::BlankKey, de),
                aggregate::Status::InvalidKey => status_label(Status::InvalidKey, de),
            },
        }
    }
}

fn label(de: bool, german: &'static str, english: &'static str) -> &'static str {
    if de { german } else { english }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Choice {
    reference: Option<u64>,
    source_key: Option<String>,
    reference_key: Option<String>,
    reference_value: Option<String>,
    abort_missing: bool,
    leave_ambiguous_blank: bool,
    operation: Operation,
    filter: Filter,
    rules: Option<filter_groups::Rule>,
    leave_invalid_sums_blank: bool,
}

impl Choice {
    fn named_inputs(&self) -> [Option<&str>; INPUT_SLOTS] {
        let mut names = [None; INPUT_SLOTS];
        names[0] = self.source_key.as_deref();
        names[1] = self.reference_key.as_deref();
        if self.operation != Operation::Count {
            names[2] = self.reference_value.as_deref();
        }
        if self.operation != Operation::Lookup {
            if let Some(tree) = &self.rules {
                names[3..].copy_from_slice(&tree.names());
            } else if self.filter.enabled {
                names[3] = self.filter.column.as_deref();
            }
        }
        names
    }

    fn render_filter(&mut self, table: &DataTable, ui: &mut egui::Ui, de: bool) {
        let mut grouped = self.rules.is_some();
        let change = control_line(ui, |ui| {
            ui.checkbox(&mut grouped, label(de, "UND-/ODER-Gruppen", "AND/OR groups"))
                .on_hover_text(label(
                    de, "Verknüpft typisierte Bedingungen. Abschalten verwirft den Gruppenentwurf und stellt die einfache Bedingung wieder her.",
                    "Combines typed conditions. Switching off discards the group draft and restores the simple condition.",
                )).changed()
        }).inner;
        if change {
            self.rules = grouped.then(|| filter_groups::Rule::from_simple(&self.filter));
        }
        if let Some(tree) = &mut self.rules {
            ui.small(label(
                de,
                "Eine Referenzzeile zählt nur einmal, auch wenn mehrere ODER-Zweige passen.",
                "Each reference row counts once, even if several OR branches match.",
            ));
            tree.render(table, ui, de);
        } else {
            self.filter.render(table, ui, de);
        }
    }

    fn with_current_names(
        &self,
        fields: ResolvedFields<'_>,
        source: &TabState,
        reference: &TabState,
    ) -> Self {
        let [key, ref_key, value, filters @ ..] = current_input_names(fields, source, reference);
        let mut choice = self.clone();
        choice.source_key = key.map(str::to_owned);
        choice.reference_key = ref_key.map(str::to_owned);
        if value.is_some() {
            choice.reference_value = value.map(str::to_owned);
        }
        if let Some(tree) = &mut choice.rules {
            if choice.operation != Operation::Lookup {
                tree.set_names(filters);
            }
        } else if filters[0].is_some() {
            choice.filter.column = filters[0].map(str::to_owned);
        }
        choice
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    tab: u64,
    origin: Option<String>,
    sheet: Option<String>,
    db_table: Option<(Option<String>, String)>,
}

impl Identity {
    fn of(tab: &TabState) -> Self {
        Self {
            tab: tab.id.0,
            origin: tab.refresh_source(),
            sheet: tab.sheet_name.clone(),
            db_table: tab
                .table
                .db_meta
                .as_ref()
                .map(|m| (m.schema.clone(), m.table_name.clone())),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Spec {
    source: Identity,
    reference: Identity,
    choice: Choice,
    name: String,
    status_name: String,
    position: usize,
}

const MAX_RECIPES: usize = 16;
const MAX_TRACKED_ROWS: usize = 2 * 1024 * 1024; // 64 MiB of pair digests per tab

pub(crate) struct Recipe {
    spec: Spec,
    input_types: InputTypes,
    output_type: String,
    baseline: refresh::Baseline,
    generation: u64,
    creation_undo: usize,
    output_pin: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    lineage: lineage::Proof,
    cases: cases::Suite,
}

impl Recipe {
    /// Confirm the original insertion is still in the active undo history,
    /// then trace both columns through later operations. Equal names, types
    /// and values alone cannot distinguish a re-created column.
    fn proves_output(&self, table: &DataTable, output: [usize; 2]) -> bool {
        let Some((mut positions, later)) = self.insertion(table) else {
            return false;
        };
        later
            .iter()
            .all(|entry| Self::follow_output(entry, &mut positions))
            && positions == output
    }

    fn claims_column(&self, table: &DataTable, column: usize) -> bool {
        let Some((positions, later)) = self.insertion(table) else {
            return false;
        };
        positions.into_iter().any(|mut i| {
            later
                .iter()
                .all(|entry| Self::follow_columns(entry, std::slice::from_mut(&mut i), true))
                && i == column
        })
    }

    fn insertion<'a>(&self, table: &'a DataTable) -> Option<([usize; 2], &'a [UndoAction])> {
        if self
            .output_pin
            .as_ref()
            .is_none_or(|pin| !pin.load(std::sync::atomic::Ordering::Relaxed))
        {
            return None;
        }
        let Some((UndoAction::Batch(inserted), later)) = table
            .undo_stack
            .get(self.creation_undo..)
            .and_then(|log| log.split_first())
        else {
            return None;
        };
        let positions = [self.spec.position, self.spec.position + 1];
        for (i, ((name, ty), position)) in [
            (self.spec.name.as_str(), self.output_type.as_str()),
            (self.spec.status_name.as_str(), "Utf8"),
        ]
        .into_iter()
        .zip(positions)
        .enumerate()
        {
            if !matches!(
                inserted.get(i),
                Some(UndoAction::InsertColumn { index, name: actual, data_type })
                    if *index == position && actual == name && data_type == ty
            ) {
                return None;
            }
        }
        Some((positions, later))
    }

    fn follow_output(entry: &UndoAction, positions: &mut [usize]) -> bool {
        Self::follow_columns(entry, positions, false)
    }

    fn follow_columns(entry: &UndoAction, positions: &mut [usize], follow_meta: bool) -> bool {
        if let UndoAction::Batch(entries) = entry {
            return entries
                .iter()
                .all(|e| Self::follow_columns(e, positions, follow_meta));
        }
        // Only a graph can recognise an alias to label it unverified.
        // Refresh and lineage still require the untouched output schema.
        if follow_meta
            && matches!(
                entry,
                UndoAction::RenameColumn { .. } | UndoAction::ConvertColumn { .. }
            )
        {
            return true;
        }
        for col in positions {
            match entry {
                UndoAction::InsertColumn { index, .. } if *index <= *col => *col += 1,
                UndoAction::DeleteColumn { index, .. } if *index < *col => *col -= 1,
                UndoAction::DeleteColumn { index, .. }
                | UndoAction::RenameColumn { index, .. }
                | UndoAction::ConvertColumn { col_idx: index, .. }
                    if *index == *col =>
                {
                    return false;
                }
                UndoAction::MoveColumn { from, to } => {
                    *col = if *from == *col {
                        *to
                    } else if *from < *col && *col <= *to {
                        *col - 1
                    } else if *to <= *col && *col < *from {
                        *col + 1
                    } else {
                        *col
                    };
                }
                UndoAction::ReorderColumns { order } => {
                    let Some(new) = order.iter().position(|old| *old == *col) else {
                        return false;
                    };
                    *col = new;
                }
                UndoAction::CellEdit { .. }
                | UndoAction::InsertRow { .. }
                | UndoAction::DeleteRow { .. }
                | UndoAction::MoveRow { .. }
                | UndoAction::ReorderRows { .. }
                | UndoAction::SetMark { .. }
                | UndoAction::InsertColumn { .. }
                | UndoAction::DeleteColumn { .. }
                | UndoAction::RenameColumn { .. }
                | UndoAction::ConvertColumn { .. } => {}
                // These are handled before entering the loop.
                UndoAction::Batch(_) => unreachable!(),
            }
        }
        true
    }
}

#[derive(PartialEq, Eq)]
struct InputTypes {
    key: String,
    ref_key: String,
    value: Option<String>,
    filters: [Option<String>; aggregate::FILTER_LEAVES],
}

impl ResolvedFields<'_> {
    fn source_key(&self) -> usize {
        match self {
            Self::Lookup(f) => f.source_key,
            Self::Aggregate(f) => f.source_key,
        }
    }

    fn types(&self, source: &DataTable, reference: &DataTable) -> InputTypes {
        let columns = lineage::field_columns(*self);
        let at = |slot: usize| columns[slot].map(|i| reference.columns[i].data_type.clone());
        InputTypes {
            key: source.columns[self.source_key()].data_type.clone(),
            ref_key: at(1).expect("reference key"),
            value: at(2),
            filters: std::array::from_fn(|i| at(i + 3)),
        }
    }
}

struct Calculation {
    digest: [u8; 32],
    lineage_digest: [u8; 32],
    output_type: String,
    answers: Vec<(CellValue, &'static str)>,
    blocked: bool,
}

#[derive(Clone)]
struct RefreshPreview {
    graph: Arc<dependency::Report>,
    cases: cases::Report,
    generation: u64,
    input: [u8; 32],
    before: [u8; 32],
    changed: usize,
    protected: usize,
    unchanged: usize,
    samples: std::sync::Arc<[refresh::Sample]>,
    numeric_text: bool,
    renames: Vec<InputRename>,
    filter_summary: Option<String>,
    blocked: Option<&'static str>,
}

#[derive(Clone)]
struct Example {
    source_row: usize,
    reference_row: Option<usize>,
    group: Option<aggregate::Evidence>,
    key: String,
    value: String,
    status: RowStatus,
}

#[derive(Clone)]
struct Preview {
    graph: Arc<dependency::Report>,
    binding: Arc<lineage::ColumnProof>,
    spec: Spec,
    digest: [u8; 32],
    counts: Vec<(RowStatus, usize)>,
    duplicate_keys: Option<usize>,
    blank_ref_keys: usize,
    invalid_ref_keys: usize,
    examples: Vec<Example>,
    blocked: bool,
}

#[derive(Clone, Copy)]
struct RefreshBinding<'a> {
    index: usize,
    recipe: &'a Recipe,
    fields: ResolvedFields<'a>,
    source: &'a TabState,
    reference: &'a TabState,
    output: [usize; 2],
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InputRename {
    slot: usize,
    before: String,
    after: String,
    data_type: String,
}

impl InputRename {
    fn collect(
        choice: &Choice,
        fields: ResolvedFields<'_>,
        source: &TabState,
        reference: &TabState,
    ) -> Vec<Self> {
        let saved = choice.named_inputs();
        let names = current_input_names(fields, source, reference);
        let types = fields.types(&source.table, &reference.table);
        let types = [Some(types.key), Some(types.ref_key), types.value]
            .into_iter()
            .chain(types.filters);
        saved
            .into_iter()
            .zip(names)
            .zip(types)
            .enumerate()
            .filter_map(|(slot, ((before, after), data_type))| {
                let (before, after) = before.zip(after)?;
                (before != after).then(|| InputRename {
                    slot,
                    before: before.into(),
                    after: after.into(),
                    data_type: data_type.expect("type for a resolved input"),
                })
            })
            .collect()
    }

    fn render(items: &[Self], ui: &mut egui::Ui, de: bool) {
        if !items.is_empty() {
            ui.small(label(
                de,
                "Bestätigte Umbenennung der Eingabespalten",
                "Verified input column renames",
            ));
            let roles = [
                label(de, "Zielschlüssel", "Destination key"),
                label(de, "Referenzschlüssel", "Reference key"),
                label(de, "Referenzwert", "Reference value"),
                label(de, "Referenzfilter", "Reference filter"),
            ];
            for input in items {
                ui.small(format!(
                    "{}: {} -> {} ({})",
                    roles[input.slot.min(3)],
                    input.before,
                    input.after,
                    input.data_type,
                ));
            }
        }
    }
}

impl RefreshPreview {
    fn summary(&self, ui: &mut egui::Ui, de: bool) {
        InputRename::render(&self.renames, ui, de);
        if let Some(filter) = &self.filter_summary {
            ui.small(format!("{}: {filter}", label(de, "Filter", "Filter")));
        }
        for (caption, count) in [
            (label(de, "Änderbar", "Can update"), self.changed),
            (label(de, "Geschützt", "Protected"), self.protected),
            (label(de, "Unverändert", "Unchanged"), self.unchanged),
        ] {
            ui.small(format!("{caption}: {count}"));
        }
        self.cases.render(ui);
        if !self.cases.passed() {
            ui.colored_label(ui.visuals().error_fg_color, t("formula_cases.failed"));
        }
        if let Some(blocked) = self.blocked {
            ui.colored_label(ui.visuals().warn_fg_color, blocked);
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Draft {
    pub(super) enabled: bool,
    focus_name: bool,
    choice: Choice,
    preview: Option<Preview>,
    refresh_name: Option<String>,
    refresh_preview: Option<RefreshPreview>,
    cases_panel: cases::Panel,
    preview_open: bool,
    lineage_requested: bool,
    graph_open: bool,
    graph_view: Option<Arc<dependency::Report>>,
    error: Option<String>,
}

pub(super) fn complete(tab: &TabState) -> bool {
    tab.large.is_none()
        && !tab.source_has_more()
        && !tab.loading_all
        && tab.bg_loading_done.load(std::sync::atomic::Ordering::Relaxed)
        && tab.server_view.as_ref().is_none_or(|view| view.filters.is_empty())
        && !tab.raw_content_modified
        && tab.parse_error_banner.is_none()
        && tab.table.row_offset == 0
        && tab.view_task.is_none()
        && !tab.holds_rows()
        && !tab.bg_can_load_more
        && !tab.is_chart_tab
        // The API client can return a capped page without DataTable::total_rows.
        && tab.api_origin.is_none()
}

fn column(table: &DataTable, name: Option<&str>, error: &str) -> Result<usize> {
    let name = name.ok_or_else(|| anyhow::anyhow!("{error}"))?;
    let mut matches = table
        .columns
        .iter()
        .enumerate()
        .filter(|(_, c)| c.name == name);
    let (index, _) = matches.next().with_context(|| error.to_owned())?;
    ensure!(matches.next().is_none(), "{error}");
    Ok(index)
}

fn input_column(
    table: &DataTable,
    name: Option<&str>,
    followed: Option<usize>,
    error: &str,
) -> Result<usize> {
    let name = match followed {
        Some(i) => Some(
            table
                .columns
                .get(i)
                .with_context(|| error.to_owned())?
                .name
                .as_str(),
        ),
        None => name,
    };
    column(table, name, error)
}

fn caption(tab: &TabState) -> String {
    // Don't render a remote endpoint or its credentials. For local files
    // show enough location to distinguish equally named tabs.
    let title = tab.title_display();
    if tab.db_origin.is_some() || tab.cloud_origin.is_some() || tab.api_origin.is_some() {
        return title;
    }
    tab.table
        .source_path
        .as_deref()
        .map_or_else(|| title.clone(), |path| format!("{title} — {path}"))
}

fn compact(value: Option<&CellValue>) -> String {
    match value {
        None | Some(CellValue::Null) => "NULL".into(),
        Some(CellValue::Binary(bytes)) => format!("{} bytes", bytes.len()),
        Some(CellValue::String(text)) if text.is_empty() => "\"\"".into(),
        Some(
            CellValue::String(text)
            | CellValue::Nested(text)
            | CellValue::Date(text)
            | CellValue::DateTime(text),
        ) => text
            .chars()
            .take(120)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect(),
        Some(value) => value.to_string(),
    }
}

fn typed_value(value: Option<&CellValue>, de: bool, numeric_text: bool) -> String {
    let Some(value) = value else {
        return label(de, "Kein Referenzwert", "No reference value").into();
    };
    let kind = match value {
        CellValue::Null => return "NULL".into(),
        CellValue::String(text) if text.is_empty() => label(de, "Leertext", "Empty text"),
        CellValue::String(text) if text.trim().is_empty() => {
            return label(de, "Text nur aus Leerraum", "Whitespace-only text").into();
        }
        CellValue::String(_) if numeric_text && Exact::of_cell(value).is_some() => {
            label(de, "Zahl als Text gespeichert", "Number stored as text")
        }
        CellValue::String(_) => label(de, "Text", "Text"),
        CellValue::Int(_) | CellValue::Float(_) => label(de, "Zahl", "Number"),
        CellValue::Bool(_) => label(de, "Wahrheitswert", "Boolean"),
        CellValue::Date(_) => label(de, "Datum", "Date"),
        CellValue::DateTime(_) => label(de, "Zeitstempel", "Timestamp"),
        CellValue::Time(_) => label(de, "Uhrzeit", "Time"),
        CellValue::Duration(_) => label(de, "Dauer", "Duration"),
        CellValue::Nested(_) => label(de, "Struktur", "Structured value"),
        CellValue::Binary(_) => label(de, "Binärdaten", "Binary data"),
    };
    format!("{} ({kind})", compact(Some(value)))
}

fn status_label(status: Status, de: bool) -> &'static str {
    match status {
        Status::Value => label(de, "Eindeutig", "Matched"),
        Status::NullValue => label(de, "Eindeutig, Wert NULL", "Matched, NULL value"),
        Status::Missing => label(de, "Kein Treffer", "No match"),
        Status::Ambiguous => label(de, "Mehrdeutig", "Ambiguous"),
        Status::BlankKey => label(de, "Schlüssel leer", "Blank key"),
        Status::InvalidKey => label(de, "Schlüsseltyp nicht unterstützt", "Unsupported key type"),
    }
}

impl Draft {
    pub(super) fn open_groups(reference: Option<u64>) -> Self {
        Self {
            enabled: true,
            focus_name: true,
            choice: Choice {
                operation: Operation::Count,
                reference,
                rules: Some(filter_groups::Rule::from_simple(&Filter::default())),
                ..Choice::default()
            },
            ..Self::default()
        }
    }

    pub(super) fn take_name_focus(&mut self) -> bool {
        std::mem::take(&mut self.focus_name)
    }

    pub(super) fn open_refresh(tab: &TabState) -> Option<Self> {
        let selected = tab
            .table_state
            .selected_cell
            .and_then(|(_, c)| tab.table.columns.get(c));
        let recipe = selected
            .and_then(|column| {
                tab.related_recipes
                    .iter()
                    .find(|r| r.spec.name == column.name || r.spec.status_name == column.name)
            })
            .or_else(|| tab.related_recipes.last())?;
        Some(Self {
            enabled: true,
            refresh_name: Some(recipe.spec.name.clone()),
            ..Self::default()
        })
    }

    #[cfg(test)]
    pub(super) fn testing(
        reference: u64,
        leave_ambiguous_blank: bool,
        abort_missing: bool,
    ) -> Self {
        Self {
            enabled: true,
            choice: Choice {
                reference: Some(reference),
                source_key: Some("company_id".into()),
                reference_key: Some("company_id".into()),
                reference_value: Some("score".into()),
                leave_ambiguous_blank,
                abort_missing,
                ..Choice::default()
            },
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(super) fn testing_aggregate(
        reference: u64,
        sum: bool,
        filter: Option<(&str, &str)>,
        leave_invalid_sums_blank: bool,
    ) -> Self {
        let mut draft = Self::testing(reference, false, false);
        draft.choice.operation = if sum {
            Operation::Sum
        } else {
            Operation::Count
        };
        if let Some((column, term)) = filter {
            draft.choice.filter = Filter {
                enabled: true,
                column: Some(column.into()),
                term: term.into(),
                ..Filter::default()
            };
        }
        draft.choice.leave_invalid_sums_blank = leave_invalid_sums_blank;
        draft
    }

    #[cfg(test)]
    pub(super) fn checked_values(&self) -> Vec<(usize, &str, &'static str)> {
        self.preview
            .as_ref()
            .expect("checked relationship")
            .examples
            .iter()
            .map(|example| {
                (
                    example.source_row,
                    example.value.as_str(),
                    example.status.title(false),
                )
            })
            .collect()
    }

    pub(super) fn ready(&self) -> bool {
        if self.is_refresh() {
            self.refresh_preview
                .as_ref()
                .is_some_and(|p| p.changed > 0 && p.blocked.is_none() && p.cases.passed())
        } else {
            self.preview.as_ref().is_some_and(|p| !p.blocked)
        }
    }

    pub(super) fn is_refresh(&self) -> bool {
        self.enabled && self.refresh_name.is_some()
    }

    #[cfg(test)]
    pub(super) fn testing_count_with_groups(reference: u64, advanced: bool) -> Self {
        use filter_groups::Rule;
        let condition = |column: &str, kind, term: &str| {
            Rule::Condition(Filter {
                enabled: true,
                column: Some(column.into()),
                kind,
                term: term.into(),
            })
        };
        let text_kind = if advanced {
            FilterKind::TextContains
        } else {
            FilterKind::Text
        };
        let number_kind = if advanced {
            FilterKind::IntegerCompare(aggregate::NumberOrder::AtMost)
        } else {
            FilterKind::Integer
        };
        let mut draft = Self::testing_aggregate(reference, false, None, false);
        draft.choice.rules = Some(Rule::Group {
            logic: aggregate::Logic::All,
            children: vec![
                condition("state", text_kind, if advanced { "ope" } else { "open" }),
                Rule::Group {
                    logic: aggregate::Logic::Any,
                    children: vec![
                        condition("score", number_kind, "0"),
                        condition("score", FilterKind::Integer, "1"),
                        condition("state", FilterKind::Text, "open"),
                    ],
                },
            ],
        });
        draft
    }

    #[cfg(test)]
    pub(super) fn testing_decimal_group(reference: u64, sum: bool) -> Self {
        use filter_groups::Rule;
        let condition = |column: &str, kind, term: &str| {
            Rule::Condition(Filter {
                enabled: true,
                column: Some(column.into()),
                kind,
                term: term.into(),
            })
        };
        let mut draft = Self::testing_aggregate(reference, sum, None, false);
        draft.choice.rules = Some(Rule::Group {
            logic: aggregate::Logic::All,
            children: vec![
                condition("state", FilterKind::Text, "open"),
                condition(
                    "score",
                    FilterKind::DecimalCompare(aggregate::NumberOrder::Greater),
                    "10,005",
                ),
            ],
        });
        draft
    }

    #[cfg(test)]
    pub(super) fn select_refresh(&mut self, name: &str) {
        self.refresh_name = Some(name.into());
    }

    fn bind_at<'a, 'b>(
        choice: &'b Choice,
        app: &'a OctaApp,
        source: &'a TabState,
        proof: Option<&lineage::ColumnProof>,
        de: bool,
    ) -> Result<(ResolvedFields<'b>, &'a TabState, &'a TabState)> {
        ensure!(
            source.api_origin.is_none(),
            "{}",
            label(
                de,
                "Für diesen API-Tab ist die Vollständigkeit nicht belegt.",
                "Completeness is not verified for this API tab."
            )
        );
        ensure!(
            complete(source) && source.table.row_count() > 0,
            "{}",
            label(
                de,
                "Lade zuerst alle Zeilen des Zieltabs.",
                "Load all rows of the destination tab first."
            )
        );
        let reference = choice
            .reference
            .and_then(|id| app.tabs.iter().find(|t| t.id.0 == id && source.id != t.id))
            .context(label(
                de,
                "Wähle einen anderen, geöffneten Referenztab.",
                "Select another open tab as the reference.",
            ))?;
        ensure!(
            reference.api_origin.is_none(),
            "{}",
            label(
                de,
                "Für diesen API-Tab ist die Vollständigkeit nicht belegt.",
                "Completeness is not verified for this API tab."
            )
        );
        ensure!(
            complete(reference),
            "{}",
            label(
                de,
                "Die Referenztabelle muss vollständig geladen sein.",
                "The reference table must be fully loaded."
            )
        );
        // Fall back to the saved names only for the existing dependency
        // diagnostics. The graph and lineage still require column proof
        // before any change, export or version application is accepted.
        let [key, ref_key, ref_value, ref_filters @ ..] = proof
            .filter(|proof| proof.captured_names_match(choice.named_inputs()))
            .and_then(|proof| proof.follow(source, reference, false))
            .unwrap_or_default();
        let source_key = input_column(
            &source.table,
            choice.source_key.as_deref(),
            key,
            label(
                de,
                "Wähle eine eindeutige Schlüsselspalte im Zieltab.",
                "Choose a unique key column in the destination tab.",
            ),
        )?;
        let reference_key = input_column(
            &reference.table,
            choice.reference_key.as_deref(),
            ref_key,
            label(
                de,
                "Wähle eine eindeutige Schlüsselspalte im Referenztab.",
                "Choose a unique key column in the reference tab.",
            ),
        )?;
        let value = || {
            input_column(
                &reference.table,
                choice.reference_value.as_deref(),
                ref_value,
                label(
                    de,
                    "Wähle eine eindeutige Wertespalte im Referenztab.",
                    "Choose a unique value column in the reference tab.",
                ),
            )
        };
        let fields = match choice.operation {
            Operation::Lookup => ResolvedFields::Lookup(Fields {
                source_key,
                reference_key,
                reference_value: value()?,
            }),
            op => ResolvedFields::Aggregate(aggregate::Spec {
                source_key,
                reference_key,
                value: if op == Operation::Sum {
                    Some(value()?)
                } else {
                    None
                },
                criterion: if choice.rules.is_none() {
                    choice.filter.bind(&reference.table, ref_filters[0], de)?
                } else {
                    None
                },
                program: choice
                    .rules
                    .as_ref()
                    .map(|tree| tree.compile(&reference.table, ref_filters, de))
                    .transpose()?,
            }),
        };
        Ok((fields, source, reference))
    }

    fn validate<'a, 'b>(
        &'b self,
        app: &'a OctaApp,
        de: bool,
    ) -> Result<(Spec, ResolvedFields<'b>, &'a TabState, &'a TabState)> {
        ensure!(
            !app.is_readonly(),
            "{}",
            label(
                de,
                "Der Zieltab ist schreibgeschützt.",
                "The destination tab is read-only."
            )
        );
        self.validate_shape(app, de)
    }

    fn validate_shape<'a, 'b>(
        &'b self,
        app: &'a OctaApp,
        de: bool,
    ) -> Result<(Spec, ResolvedFields<'b>, &'a TabState, &'a TabState)> {
        let (fields, source, reference) =
            Self::bind_at(&self.choice, app, &app.tabs[app.active_tab], None, de)?;
        let name = source.new_col_name.trim();
        ensure!(
            !name.is_empty(),
            "{}",
            label(
                de,
                "Gib der Ergebnisspalte einen Namen.",
                "Name the output column."
            )
        );
        let status_name = format!("{name}_status");
        ensure!(
            !source
                .table
                .columns
                .iter()
                .any(|c| c.name.eq_ignore_ascii_case(name)
                    || c.name.eq_ignore_ascii_case(&status_name)),
            "{}",
            label(
                de,
                "Ergebnis- oder Statusspalte existiert schon. Wähle einen anderen Namen.",
                "The output or status column already exists. Choose another name."
            )
        );
        let max = source.table.col_count() + 1;
        let typed = source.insert_col_at_text.trim();
        let position = if typed.is_empty() {
            source.insert_col_at.unwrap_or(max - 1).min(max - 1)
        } else {
            typed
                .parse::<usize>()
                .ok()
                .filter(|v| (1..=max).contains(v))
                .map(|v| v - 1)
                .context(label(
                    de,
                    "Ungültige Einfügeposition.",
                    "Invalid insertion position.",
                ))?
        };
        let spec = Spec {
            source: Identity::of(source),
            reference: Identity::of(reference),
            choice: self.choice.clone(),
            name: name.into(),
            status_name,
            position,
        };
        Ok((spec, fields, source, reference))
    }

    fn lookup_blocked(choice: &Choice, report: &Report) -> bool {
        report.invalid_ref_keys > 0
            || report.count(Status::InvalidKey) > 0
            || choice.abort_missing
                && (report.count(Status::Missing) + report.count(Status::BlankKey) > 0)
            || !choice.leave_ambiguous_blank && report.count(Status::Ambiguous) > 0
    }

    fn aggregate_blocked(choice: &Choice, report: &aggregate::Report) -> bool {
        use aggregate::Status as A;
        report.invalid_ref_keys > 0
            || report.count(A::InvalidKey) > 0
            || (choice.abort_missing && report.count(A::Missing) + report.count(A::BlankKey) > 0)
            || (!choice.leave_invalid_sums_blank
                && report.count(A::InvalidAmount) + report.count(A::Overflow) > 0)
    }

    pub(super) fn check(&mut self, app: &OctaApp, de: bool) -> Result<()> {
        self.preview = None;
        self.refresh_preview = None;
        self.graph_view = None;
        self.error = None;
        if let Some(name) = &self.refresh_name {
            let binding = Self::bind_refresh(app, name, de)?;
            let graph = Arc::new(dependency::tracked(app, binding, de));
            self.graph_view = Some(graph.clone());
            graph.ensure_verified()?;
            self.refresh_preview = Some(Self::plan_refresh(binding, graph, de)?);
            return Ok(());
        }
        let (spec, fields, source, reference) = self.validate(app, de)?;
        let graph = Arc::new(dependency::draft(app, &spec, fields, source, reference, de));
        if let Err(error) = graph.ensure_verified() {
            self.graph_view = Some(graph);
            return Err(error);
        }
        let binding = Arc::new(lineage::ColumnProof::new(fields, source, reference));
        self.preview = Some(match fields {
            ResolvedFields::Lookup(fields) => {
                let report =
                    related_column::evaluate(&source.table, &reference.table, fields, false)?;
                let numeric_text =
                    decimal_parts(&reference.table.columns[fields.reference_value].data_type)
                        .is_some();
                let examples = report
                    .sample
                    .iter()
                    .map(|&(row, found)| Example {
                        source_row: row + 1,
                        reference_row: found.reference_row.map(|r| r + 1),
                        group: None,
                        key: compact(source.table.get(row, fields.source_key)),
                        value: typed_value(
                            found
                                .reference_row
                                .and_then(|r| reference.table.get(r, fields.reference_value)),
                            de,
                            numeric_text,
                        ),
                        status: RowStatus::Lookup(found.status),
                    })
                    .collect();
                Preview {
                    graph: graph.clone(),
                    binding: binding.clone(),
                    spec,
                    digest: report.digest,
                    counts: LOOKUP_STATUSES
                        .into_iter()
                        .map(|status| (RowStatus::Lookup(status), report.count(status)))
                        .collect(),
                    duplicate_keys: Some(report.duplicate_keys),
                    blank_ref_keys: report.blank_ref_keys,
                    invalid_ref_keys: report.invalid_ref_keys,
                    examples,
                    blocked: Self::lookup_blocked(&self.choice, &report),
                }
            }
            ResolvedFields::Aggregate(fields) => {
                let source_key = fields.source_key;
                let report = aggregate::evaluate(&source.table, &reference.table, fields, false)?;
                let examples = report
                    .sample
                    .iter()
                    .map(|sample| Example {
                        source_row: sample.source_row + 1,
                        reference_row: None,
                        group: Some(sample.evidence.clone()),
                        key: compact(source.table.get(sample.source_row, source_key)),
                        value: typed_value(Some(&sample.outcome.value), de, fields.value.is_some()),
                        status: RowStatus::Aggregate(sample.outcome.status),
                    })
                    .collect();
                Preview {
                    graph: graph.clone(),
                    binding: binding.clone(),
                    spec,
                    digest: report.digest,
                    counts: AGGREGATE_STATUSES
                        .into_iter()
                        .map(|status| (RowStatus::Aggregate(status), report.count(status)))
                        .collect(),
                    duplicate_keys: None,
                    blank_ref_keys: report.blank_ref_keys,
                    invalid_ref_keys: report.invalid_ref_keys,
                    examples,
                    blocked: Self::aggregate_blocked(&self.choice, &report),
                }
            }
        });
        self.graph_view = Some(graph);
        Ok(())
    }

    pub(super) fn apply(&mut self, app: &mut OctaApp, de: bool) -> Result<()> {
        if let Some(name) = &self.refresh_name {
            let expected = self.refresh_preview.take().context(Self::check_again(de))?;
            return Self::apply_refresh(app, name, &expected, de);
        }
        // The Preview button is the confirmation for the selected relationship
        // and policies. A second check binds every relevant value to that proof.
        let expected = self.preview.take().context(label(
            de,
            "Prüfe die Beziehung zuerst.",
            "Check the relationship first.",
        ))?;
        let (spec, fields, source, reference) = self.validate(app, de)?;
        ensure!(
            spec == expected.spec,
            "{}",
            label(
                de,
                "Die Auswahl hat sich geändert. Prüfe sie erneut.",
                "The selection changed. Check it again."
            )
        );
        ensure!(
            !expected.blocked,
            "{}",
            label(
                de,
                "Die Vorschau hat die Berechnung gesperrt.",
                "The preview blocked this calculation."
            )
        );
        let current = dependency::draft(app, &spec, fields, source, reference, de);
        current.ensure_verified()?;
        ensure!(
            current == *expected.graph
                && expected.binding.confirms(fields, source, reference, false),
            "{}",
            t("formula_deps.changed")
        );
        let unchanged = label(
            de,
            "Die Quelldaten haben sich geändert. Prüfe die Beziehung erneut.",
            "The input data changed. Check the relationship again.",
        );
        let source_key = fields.source_key();
        let input_types = fields.types(&source.table, &reference.table);
        let calc = Self::calculate(&self.choice, fields, source, reference)?;
        ensure!(
            calc.digest == expected.digest && !calc.blocked,
            "{unchanged}"
        );
        let existing = source
            .related_recipes
            .iter()
            .filter(|r| r.spec.name != spec.name);
        let tracked_rows = existing.clone().map(|r| r.baseline.len()).sum::<usize>();
        let track = existing.count() < MAX_RECIPES
            && tracked_rows.saturating_add(calc.answers.len()) <= MAX_TRACKED_ROWS;
        let recipe = track
            .then(|| -> Result<_> {
                Ok(Recipe {
                    baseline: refresh::Baseline::capture(&source.table, source_key, &calc.answers)?,
                    generation: 0,
                    creation_undo: source.table.undo_stack.len(),
                    output_pin: None,
                    output_type: calc.output_type.clone(),
                    input_types,
                    spec: spec.clone(),
                    lineage: lineage::Proof::new(calc.lineage_digest, fields, source, reference),
                    cases: cases::Suite::default(),
                })
            })
            .transpose()?;

        // No source writes before all keys and outputs are validated. Use the
        // same undoable edit mechanism as the other formula-column modes.
        let dest = &mut app.tabs[app.active_tab];
        let start = dest.table.undo_stack.len();
        dest.table
            .insert_column(spec.position, spec.name.clone(), calc.output_type);
        dest.table
            .insert_column(spec.position + 1, spec.status_name, "Utf8".into());
        for (row, (value, status)) in calc.answers.into_iter().enumerate() {
            if !matches!(value, CellValue::Null) {
                dest.table.set(row, spec.position, value);
            }
            dest.table
                .set(row, spec.position + 1, CellValue::String(status.to_owned()));
        }
        dest.table.coalesce_undo_since(start);
        if let Some((row, _)) = dest.table_state.selected_cell {
            dest.table_state.selected_cell = Some((row, spec.position));
        }
        dest.table_state.widths_initialized = false;
        dest.filter_dirty = true;
        dest.related_recipes.retain(|r| r.spec.name != spec.name);
        if let Some(mut recipe) = recipe {
            recipe.output_pin = Some(dest.pin_related_history());
            dest.related_recipes.push(recipe);
        } else {
            app.status_message = Some((label(
                de,
                "Spalten eingefügt, aber nicht für erneute Prüfung gemerkt: Sitzungslimit erreicht.",
                "Columns inserted but not tracked for rechecking: session limit reached.",
            ).into(), std::time::Instant::now()));
        }
        self.error = None;
        Ok(())
    }

    fn calculate(
        choice: &Choice,
        fields: ResolvedFields<'_>,
        source: &TabState,
        reference: &TabState,
    ) -> Result<Calculation> {
        Self::calculate_tables(choice, fields, &source.table, &reference.table)
    }

    fn calculate_tables(
        choice: &Choice,
        fields: ResolvedFields<'_>,
        source: &DataTable,
        reference: &DataTable,
    ) -> Result<Calculation> {
        let calc = match fields {
            ResolvedFields::Lookup(fields) => {
                let report = related_column::evaluate(source, reference, fields, true)?;
                let blocked = Self::lookup_blocked(choice, &report);
                let answers = report
                    .rows
                    .context("lookup did not return results")?
                    .into_iter()
                    .map(|found| {
                        let value = found
                            .reference_row
                            .and_then(|r| reference.get(r, fields.reference_value))
                            .cloned()
                            .unwrap_or(CellValue::Null);
                        (value, found.status.code())
                    })
                    .collect();
                Calculation {
                    output_type: reference.columns[fields.reference_value].data_type.clone(),
                    digest: report.digest,
                    lineage_digest: report.lineage_digest,
                    answers,
                    blocked,
                }
            }
            ResolvedFields::Aggregate(fields) => {
                let is_count = fields.value.is_none();
                let report = aggregate::evaluate(source, reference, fields, true)?;
                let blocked = Self::aggregate_blocked(choice, &report);
                let rows = report.rows.context("aggregation did not return results")?;
                let output_type = if is_count {
                    "Int64".into()
                } else {
                    dbmaster::data::column_type_from_cells(rows.iter().map(|row| &row.value))
                };
                Calculation {
                    output_type,
                    digest: report.digest,
                    lineage_digest: report.lineage_digest,
                    answers: rows
                        .into_iter()
                        .map(|row| (row.value, row.status.code()))
                        .collect(),
                    blocked,
                }
            }
        };
        ensure!(
            calc.answers.len() == source.row_count(),
            "related formula returned the wrong number of rows"
        );
        Ok(calc)
    }

    fn check_again(de: bool) -> &'static str {
        label(
            de,
            "Eingaben oder Ergebnisse haben sich geändert. Prüfe die Änderungen erneut.",
            "Inputs or outputs changed. Check the changes again.",
        )
    }

    fn bind_refresh<'a>(app: &'a OctaApp, name: &str, de: bool) -> Result<RefreshBinding<'a>> {
        ensure!(
            !app.is_readonly(),
            "{}",
            label(
                de,
                "Der Zieltab ist schreibgeschützt.",
                "The destination tab is read-only."
            )
        );
        Self::bind_tracked(app, &app.tabs[app.active_tab], name, de)
    }

    fn bind_tracked<'a>(
        app: &'a OctaApp,
        source: &'a TabState,
        name: &str,
        de: bool,
    ) -> Result<RefreshBinding<'a>> {
        let index = source
            .related_recipes
            .iter()
            .position(|recipe| recipe.spec.name == name)
            .context(label(
                de,
                "Keine Berechnung für diese Spalte gemerkt.",
                "No calculation tracked for this column.",
            ))?;
        let recipe = &source.related_recipes[index];
        let spec = &recipe.spec;
        let (fields, source, reference) = Self::bind_at(
            &spec.choice,
            app,
            source,
            Some(recipe.lineage.column_proof()),
            de,
        )?;
        ensure!(
            spec.source == Identity::of(source) && spec.reference == Identity::of(reference),
            "{}",
            label(
                de,
                "Der Ziel- oder Referenztab ist nicht mehr derselbe.",
                "The destination or reference tab is no longer the same."
            )
        );
        ensure!(
            recipe.input_types == fields.types(&source.table, &reference.table),
            "{}",
            label(
                de,
                "Ein Eingabespaltentyp hat sich geändert. Lege eine neue Berechnung an.",
                "An input column type changed. Create a new calculation."
            )
        );
        let missing = label(
            de,
            "Die Ergebnis- und Statusspalte müssen unter ihren ursprünglichen Namen eindeutig vorhanden sein.",
            "Output and status columns must exist under their unique original names.",
        );
        let output = [
            column(&source.table, Some(&spec.name), missing)?,
            column(&source.table, Some(&spec.status_name), missing)?,
        ];
        ensure!(
            source.table.columns[output[0]].data_type == recipe.output_type
                && source.table.columns[output[1]].data_type == "Utf8",
            "{}",
            label(
                de,
                "Der Typ der Ergebnis- oder Statusspalte hat sich geändert.",
                "The output or status column type changed."
            )
        );
        ensure!(
            recipe.proves_output(&source.table, output),
            "{}",
            label(
                de,
                "Die ursprünglichen Ausgabespalten sind nicht mehr nachweisbar. Lege eine neue Berechnung an.",
                "The original output columns can no longer be verified. Create a new calculation."
            )
        );
        Ok(RefreshBinding {
            index,
            recipe,
            fields,
            source,
            reference,
            output,
        })
    }

    fn refresh_block(recipe: &Recipe, calc: &Calculation, de: bool) -> Option<&'static str> {
        if calc.blocked {
            return Some(label(
                de,
                "Die gespeicherten Abbruchregeln lassen diese Berechnung nicht zu.",
                "The saved abort rules prevent this calculation.",
            ));
        }
        let fits = calc.output_type == recipe.output_type
            || recipe.spec.choice.operation == Operation::Sum
                && calc.answers.iter().all(|(value, _)| {
                    use dbmaster::data::decimal::{Exact, cell_decimal, decimal_parts};
                    matches!(value, CellValue::Null)
                        || decimal_parts(&recipe.output_type).is_some_and(|(p, s)| {
                            // cell_decimal follows DuckDB's rounding behaviour.
                            // Here the round-trip must preserve every digit.
                            let raw = cell_decimal(value, p, s);
                            raw.zip(Exact::of_cell(value)).is_some_and(|(raw, exact)| {
                                exact.same_value(Exact::from_raw(raw, s as u32))
                            })
                        })
                });
        (!fits).then(|| label(de,
            "Neue Werte passen nicht exakt in den bisherigen Spaltentyp. Lege eine neue Berechnung an.",
            "New values do not fit the existing column type exactly. Create a new calculation."))
    }

    fn compare(
        binding: &RefreshBinding<'_>,
        key: usize,
        calc: &Calculation,
        materialize: bool,
        de: bool,
    ) -> Result<refresh::Diff> {
        binding
            .recipe
            .baseline
            .compare(
                &binding.source.table,
                key,
                binding.output,
                &calc.answers,
                materialize,
            )
            .context(label(
                de,
                "Zielzeilen oder Schlüssel lassen sich nicht mehr sicher zuordnen.",
                "Destination rows or keys can no longer be matched safely.",
            ))
    }

    fn plan_refresh(
        binding: RefreshBinding<'_>,
        graph: Arc<dependency::Report>,
        de: bool,
    ) -> Result<RefreshPreview> {
        let key = binding.fields.source_key();
        let calc = Self::calculate(
            &binding.recipe.spec.choice,
            binding.fields,
            binding.source,
            binding.reference,
        )?;
        let diff = Self::compare(&binding, key, &calc, false, de)?;
        Ok(RefreshPreview {
            graph,
            cases: binding.recipe.cases.evaluate(
                &binding,
                &binding.source.table,
                key,
                &calc.answers,
            ),
            generation: binding.recipe.generation,
            input: calc.digest,
            before: diff.before,
            changed: diff.changed,
            protected: diff.protected,
            unchanged: diff.unchanged,
            samples: diff.samples.into(),
            numeric_text: binding.recipe.spec.choice.operation == Operation::Sum
                || decimal_parts(&binding.recipe.output_type).is_some(),
            renames: InputRename::collect(
                &binding.recipe.spec.choice,
                binding.fields,
                binding.source,
                binding.reference,
            ),
            filter_summary: binding
                .recipe
                .spec
                .choice
                .with_current_names(binding.fields, binding.source, binding.reference)
                .rules
                .as_ref()
                .filter(|_| binding.recipe.spec.choice.operation != Operation::Lookup)
                .map(|tree| tree.summary(de)),
            blocked: Self::refresh_block(binding.recipe, &calc, de),
        })
    }

    fn apply_refresh(
        app: &mut OctaApp,
        name: &str,
        expected: &RefreshPreview,
        de: bool,
    ) -> Result<()> {
        let again = Self::check_again(de);
        ensure!(expected.cases.passed(), "{}", t("formula_cases.failed"));
        ensure!(
            expected.blocked.is_none() && expected.changed > 0,
            "{again}"
        );
        let binding = Self::bind_refresh(app, name, de)?;
        ensure!(binding.recipe.generation == expected.generation, "{again}");
        let current = dependency::tracked(app, binding, de);
        current.ensure_verified()?;
        ensure!(current == *expected.graph, "{}", t("formula_deps.changed"));
        let key = binding.fields.source_key();
        let calc = Self::calculate(
            &binding.recipe.spec.choice,
            binding.fields,
            binding.source,
            binding.reference,
        )?;
        ensure!(
            calc.digest == expected.input
                && Self::refresh_block(binding.recipe, &calc, de).is_none(),
            "{again}"
        );
        let cases =
            binding
                .recipe
                .cases
                .evaluate(&binding, &binding.source.table, key, &calc.answers);
        ensure!(cases == expected.cases && cases.passed(), "{again}");
        let diff = Self::compare(&binding, key, &calc, true, de)?;
        ensure!(
            diff.before == expected.before && diff.changed == expected.changed,
            "{again}"
        );
        let rows = diff.rows.context("refresh did not return a change plan")?;
        let [value_col, status_col] = binding.output;
        let index = binding.index;
        let updated_choice = binding.recipe.spec.choice.with_current_names(
            binding.fields,
            binding.source,
            binding.reference,
        );
        let lineage = binding.recipe.lineage.refresh(
            calc.lineage_digest,
            binding.fields,
            binding.source,
            binding.reference,
            &rows,
        );
        let dest = &mut app.tabs[app.active_tab];
        let undo_start = dest.table.undo_stack.len();
        for &row in &rows {
            let (value, status) = &calc.answers[row];
            // Float PartialEq merges signed zero and rejects NaNs. The pair
            // digest uses raw Float bits; set both cells for that same proof.
            dest.table.set(row, value_col, value.clone());
            dest.table
                .set(row, status_col, CellValue::String((*status).into()));
        }
        dest.table.coalesce_undo_since(undo_start);
        let recipe = &mut dest.related_recipes[index];
        recipe.baseline.accept(&rows, &calc.answers);
        recipe.spec.choice = updated_choice;
        recipe.lineage = lineage;
        recipe.generation += 1;
        dest.filter_dirty = true;
        let msg = format!(
            "{}: {}. {}: {}.",
            label(de, "Aktualisiert", "Updated"),
            rows.len(),
            label(de, "Geschützt", "Protected"),
            diff.protected,
        );
        app.status_success = Some(msg.clone());
        app.status_message = Some((msg, std::time::Instant::now()));
        Ok(())
    }

    pub(super) fn take_case_request(&mut self, app: &mut OctaApp, de: bool) {
        if let Some(output) = self.refresh_name.as_deref()
            && let Some(result) = self.cases_panel.apply(app, output, de)
        {
            self.refresh_preview = None;
            self.preview_open = false;
            self.error = result.err().map(|error| format!("{error:#}"));
        }
    }

    pub(super) fn take_lineage_request(
        &mut self,
        app: &OctaApp,
        de: bool,
    ) -> Option<lineage::Report> {
        if !std::mem::take(&mut self.lineage_requested) {
            return None;
        }
        let source = &app.tabs[app.active_tab];
        let (row, _) = source.table_state.selected_cell?;
        let name = self.refresh_name.as_deref()?;
        Some(lineage::report(app, source, name, row, de))
    }

    pub(super) fn open_graph(&mut self, app: &OctaApp, de: bool) {
        let model = if let Some(name) = &self.refresh_name {
            Draft::bind_tracked(app, &app.tabs[app.active_tab], name, de)
                .map(|binding| dependency::tracked(app, binding, de))
        } else {
            self.validate_shape(app, de)
                .map(|(spec, fields, source, reference)| {
                    dependency::draft(app, &spec, fields, source, reference, de)
                })
        };
        self.graph_view = Some(Arc::new(model.unwrap_or_else(dependency::Report::failure)));
        self.graph_open = true;
    }

    fn render_graph(&mut self, app: &OctaApp, ui: &mut egui::Ui, de: bool) {
        let button = ui
            .button(t("formula_deps.inspect"))
            .on_hover_text(t("formula_deps.inspect_hint"));
        let popup_id = egui::Popup::default_response_id(&button);
        if button.clicked() {
            if egui::Popup::is_id_open(ui.ctx(), popup_id) {
                self.graph_open = false;
            } else {
                self.open_graph(app, de);
                self.preview_open = false;
            }
        }
        if let Some(graph) = &self.graph_view {
            egui::Popup::from_response(&button)
                .open_bool(&mut self.graph_open)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .align(egui::RectAlign::TOP_START)
                .show(|ui| {
                    ui.set_min_width(440.0);
                    ui.set_max_width(630.0);
                    graph.render(ui);
                });
        }
    }

    fn render_refresh(&mut self, app: &OctaApp, ui: &mut egui::Ui, de: bool, writable: bool) {
        self.render_graph(app, ui, de);
        let source = &app.tabs[app.active_tab];
        if let Some(recipe) = source
            .related_recipes
            .iter()
            .find(|r| Some(&r.spec.name) == self.refresh_name.as_ref())
        {
            let spec = &recipe.spec;
            let reference = app.tabs.iter().find(|t| t.id.0 == spec.reference.tab);
            let name = reference.map_or_else(
                || label(de, "Tab geschlossen", "Tab closed").into(),
                caption,
            );
            ui.label(format!("{}: {}", spec.choice.operation.title(de), name));
            ui.small(format!(
                "{}: {} / {}",
                label(de, "Schlüssel", "Keys"),
                spec.choice.source_key.as_deref().unwrap_or_default(),
                spec.choice.reference_key.as_deref().unwrap_or_default(),
            ));
            if let Some(value) = &spec.choice.reference_value
                && spec.choice.operation != Operation::Count
            {
                ui.small(format!(
                    "{}: {}",
                    label(de, "Wertespalte", "Value column"),
                    value
                ));
            }
            if spec.choice.operation != Operation::Lookup
                && let Some(rules) = &spec.choice.rules
            {
                ui.small(format!(
                    "{}: {}",
                    label(de, "Filter", "Filter"),
                    rules.summary(de)
                ));
            } else if spec.choice.operation != Operation::Lookup && spec.choice.filter.enabled {
                let Filter {
                    column, kind, term, ..
                } = &spec.choice.filter;
                ui.small(format!(
                    "{}: {} = {} {}",
                    label(de, "Filter", "Filter"),
                    column.as_deref().unwrap_or_default(),
                    kind.title(de),
                    if matches!(kind, FilterKind::Text | FilterKind::Integer) {
                        term
                    } else {
                        ""
                    },
                ));
            }
        }
        if let Some(recipe) = source
            .related_recipes
            .iter()
            .find(|r| Some(&r.spec.name) == self.refresh_name.as_ref())
        {
            ui.push_id(&recipe.spec.name, |ui| {
                self.cases_panel.render(ui, source, recipe, de)
            });
        }
        ui.small(label(
            de,
            "Nur diese Sitzung. Manuell geänderte Werte und ihre Statuszellen bleiben unverändert.",
            "This session only. Manually changed values and their status cells stay unchanged.",
        ));
        let ready = source
            .table_state
            .selected_cell
            .is_some_and(|(row, _)| row < source.table.row_count());
        let hint = t("related_refresh.lineage_hint");
        if ui
            .add_enabled(ready, egui::Button::new(t("related_refresh.lineage")))
            .on_hover_text(hint.clone())
            .on_disabled_hover_text(hint)
            .clicked()
        {
            self.lineage_requested = true;
        }
        let button = ui
            .add_enabled(writable, egui::Button::new(t("related_refresh.check")))
            .on_hover_text(t("related_refresh.check_hint"));
        if button.clicked() {
            if let Err(error) = self.check(app, de) {
                self.report_error(error);
            }
            self.preview_open = self.refresh_preview.is_some();
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if let Some(preview) = &self.refresh_preview {
            // Keep the summary after the detail popup is dismissed.
            preview.summary(ui, de);
            egui::Popup::from_response(&button)
                .open_bool(&mut self.preview_open)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .align(egui::RectAlign::TOP_START)
                .show(|ui| {
                    ui.set_min_width(320.0);
                    ui.set_max_width(424.0);
                    ui.label(label(de, "Bisher und neu", "Before and after"));
                    egui::ScrollArea::vertical()
                        .id_salt("related_refresh_examples")
                        .max_height(136.0)
                        .show(ui, |ui| {
                            for sample in preview.samples.iter() {
                                ui.small(format!(
                                    "{} {}{}",
                                    label(de, "Zeile", "Row"),
                                    sample.row + 1,
                                    if sample.protected {
                                        label(de, " (geschützt)", " (protected)")
                                    } else {
                                        ""
                                    },
                                ));
                                ui.small(format!(
                                    "{}: {} [{}]",
                                    label(de, "Bisher", "Before"),
                                    typed_value(
                                        Some(&sample.old_value),
                                        de,
                                        preview.numeric_text && !sample.protected
                                    ),
                                    compact(Some(&sample.old_status))
                                ));
                                ui.small(format!(
                                    "{}: {} [{}]",
                                    label(de, "Neu", "After"),
                                    typed_value(Some(&sample.new_value), de, preview.numeric_text),
                                    sample.new_status
                                ));
                            }
                        });
                });
        }
    }

    pub(super) fn report_error(&mut self, error: anyhow::Error) {
        self.error = Some(format!("{error:#}"));
    }

    pub(super) fn render(&mut self, app: &OctaApp, ui: &mut egui::Ui, de: bool, writable: bool) {
        let source = &app.tabs[app.active_tab];
        if !source.related_recipes.is_empty() || self.refresh_name.is_some() {
            let before = self.refresh_name.clone();
            let new = label(de, "Neue Berechnung", "New calculation");
            control_line(ui, |ui| {
                ui.label(label(de, "Ergebnis", "Output"));
                egui::ComboBox::from_id_salt((source.id, "related_saved_output"))
                    .selected_text(self.refresh_name.as_deref().unwrap_or(new))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.refresh_name, None, new);
                        for recipe in &source.related_recipes {
                            ui.selectable_value(
                                &mut self.refresh_name,
                                Some(recipe.spec.name.clone()),
                                &recipe.spec.name,
                            );
                        }
                    })
                    .response
                    .on_hover_text(label(
                        de,
                        "Neue Spalten anlegen oder ein in diesem Tab berechnetes Ergebnis prüfen.",
                        "Create columns or check an output calculated in this tab.",
                    ));
            });
            if before != self.refresh_name {
                self.cases_panel = cases::Panel::default();
                self.preview = None;
                self.refresh_preview = None;
                self.graph_view = None;
                self.graph_open = false;
                self.preview_open = false;
                self.error = None;
            }
        }
        if self.refresh_name.is_some() {
            self.render_refresh(app, ui, de, writable);
            return;
        }
        let before = self.choice.clone();
        control_line(ui, |ui| {
            ui.label(label(de, "Berechnung", "Calculation"));
            egui::ComboBox::from_id_salt((source.id, "related_operation"))
                .selected_text(self.choice.operation.title(de))
                .show_ui(ui, |ui| {
                    for operation in [Operation::Lookup, Operation::Count, Operation::Sum] {
                        ui.selectable_value(
                            &mut self.choice.operation,
                            operation,
                            operation.title(de),
                        );
                    }
                });
        });
        let refer = self.choice.reference.and_then(|id| {
            app.tabs
                .iter()
                .find(|t| t.id.0 == id && t.api_origin.is_none())
        });
        ui.small(label(de,
            "Exakt: Text wie gespeichert oder ganze Zahl. Nur der Zieltab erhält zwei neue Spalten.",
            "Exact match: text as stored or a whole number. Only the destination gets two new columns."));
        ui.small(label(
            de,
            "Die Ergebnisse sind eine Momentaufnahme. Die Referenz bleibt unverändert.",
            "Results are a snapshot. The reference stays unchanged.",
        ));
        if source.table.db_meta.is_some() || source.db_origin.is_some() {
            ui.small(label(de,
                "Für eine Datenbanktabelle mit neuen Spalten: Ergebnis separat exportieren, nicht in die Quelltabelle zurückschreiben.",
                "For a database table with new columns, export the result separately instead of writing back."));
        }
        if app.tabs.iter().any(|tab| tab.api_origin.is_some()) {
            ui.small(label(de,
                "API-Tabs stehen hier nicht zur Verfügung: Die App kann nicht belegen, dass alle Seiten geladen sind.",
                "API tabs aren't available here because the app cannot verify that all pages are loaded."));
        }
        control_line(ui, |ui| {
            ui.label(label(de, "Referenztab", "Reference tab"));
            egui::ComboBox::from_id_salt((source.id, "related_reference"))
                .selected_text(
                    refer
                        .map(|t| t.title_display())
                        .unwrap_or_else(|| label(de, "Tab wählen", "Choose tab").into()),
                )
                .show_ui(ui, |ui| {
                    for tab in app.tabs.iter().filter(|tab| {
                        tab.id != source.id && tab.api_origin.is_none() && tab.table.col_count() > 0
                    }) {
                        ui.add_enabled_ui(complete(tab), |ui| {
                            ui.selectable_value(
                                &mut self.choice.reference,
                                Some(tab.id.0),
                                tab.title_display(),
                            )
                            .on_hover_text(caption(tab));
                        });
                    }
                });
        });
        if before.reference != self.choice.reference {
            self.choice.reference_key = None;
            self.choice.reference_value = None;
            self.choice.filter.column = None;
            if let Some(rules) = &mut self.choice.rules {
                rules.clear_columns();
            }
        }
        let reference = self.choice.reference.and_then(|id| {
            app.tabs
                .iter()
                .find(|t| t.id.0 == id && t.api_origin.is_none())
        });
        if let Some(tab) = reference {
            ui.small(tab.title_display()).on_hover_text(caption(tab));
        }
        pick_column(
            ui,
            "related_source_key",
            label(de, "Schlüssel im Zieltab", "Destination key"),
            &mut self.choice.source_key,
            &source.table,
            de,
        );
        if let Some(tab) = reference {
            pick_column(
                ui,
                "related_reference_key",
                label(de, "Schlüssel im Referenztab", "Reference key"),
                &mut self.choice.reference_key,
                &tab.table,
                de,
            );
            if self.choice.operation != Operation::Count {
                pick_column(
                    ui,
                    "related_reference_value",
                    if self.choice.operation == Operation::Sum {
                        label(de, "Betragsspalte", "Amount column")
                    } else {
                        label(de, "Wertespalte", "Value column")
                    },
                    &mut self.choice.reference_value,
                    &tab.table,
                    de,
                );
            }
            if self.choice.operation != Operation::Lookup {
                self.choice.render_filter(&tab.table, ui, de);
            }
        }
        control_row(ui, |ui| {
            ui.checkbox(
                &mut self.choice.abort_missing,
                label(
                    de,
                    "Bei fehlender ID abbrechen",
                    "Abort when an ID is missing",
                ),
            );
            match self.choice.operation {
                Operation::Lookup => {
                    ui.checkbox(
                        &mut self.choice.leave_ambiguous_blank,
                        label(de, "Mehrdeutige IDs als NULL ausgeben", "Output NULL for ambiguous IDs"),
                    ).on_hover_text(label(de,
                        "Standard: Abbruch. Auch mit dieser Option wird kein erster Treffer gewählt.",
                        "Default: abort. This option never picks the first match."));
                }
                Operation::Sum => {
                    ui.checkbox(
                        &mut self.choice.leave_invalid_sums_blank,
                        label(
                            de,
                            "Fehlerhafte Summen als NULL markieren",
                            "Mark invalid sums as NULL",
                        ),
                    )
                    .on_hover_text(label(
                        de,
                        "Standard: Abbruch bei ungültigen oder nicht exakt darstellbaren Beträgen.",
                        "Default: abort if amounts are invalid or cannot be represented exactly.",
                    ));
                }
                Operation::Count => {}
            }
        });
        if self.choice != before
            || self.preview.as_ref().is_some_and(|p| {
                self.validate(app, de)
                    .map_or(true, |(spec, _, _, _)| p.spec != spec)
            })
        {
            self.preview = None;
            self.graph_view = None;
            self.graph_open = false;
            self.error = None;
        }
        self.render_graph(app, ui, de);
        let button = ui.add_enabled(
            writable,
            egui::Button::new(label(de, "Beziehung prüfen", "Check relationship")),
        );
        let checked = button.clicked();
        if checked && let Err(error) = self.check(app, de) {
            self.report_error(error);
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if checked {
            self.preview_open = self.preview.is_some();
        }
        if let Some(preview) = &self.preview {
            // The overlay is not clipped by the form's scroll region. Keeping
            // the evidence separate also leaves the Add/Cancel footer usable.
            egui::Popup::from_response(&button)
                .open_bool(&mut self.preview_open)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .align(egui::RectAlign::TOP_START)
                .show(|ui| {
                    ui.set_min_width(320.0);
                    ui.set_max_width(424.0);
                    preview.render(ui, de);
                });
        } else {
            self.preview_open = false;
        }
    }
}

fn pick_column(
    ui: &mut egui::Ui,
    id: &str,
    title: &str,
    value: &mut Option<String>,
    table: &DataTable,
    de: bool,
) {
    control_line(ui, |ui| {
        ui.label(title);
        egui::ComboBox::from_id_salt(id)
            .selected_text(
                value
                    .as_deref()
                    .unwrap_or(label(de, "Spalte wählen", "Choose column")),
            )
            .show_ui(ui, |ui| {
                let mut counts = std::collections::BTreeMap::new();
                for col in &table.columns {
                    *counts.entry(&col.name).or_insert(0_u32) += 1;
                }
                for col in &table.columns {
                    ui.add_enabled_ui(counts[&col.name] == 1, |ui| {
                        ui.selectable_value(value, Some(col.name.clone()), &col.name)
                            .on_hover_text(&col.data_type);
                    });
                }
            });
    });
}

impl Preview {
    fn render(&self, ui: &mut egui::Ui, de: bool) {
        let rules = self
            .spec
            .choice
            .rules
            .as_ref()
            .filter(|_| self.spec.choice.operation != Operation::Lookup);
        if let Some(rules) = rules {
            ui.small(format!(
                "{}: {}",
                label(de, "Filter", "Filter"),
                rules.summary(de)
            ));
        }
        ui.horizontal_wrapped(|ui| {
            for &(status, n) in &self.counts {
                ui.small(format!("{}: {n}", status.title(de)));
            }
        });
        if let Some(duplicates) = self.duplicate_keys {
            ui.small(format!(
                "{}: {duplicates}",
                label(de, "Doppelte Referenzschlüssel", "Duplicate reference keys")
            ));
        }
        if self.invalid_ref_keys > 0 {
            ui.small(format!(
                "{}: {}",
                label(de, "Ungültige Referenzschlüssel", "Invalid reference keys"),
                self.invalid_ref_keys
            ));
        }
        if self.blank_ref_keys > 0 {
            ui.small(format!(
                "{}: {}",
                label(
                    de,
                    "Leere Referenzschlüssel ignoriert",
                    "Blank reference keys ignored"
                ),
                self.blank_ref_keys
            ));
        }
        if self.blocked {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                label(
                    de,
                    "Nicht einfügbar: Schlüssel oder Abbruchregeln prüfen.",
                    "Cannot insert: check the keys or abort rules.",
                ),
            );
        }
        egui::ScrollArea::vertical()
            .id_salt("related_examples")
            .max_height(136.0)
            .show(ui, |ui| {
                for row in &self.examples {
                    if let Some(group) = &row.group {
                        ui.small(format!(
                            "{} {} · {} → {} · {}",
                            label(de, "Zeile", "Row"),
                            row.source_row,
                            row.key,
                            row.value,
                            row.status.title(de),
                        ));
                        ui.small(format!(
                            "{}: {} · {}: {}",
                            label(de, "Verknüpft", "Related"),
                            group.joined,
                            label(de, "Im Filter", "Included"),
                            group.included,
                        ));
                        let is_sum = self.spec.choice.operation == Operation::Sum;
                        if is_sum {
                            ui.small(format!(
                                "{}: {} ({}: {}) · NULL: {} · {}: {} · {}: {}",
                                label(de, "Zahlen", "Numbers"),
                                group.numeric,
                                label(de, "davon null", "of which zero"),
                                group.zeros,
                                group.blank,
                                label(de, "Leertext", "Empty text"),
                                group.empty_text,
                                label(de, "Ungültig", "Invalid"),
                                group.invalid,
                            ));
                        }
                        if !group.rows.is_empty() {
                            let shown = group
                                .rows
                                .iter()
                                .map(|r| (r + 1).to_string())
                                .collect::<Vec<_>>()
                                .join(", ");
                            let n = if is_sum {
                                group.numeric
                            } else {
                                group.included
                            };
                            ui.small(format!(
                                "{}: {shown} ({} / {n})",
                                label(
                                    de,
                                    "Referenzzeilen (Beispiele)",
                                    "Reference rows (examples)"
                                ),
                                group.rows.len(),
                            ));
                        }
                        if rules.is_some() {
                            for (row, mask) in group.rows.iter().zip(&group.row_masks) {
                                let conditions = (0..aggregate::FILTER_LEAVES)
                                    .filter(|slot| mask & (1 << slot) != 0)
                                    .map(|slot| format!("#{}", slot + 1))
                                    .collect::<Vec<_>>()
                                    .join(", ");
                                ui.small(format!(
                                    "{} {}: {} {conditions}",
                                    label(de, "Referenzzeile", "Reference row"),
                                    row + 1,
                                    label(de, "Bedingungen", "Conditions"),
                                ));
                            }
                        }
                        if is_sum {
                            for (caption, number) in [
                                ("NULL", group.first_null),
                                (label(de, "Leertext", "Empty text"), group.first_empty_text),
                                (label(de, "Betrag null", "Zero amount"), group.first_zero),
                                (
                                    label(de, "Ungültiger Betrag", "Invalid amount"),
                                    group.first_invalid,
                                ),
                                (
                                    label(
                                        de,
                                        "Betrag nicht exakt darstellbar",
                                        "Amount cannot be represented exactly",
                                    ),
                                    group.first_overflow,
                                ),
                            ] {
                                if let Some(row) = number {
                                    ui.small(format!(
                                        "{} {} · {caption}",
                                        label(de, "Referenzzeile", "Reference row"),
                                        row + 1
                                    ));
                                }
                            }
                        }
                    } else {
                        let position = row
                            .reference_row
                            .map(|r| r.to_string())
                            .unwrap_or_else(|| "—".into());
                        ui.small(format!(
                            "{} {} · {} → {} {} · {} · {}",
                            label(de, "Zeile", "Row"),
                            row.source_row,
                            row.key,
                            label(de, "Referenzzeile", "Reference row"),
                            position,
                            row.value,
                            row.status.title(de),
                        ));
                    }
                }
            });
    }
}
