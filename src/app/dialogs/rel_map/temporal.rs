//! An explicit, read-only temporal relationship between two complete tabs.

use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

use chrono::NaiveDate;
use eframe::egui;
use dbmaster::{
    data::{CellValue, ColumnInfo, DataTable},
    i18n::t,
    ui::{
        control_row::{control_line, control_row},
        settings::{
            DialogSize, center_on_first_show, dialog_header, remember_dialog_rect,
            size_dialog_window,
        },
    },
};

use crate::app::{
    pushdown::{ServerTask, TaskPoll, spawn_local_cancellable},
    slice_feed::RowsStamp,
    state::{OctaApp, TabState},
    tabs::TabId,
};

use super::trail::{self, Anchor, Field};

#[path = "temporal_engine.rs"]
mod engine;
use engine::{End, Event, History, Key, Part, Status};

const MAX_KEYS: usize = 12;
const MAX_EVENTS: usize = 250_000;
const MAX_HISTORY: usize = 2_000_000;
const CAPTURE_BYTES: usize = 192 * 1024 * 1024;
const RESULT_BYTES: usize = 192 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Complete,
    Current,
}

impl Scope {
    fn key(self) -> &'static str {
        match self {
            Self::Complete => "temporal_rel.whole",
            Self::Current => "temporal_rel.current",
        }
    }

    fn rows(self, tab: &TabState) -> Result<std::ops::Range<usize>, &'static str> {
        match self {
            Self::Complete => Ok(0..tab.table.row_count()),
            Self::Current => tab
                .table_state
                .selected_cell
                .filter(|&(row, _)| {
                    !tab.filter_dirty
                        && row < tab.table.row_count()
                        && tab.filtered_rows.contains(&row)
                })
                .map(|(row, _)| row..row + 1)
                .ok_or("temporal_rel.need_selection"),
        }
    }
}

fn lookup(app: &OctaApp, id: TabId) -> Option<&TabState> {
    app.tabs.iter().find(|tab| tab.id == id)
}

fn complete(tab: &TabState) -> bool {
    trail::complete(tab) && tab.bg_row_buffer.is_none() && !tab.needs_reload
}

fn day_type(ty: &str) -> bool {
    matches!(ty, "Date32" | "Date64")
}

#[derive(Clone, Copy)]
enum KeyType {
    Text,
    Signed,
    Unsigned,
    WideUnsigned,
    Boolean,
}

impl KeyType {
    fn family(self) -> u8 {
        match self {
            Self::Text => 0,
            Self::Signed | Self::Unsigned | Self::WideUnsigned => 1,
            Self::Boolean => 2,
        }
    }

    fn accepts_integer(self, n: i64) -> bool {
        matches!(self, Self::Signed)
            || (n >= 0 && matches!(self, Self::Unsigned | Self::WideUnsigned))
    }
}

fn key_type(ty: &str) -> Option<KeyType> {
    match ty {
        "String" | "Utf8" | "LargeUtf8" => Some(KeyType::Text),
        "Int8" | "Int16" | "Int32" | "Int64" => Some(KeyType::Signed),
        "UInt8" | "UInt16" | "UInt32" => Some(KeyType::Unsigned),
        "UInt64" => Some(KeyType::WideUnsigned),
        "Boolean" => Some(KeyType::Boolean),
        _ => None,
    }
}

fn suitable(tab: &TabState, dates: usize) -> bool {
    complete(tab)
        && tab
            .table
            .columns
            .iter()
            .any(|c| key_type(&c.data_type).is_some())
        && tab
            .table
            .columns
            .iter()
            .filter(|c| day_type(&c.data_type))
            .take(dates)
            .count()
            == dates
}

fn tag(tab: &TabState, field: Option<&Field>) -> Result<usize, &'static str> {
    let field = field.ok_or("temporal_rel.invalid_bindings")?;
    Field::resolve(tab, &field.name, Some(&field.data_type))
        .map_err(|_| "temporal_rel.invalid_bindings")
}

struct Proof {
    anchor: Anchor,
    rows: RowsStamp,
}

impl Proof {
    fn new(tab: &TabState) -> Self {
        Self {
            anchor: Anchor::capture(tab),
            rows: RowsStamp::of(&tab.table),
        }
    }

    fn matches(&self, tab: &TabState) -> bool {
        complete(tab) && self.anchor.confirms(tab) && self.rows == RowsStamp::of(&tab.table)
    }
}

struct Proofs {
    event: Proof,
    history: Proof,
}

impl Proofs {
    fn matches(&self, event: &TabState, history: &TabState) -> bool {
        self.event.matches(event) && self.history.matches(history)
    }
}

#[derive(Clone)]
struct Fields {
    keys: Vec<(usize, usize, KeyType, KeyType)>,
    event_date: usize,
    from: usize,
    until: usize,
    value: Option<usize>,
}

fn present(table: &DataTable, row: usize, col: usize) -> Option<&CellValue> {
    table.rows.get(row)?.get(col)?;
    table.get(row, col)
}

fn day(cell: Option<&CellValue>) -> Option<NaiveDate> {
    let CellValue::Date(iso) = cell? else {
        return None;
    };
    let bytes = iso.as_bytes();
    if bytes.len() != 10
        || bytes.iter().enumerate().any(|(i, b)| {
            if matches!(i, 4 | 7) {
                *b != b'-'
            } else {
                !b.is_ascii_digit()
            }
        })
        || iso.starts_with("0000")
    {
        return None;
    }
    NaiveDate::parse_from_str(iso, "%Y-%m-%d").ok()
}

fn payload_size(cell: &CellValue) -> usize {
    match cell {
        CellValue::String(s)
        | CellValue::Date(s)
        | CellValue::DateTime(s)
        | CellValue::Nested(s) => s.len(),
        CellValue::Binary(bytes) => bytes.len(),
        _ => 0,
    }
}

fn charge(left: &mut usize, bytes: usize) -> Result<(), &'static str> {
    *left = left.checked_sub(bytes).ok_or("temporal_rel.capped")?;
    Ok(())
}

fn unsigned(text: &str) -> Option<u64> {
    (text.len() <= 20 && !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

fn read_key(
    table: &DataTable,
    row: usize,
    indices: impl Iterator<Item = (usize, KeyType)> + Clone,
    budget: &mut usize,
) -> Result<Key, &'static str> {
    let mut blank = false;
    let mut size = 0usize;
    for (col, ty) in indices.clone() {
        match (present(table, row, col), ty) {
            (Some(CellValue::Null), _) => blank = true,
            (Some(CellValue::String(s)), KeyType::Text) if s.trim().is_empty() => blank = true,
            (Some(CellValue::String(s)), KeyType::Text) => {
                size = size.saturating_add(size_of::<Part>() + s.len());
            }
            (Some(CellValue::Int(n)), ty) if ty.accepts_integer(*n) => size += size_of::<Part>(),
            (Some(CellValue::String(s)), KeyType::WideUnsigned) if unsigned(s).is_some() => {
                size += size_of::<Part>();
            }
            (Some(CellValue::Bool(_)), KeyType::Boolean) => size += size_of::<Part>(),
            _ => return Ok(Key::Invalid),
        }
    }
    if blank {
        return Ok(Key::Blank);
    }
    charge(budget, size)?;
    Ok(Key::Exact(
        indices
            .filter_map(|(col, ty)| match (present(table, row, col), ty) {
                (Some(CellValue::String(s)), KeyType::Text) => Some(Part::Text(s.clone())),
                (Some(CellValue::String(s)), KeyType::WideUnsigned) => {
                    unsigned(s).map(|n| i64::try_from(n).map_or(Part::WideUnsigned(n), Part::Int))
                }
                (Some(CellValue::Int(n)), _) => Some(Part::Int(*n)),
                (Some(CellValue::Bool(b)), _) => Some(Part::Bool(*b)),
                _ => None,
            })
            .collect(),
    ))
}

struct Capture {
    fields: Fields,
    event_rows: std::ops::Range<usize>,
    history_rows: std::ops::Range<usize>,
    events: Vec<Event>,
    history: Vec<History>,
    left: usize,
    info: Info,
}

struct Info {
    event: String,
    history: String,
    value_type: Option<String>,
    mapping: String,
}

impl Capture {
    fn advance(&mut self, events: &DataTable, history: &DataTable) -> Result<bool, &'static str> {
        // Several short frames rather than a clone of two user tables.
        let deadline = Instant::now() + Duration::from_millis(4);
        for _ in 0..4096 {
            if let Some(row) = self.event_rows.next() {
                charge(&mut self.left, size_of::<Event>())?;
                self.events.push(Event {
                    row,
                    key: read_key(
                        events,
                        row,
                        self.fields.keys.iter().map(|&(a, _, ty, _)| (a, ty)),
                        &mut self.left,
                    )?,
                    date: day(present(events, row, self.fields.event_date)),
                });
            } else if let Some(row) = self.history_rows.next() {
                charge(&mut self.left, size_of::<History>())?;
                let key = read_key(
                    history,
                    row,
                    self.fields.keys.iter().map(|&(_, b, _, ty)| (b, ty)),
                    &mut self.left,
                )?;
                let from = day(present(history, row, self.fields.from));
                let until = present(history, row, self.fields.until);
                let end = if matches!(until, Some(CellValue::Null)) {
                    End::Unbounded
                } else {
                    day(until).map_or(End::Invalid, End::Until)
                };
                let usable = matches!(&key, Key::Exact(_))
                    && from.is_some_and(|start| match end {
                        End::Unbounded => true,
                        End::Until(end) => start < end,
                        End::Invalid => false,
                    });
                let value = self
                    .fields
                    .value
                    .filter(|_| usable)
                    .and_then(|col| present(history, row, col))
                    .unwrap_or(&CellValue::Null);
                charge(&mut self.left, payload_size(value))?;
                self.history.push(History {
                    row,
                    key,
                    from,
                    end,
                    value: value.clone(),
                });
            } else {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                break;
            }
        }
        Ok(false)
    }

    fn worker(self) -> ServerTask<Result<Detached, &'static str>> {
        spawn_local_cancellable(t("temporal_rel.busy"), move |stop, _, _| {
            let report = engine::analyze(&self.events, &self.history, stop)
                .ok_or_else(|| anyhow::anyhow!("{}", t("db.load_cancelled")))?;
            Ok(detach(self, report, stop))
        })
    }
}

struct Detached {
    table: DataTable,
    summary: String,
    source_note: String,
}

fn status_key(status: Status) -> &'static str {
    match status {
        Status::Matched => "temporal_rel.matched",
        Status::NoHistory => "temporal_rel.no_history",
        Status::OutsideValidity => "temporal_rel.outside",
        Status::Overlap => "temporal_rel.overlap",
        Status::InvalidHistory => "temporal_rel.bad_history",
        Status::BlankKey => "temporal_rel.blank_key",
        Status::InvalidKey => "temporal_rel.invalid_key",
        Status::InvalidDate => "temporal_rel.invalid_date",
    }
}

fn date_cell(day: Option<NaiveDate>) -> CellValue {
    day.map_or(CellValue::Null, |v| CellValue::Date(v.to_string()))
}

fn detach(
    captured: Capture,
    report: engine::Report,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<Detached, &'static str> {
    use CellValue::{Int, Null, String as Text};
    let mut table = DataTable::empty();
    let mut left = RESULT_BYTES;
    let mut add_column = |name, ty: &str| {
        table.columns.push(ColumnInfo {
            name,
            data_type: ty.into(),
        })
    };
    add_column(t("temporal_rel.source"), "Utf8");
    add_column(t("temporal_rel.source_row"), "Int64");
    add_column(t("temporal_rel.event_date"), "Date32");
    add_column(t("temporal_rel.status"), "Utf8");
    add_column(t("temporal_rel.active"), "Int64");
    add_column(t("temporal_rel.history"), "Utf8");
    for i in [1, 2] {
        add_column(format!("{} {i}", t("temporal_rel.history_row")), "Int64");
        add_column(format!("{} {i}", t("temporal_rel.valid_from")), "Date32");
        add_column(format!("{} {i}", t("temporal_rel.valid_until")), "Date32");
    }
    if let Some(ty) = &captured.info.value_type {
        add_column(t("temporal_rel.value"), ty);
    }
    for (event, decision) in captured.events.iter().zip(&report.results) {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            return Err("db.load_cancelled");
        }
        let status = t(status_key(decision.status));
        charge(
            &mut left,
            table.col_count() * size_of::<CellValue>()
                + captured.info.event.len()
                + captured.info.history.len()
                + status.len()
                + 50,
        )?;
        let mut row = vec![
            Text(captured.info.event.clone()),
            Int((event.row + 1) as i64),
            date_cell(event.date),
            Text(status),
            Int(decision.valid as i64),
            Text(captured.info.history.clone()),
        ];
        for witness in decision.witnesses {
            if let Some(found) = witness.and_then(|i| captured.history.get(i)) {
                row.extend([
                    Int((found.row + 1) as i64),
                    date_cell(found.from),
                    date_cell(match found.end {
                        End::Until(day) => Some(day),
                        _ => None,
                    }),
                ]);
            } else {
                row.extend([Null, Null, Null]);
            }
        }
        if captured.info.value_type.is_some() {
            let value = decision.witnesses[0]
                .filter(|_| decision.status == Status::Matched)
                .and_then(|i| captured.history.get(i))
                .map(|entry| &entry.value)
                .unwrap_or(&Null);
            charge(&mut left, payload_size(value))?;
            row.push(value.clone());
        }
        table.rows.push(row);
    }
    let summary = t("temporal_rel.summary")
        .replace(
            "{events}",
            &dbmaster::ui::status_bar::format_number(captured.events.len()),
        )
        .replace(
            "{history}",
            &dbmaster::ui::status_bar::format_number(captured.history.len()),
        )
        .replace(
            "{blank}",
            &dbmaster::ui::status_bar::format_number(report.blank_history_keys),
        )
        .replace(
            "{invalid}",
            &dbmaster::ui::status_bar::format_number(report.invalid_history_keys),
        )
        .replace(
            "{periods}",
            &dbmaster::ui::status_bar::format_number(report.invalid_periods),
        );
    Ok(Detached {
        table,
        summary,
        source_note: captured.info.mapping,
    })
}

enum Job {
    Capturing(Box<Capture>),
    Running(ServerTask<Result<Detached, &'static str>>),
}

pub(crate) struct State {
    event: TabId,
    history: Option<TabId>,
    pairs: Vec<(Option<Field>, Option<Field>)>,
    event_date: Option<Field>,
    from: Option<Field>,
    until: Option<Field>,
    value: Option<Field>,
    scope: Scope,
    size: DialogSize,
    open: bool,
    job: Option<(Proofs, Job)>,
    error: Option<String>,
}

impl State {
    fn new(event: &TabState) -> Self {
        Self {
            event: event.id,
            history: None,
            pairs: vec![(None, None)],
            event_date: None,
            from: None,
            until: None,
            value: None,
            scope: if event.table.row_count() > MAX_EVENTS {
                Scope::Current
            } else {
                Scope::Complete
            },
            size: DialogSize::Normal,
            open: true,
            job: None,
            error: None,
        }
    }

    fn history_change(&mut self, history: Option<TabId>) {
        if self.history != history {
            self.history = history;
            for (_, b) in &mut self.pairs {
                *b = None;
            }
            self.from = None;
            self.until = None;
            self.value = None;
        }
    }

    fn fields(&self, event: &TabState, history: &TabState) -> Result<Fields, &'static str> {
        let dates = |tab: &TabState, pick: Option<&Field>| {
            tag(tab, pick).and_then(|i| {
                day_type(&tab.table.columns[i].data_type)
                    .then_some(i)
                    .ok_or("temporal_rel.invalid_bindings")
            })
        };
        let event_date = dates(event, self.event_date.as_ref())?;
        let from = dates(history, self.from.as_ref())?;
        let until = dates(history, self.until.as_ref())?;
        if from == until || self.pairs.is_empty() || self.pairs.len() > MAX_KEYS {
            return Err("temporal_rel.invalid_bindings");
        }
        let mut left = HashSet::new();
        let mut right = HashSet::new();
        let mut keys = Vec::new();
        for (a, b) in &self.pairs {
            let a = tag(event, a.as_ref())?;
            let b = tag(history, b.as_ref())?;
            let left_type = key_type(&event.table.columns[a].data_type)
                .ok_or("temporal_rel.invalid_bindings")?;
            let right_type = key_type(&history.table.columns[b].data_type)
                .filter(|t| t.family() == left_type.family())
                .ok_or("temporal_rel.invalid_bindings")?;
            if !left.insert(a) || !right.insert(b) {
                return Err("temporal_rel.invalid_bindings");
            }
            keys.push((a, b, left_type, right_type));
        }
        let value = self
            .value
            .as_ref()
            .map(|f| tag(history, Some(f)))
            .transpose()?;
        Ok(Fields {
            keys,
            event_date,
            from,
            until,
            value,
        })
    }

    fn check(&self, event: &TabState, history: Option<&TabState>) -> Result<(), &'static str> {
        let history = history.ok_or("temporal_rel.need_tabs")?;
        if !complete(event)
            || !complete(history)
            || event.id != self.event
            || Some(history.id) != self.history
            || event.id == history.id
        {
            return Err("temporal_rel.incomplete");
        }
        if self.scope.rows(event)?.len() > MAX_EVENTS || history.table.row_count() > MAX_HISTORY {
            return Err("temporal_rel.capped");
        }
        self.fields(event, history)?;
        Ok(())
    }

    fn start(&mut self, event: &TabState, history: &TabState) -> Result<(), &'static str> {
        self.check(event, Some(history))?;
        let fields = self.fields(event, history)?;
        let mut mapping = fields
            .keys
            .iter()
            .map(|&(a, b, _, _)| {
                format!(
                    "{} = {}",
                    event.table.columns[a].name, history.table.columns[b].name
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        use std::fmt::Write as _;
        let _ = write!(
            mapping,
            "; {}: {}; {}: {}; {}: {}",
            t("temporal_rel.event_date"),
            event.table.columns[fields.event_date].name,
            t("temporal_rel.valid_from"),
            history.table.columns[fields.from].name,
            t("temporal_rel.valid_until"),
            history.table.columns[fields.until].name,
        );
        let value_type = fields
            .value
            .map(|col| history.table.columns[col].data_type.clone());
        if let Some(value) = fields.value {
            let _ = write!(
                mapping,
                "; {}: {}",
                t("temporal_rel.value"),
                history.table.columns[value].name
            );
        }
        self.job = Some((
            Proofs {
                event: Proof::new(event),
                history: Proof::new(history),
            },
            Job::Capturing(Box::new(Capture {
                fields,
                event_rows: self.scope.rows(event)?,
                history_rows: 0..history.table.row_count(),
                events: Vec::new(),
                history: Vec::new(),
                left: CAPTURE_BYTES,
                info: Info {
                    event: trail::label(event),
                    history: trail::label(history),
                    value_type,
                    mapping,
                },
            })),
        ));
        self.error = None;
        Ok(())
    }

    fn advance(&mut self, event: &TabState, history: Option<&TabState>) -> Option<Detached> {
        let (proof, job) = self.job.take()?;
        let Some(history) = history.filter(|history| proof.matches(event, history)) else {
            self.error = Some(t("temporal_rel.stale"));
            return None;
        };
        match job {
            Job::Capturing(mut capture) => match capture.advance(&event.table, &history.table) {
                Ok(true) => self.job = Some((proof, Job::Running(capture.worker()))),
                Ok(false) => self.job = Some((proof, Job::Capturing(capture))),
                Err(key) => self.error = Some(t(key)),
            },
            Job::Running(task) => match task.poll() {
                TaskPoll::Pending => self.job = Some((proof, Job::Running(task))),
                TaskPoll::Ready(Ok(result)) => return Some(result),
                TaskPoll::Ready(Err(key)) => self.error = Some(t(key)),
                TaskPoll::Failed(error) => self.error = Some(error),
                TaskPoll::Cancelled => self.error = Some(t("db.load_cancelled")),
            },
        }
        None
    }
}

impl OctaApp {
    pub(crate) fn temporal_relationship_unavailable(&self) -> Option<String> {
        let active = self.tabs.get(self.active_tab);
        if active.is_some_and(|tab| {
            suitable(tab, 1)
                && self
                    .tabs
                    .iter()
                    .any(|other| other.id != tab.id && suitable(other, 2))
        }) {
            None
        } else {
            Some(t("temporal_rel.need_tabs"))
        }
    }

    pub(crate) fn open_temporal_relationship(&mut self) {
        if let Some(why) = self.temporal_relationship_unavailable() {
            self.status_message = Some((why, Instant::now()));
            return;
        }
        let tab = &self.tabs[self.active_tab];
        if let Some(state) = self.temporal_relationship_dialog.as_mut()
            && (state.open || state.event == tab.id)
        {
            state.open = true;
        } else {
            self.temporal_relationship_dialog = Some(State::new(tab));
        }
    }
}

fn pick_field(
    ui: &mut egui::Ui,
    id: &str,
    tab: &TabState,
    pick: &mut Option<Field>,
    eligible: impl Fn(&str) -> bool,
    hint: &'static str,
    optional: bool,
) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(
            pick.as_ref()
                .map_or_else(|| t("dialog.pv_pick"), |f| f.name.clone()),
        )
        .show_ui(ui, |ui| {
            if optional {
                ui.selectable_value(pick, None, t("dialog.select_none"))
                    .on_hover_text(t(hint));
            }
            for c in &tab.table.columns {
                if eligible(&c.data_type) {
                    ui.selectable_value(pick, Some(Field::new(c)), &c.name)
                        .on_hover_text(t(hint));
                }
            }
        })
        .response
        .on_hover_text(t(hint));
}

pub(crate) fn render(app: &mut OctaApp, ctx: &egui::Context) {
    let Some(mut state) = app.temporal_relationship_dialog.take() else {
        return;
    };
    let Some(event) = lookup(app, state.event) else {
        return;
    };
    if !state.open {
        app.temporal_relationship_dialog = Some(state);
        return;
    }
    let history = state.history.and_then(|id| lookup(app, id));
    if let Some(result) = state.advance(event, history) {
        let mut tab = TabState::new(app.settings.default_search_mode);
        tab.table = result.table;
        tab.filter_dirty = true;
        tab.custom_tab_label = Some(t("temporal_rel.title"));
        tab.tab_hint = Some(result.source_note);
        tab.parse_error_banner = Some(result.summary);
        let same_tab = app.tabs[app.active_tab].id == state.event;
        state.open = false;
        app.temporal_relationship_dialog = Some(state);
        if same_tab {
            app.push_result_tab(tab);
        } else {
            app.tabs.push(tab);
            app.status_message = Some((t("temporal_rel.title"), Instant::now()));
        }
        return;
    }
    match &state.job {
        Some((_, Job::Capturing(_))) => ctx.request_repaint_after(Duration::from_millis(16)),
        Some((_, Job::Running(_))) => ctx.request_repaint_after(Duration::from_millis(40)),
        None => (),
    }
    let id = egui::Id::new("octa_temporal_relationship");
    let mut size = state.size;
    let center = center_on_first_show(ctx, egui::vec2(520.0, 480.0));
    let window = size_dialog_window(
        ctx,
        id,
        size,
        egui::Window::new("octa_temporal_relationship")
            .id(id)
            .title_bar(false)
            .collapsible(false),
        |w| {
            w.resizable(true)
                .default_width(520.0)
                .default_height(440.0)
                .default_pos(center)
        },
    );
    let mut close = false;
    let mut run = false;
    let inner = window.show(ctx, |ui| {
        close |= dialog_header(
            ui,
            "temporal_rel_header",
            egui::RichText::new(t("temporal_rel.title")),
            &mut size,
        );
        if size == DialogSize::Minimized {
            return;
        }
        egui::Panel::bottom("temporal_rel_footer")
            .frame(egui::Frame::default().inner_margin(egui::Margin::symmetric(0, 6)))
            .show(ui, |ui| {
                control_row(ui, |ui| {
                    if state.job.is_some() {
                        ui.spinner();
                        ui.label(t("temporal_rel.busy"));
                    } else {
                        let why = state.check(event, history).err();
                        run |= ui
                            .add_enabled(why.is_none(), egui::Button::new(t("temporal_rel.run")))
                            .on_hover_text(t("temporal_rel.run_hint"))
                            .on_disabled_hover_text(why.map(t).unwrap_or_default())
                            .clicked();
                    }
                    close |= ui.button(t("common.close")).clicked();
                })
            });
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("temporal_rel_controls")
                .show(ui, |ui| {
                    ui.label(format!(
                        "{}: {}",
                        t("temporal_rel.source"),
                        trail::label(event)
                    ));
                    ui.add_enabled_ui(state.job.is_none(), |ui| {
                        let mut target = state.history;
                        control_line(ui, |ui| {
                            let label = ui.label(t("temporal_rel.history"));
                            egui::ComboBox::from_id_salt("temporal_history_table")
                                .selected_text(
                                    history.map_or_else(|| t("dialog.pv_pick"), trail::label),
                                )
                                .show_ui(ui, |ui| {
                                    for other in app.tabs.iter().filter(|tab| tab.id != event.id) {
                                        let ok = suitable(other, 2);
                                        if ui
                                            .add_enabled(
                                                ok,
                                                egui::Button::selectable(
                                                    target == Some(other.id),
                                                    trail::label(other),
                                                ),
                                            )
                                            .on_hover_text(t("temporal_rel.history_hint"))
                                            .on_disabled_hover_text(t("temporal_rel.need_tabs"))
                                            .clicked()
                                        {
                                            target = Some(other.id);
                                        }
                                    }
                                })
                                .response
                                .labelled_by(label.id)
                                .on_hover_text(t("temporal_rel.history_hint"));
                        });
                        state.history_change(target);
                        control_line(ui, |ui| {
                            let label = ui.label(t("temporal_rel.scope"));
                            egui::ComboBox::from_id_salt("temporal_event_scope")
                                .selected_text(t(state.scope.key()))
                                .show_ui(ui, |ui| {
                                    for scope in [Scope::Complete, Scope::Current] {
                                        ui.selectable_value(
                                            &mut state.scope,
                                            scope,
                                            t(scope.key()),
                                        )
                                        .on_hover_text(t("temporal_rel.scope_hint"));
                                    }
                                })
                                .response
                                .labelled_by(label.id)
                                .on_hover_text(t("temporal_rel.scope_hint"));
                        });
                        control_line(ui, |ui| {
                            ui.label(t("temporal_rel.event_date"));
                            pick_field(
                                ui,
                                "event_date",
                                event,
                                &mut state.event_date,
                                day_type,
                                "temporal_rel.day_hint",
                                false,
                            );
                        });
                        let Some(history) = state.history.and_then(|id| lookup(app, id)) else {
                            return;
                        };
                        for (id, name, field) in [
                            ("valid_from", "temporal_rel.valid_from", &mut state.from),
                            ("valid_until", "temporal_rel.valid_until", &mut state.until),
                        ] {
                            control_line(ui, |ui| {
                                ui.label(t(name));
                                pick_field(
                                    ui,
                                    id,
                                    history,
                                    field,
                                    day_type,
                                    "temporal_rel.day_hint",
                                    false,
                                );
                            });
                        }
                        ui.small(t("temporal_rel.day_hint"));
                        ui.separator();
                        ui.label(t("temporal_rel.keys"));
                        for (i, (a, b)) in state.pairs.iter_mut().enumerate() {
                            ui.push_id(i, |ui| {
                                control_row(ui, |ui| {
                                    let key = |ty: &str| key_type(ty).is_some();
                                    pick_field(
                                        ui,
                                        "event_key",
                                        event,
                                        a,
                                        key,
                                        "temporal_rel.keys_hint",
                                        false,
                                    );
                                    ui.label("=");
                                    pick_field(
                                        ui,
                                        "history_key",
                                        history,
                                        b,
                                        key,
                                        "temporal_rel.keys_hint",
                                        false,
                                    );
                                })
                            });
                        }
                        control_row(ui, |ui| {
                            if ui
                                .add_enabled(
                                    state.pairs.len() < MAX_KEYS,
                                    egui::Button::new(t("relmap.trail_add_pair")),
                                )
                                .on_hover_text(t("temporal_rel.keys_hint"))
                                .on_disabled_hover_text(t("temporal_rel.capped"))
                                .clicked()
                            {
                                state.pairs.push((None, None));
                            }
                            if ui
                                .add_enabled(state.pairs.len() > 1, egui::Button::new("-"))
                                .on_hover_text(t("relmap.trail_remove"))
                                .on_disabled_hover_text(t("temporal_rel.invalid_bindings"))
                                .clicked()
                            {
                                state.pairs.pop();
                            }
                        });
                        control_line(ui, |ui| {
                            ui.label(t("temporal_rel.value"));
                            pick_field(
                                ui,
                                "history_value",
                                history,
                                &mut state.value,
                                |_| true,
                                "temporal_rel.value_hint",
                                true,
                            );
                        });
                    });
                    if let Some(error) = &state.error {
                        dbmaster::ui::message::selectable_message(
                            ui,
                            ui.visuals().error_fg_color,
                            error,
                        );
                    }
                });
        });
    });
    if let Some(inner) = inner {
        remember_dialog_rect(ctx, id, size, inner.response.rect);
    }
    state.size = size;
    if close {
        state.open = false;
        state.job = None;
        state.error = None;
    } else if run && let Some(history) = state.history.and_then(|id| lookup(app, id)) {
        match state.start(event, history) {
            Ok(()) => ctx.request_repaint(),
            Err(key) => state.error = Some(t(key)),
        }
    }
    app.temporal_relationship_dialog = Some(state);
}

#[cfg(test)]
#[path = "temporal_tests.rs"]
mod tests;
