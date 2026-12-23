//! Inspect exact key pairs in opened native DuckDB tables without loading
//! failures into memory or replacing either source tab.
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use eframe::egui;
use dbmaster::{
    i18n::t,
    ui::control_row::{control_line, control_row},
};

use crate::app::{
    native_source,
    pushdown::{ServerTask, TaskPoll, spawn_local_fallible},
    state::{OctaApp, TabState},
    tabs::TabId,
};

use super::native_binding::{Binding, Endpoint as SavedEndpoint, KeyProfile};
use super::native_review_engine::{Control, Counts, Endpoint, Kind, Page, Plan, Request, Side};

struct Source<'a> {
    tab: &'a TabState,
    path: &'a str,
    table: &'a str,
    proof: &'a native_source::SourceVersion,
}

impl<'a> Source<'a> {
    fn from_tab(tab: &'a TabState) -> Option<Self> {
        (tab.large.is_some()
            && tab.protected_origin.is_none()
            && tab.table.edits.is_empty()
            && tab.table.format_name.as_deref() == Some("DuckDB"))
        .then_some(())?;
        Some(Self {
            tab,
            path: tab.table.source_path.as_deref()?,
            table: tab.sheet_name.as_deref()?,
            proof: tab.native_source_version.as_ref()?,
        })
    }

    fn label(&self) -> String {
        self.tab.title_display()
    }

    fn matches_saved(&self, endpoint: &SavedEndpoint) -> bool {
        self.table == endpoint.table
            && Path::new(self.path)
                .canonicalize()
                .ok()
                .and_then(|resolved| self.proof.binding_id(&resolved))
                .is_some_and(|identity| identity == endpoint.source_id)
    }

    fn endpoint(&self, fields: Vec<String>) -> Option<Endpoint> {
        if !fields.iter().all(|field| {
            self.tab
                .table
                .columns
                .iter()
                .filter(|col| col.name == *field)
                .count()
                == 1
        }) {
            return None;
        }
        Some(Endpoint {
            path: PathBuf::from(self.path),
            table: self.table.to_owned(),
            fields,
        })
    }
}

pub(super) fn available(app: &OctaApp) -> bool {
    app.tabs.iter().filter_map(Source::from_tab).take(2).count() == 2
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Selection {
    ids: [TabId; 2],
    versions: [native_source::SourceVersion; 2],
    request: Request,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Cursor {
    side: Side,
    kind: Kind,
    /// The last rowid from every preceding page, not offsets into either DB.
    history: Vec<i64>,
}

impl Default for Cursor {
    fn default() -> Self {
        Self {
            side: Side::Left,
            kind: Kind::NoMatch,
            history: Vec::new(),
        }
    }
}

fn side_index(side: Side) -> usize {
    match side {
        Side::Left => 0,
        Side::Right => 1,
    }
}

struct Review {
    selection: Selection,
    plan: Plan,
    cursor: Cursor,
    page: Page,
    counts: [Option<Counts>; 2],
    profiles: Option<[KeyProfile; 2]>,
}

enum Answer {
    Page {
        plan: Plan,
        cursor: Cursor,
        page: Page,
    },
    Counts(Side, Counts),
    Profiles([KeyProfile; 2]),
}

struct Work {
    selection: Selection,
    control: Arc<Control>,
    task: ServerTask<Answer>,
}

impl Drop for Work {
    fn drop(&mut self) {
        self.control.cancel();
    }
}

pub(super) struct Panel {
    ids: [Option<TabId>; 2],
    pairs: Vec<[Option<String>; 2]>,
    review: Option<Review>,
    work: Option<Work>,
    cancelling: bool,
    error: Option<String>,
    saved_binding: Option<Binding>,
    binding_note: Option<String>,
    next_profile_check: Option<Instant>,
}

impl Panel {
    pub(super) fn new(app: &OctaApp) -> Self {
        let active = app.tabs.get(app.active_tab).map(|tab| tab.id);
        let mut ids: Vec<_> = app
            .tabs
            .iter()
            .filter_map(Source::from_tab)
            .map(|s| s.tab.id)
            .collect();
        if let Some(pos) = ids.iter().position(|id| Some(*id) == active) {
            ids.swap(0, pos);
        }
        Self {
            ids: [ids.first().copied(), ids.get(1).copied()],
            pairs: vec![[None, None]],
            review: None,
            work: None,
            cancelling: false,
            error: None,
            saved_binding: None,
            binding_note: None,
            next_profile_check: None,
        }
    }

    fn selection(&self, sources: &[Source<'_>]) -> Option<Selection> {
        let ids = [self.ids[0]?, self.ids[1]?];
        if ids[0] == ids[1] {
            return None;
        }
        let source = |idx| sources.iter().find(|source| source.tab.id == ids[idx]);
        let fields = |idx: usize| {
            let fields: Vec<_> = self
                .pairs
                .iter()
                .map(|pair| pair[idx].clone())
                .collect::<Option<_>>()?;
            let unique = fields.iter().collect::<std::collections::HashSet<_>>();
            (unique.len() == fields.len()).then_some(fields)
        };
        let (left, right) = (source(0)?, source(1)?);
        Some(Selection {
            ids,
            versions: [left.proof.clone(), right.proof.clone()],
            request: Request {
                left: left.endpoint(fields(0)?)?,
                right: right.endpoint(fields(1)?)?,
            },
        })
    }

    fn invalidate_review(&mut self) {
        self.review = None;
        self.next_profile_check = None;
        self.error = None;
        self.binding_note = self
            .saved_binding
            .as_ref()
            .map(|_| t("relmap_binding.loaded"));
        self.cancel();
    }

    fn reset(&mut self) {
        self.saved_binding = None;
        self.invalidate_review();
    }

    fn load_binding(&mut self, sources: &[Source<'_>], binding: Binding) -> Result<()> {
        ensure!(self.work.is_none(), "{}", t("relmap.scanning"));
        let resolve = |side: usize| -> Result<TabId> {
            let endpoint = &binding.endpoints()[side];
            let mut matching = sources
                .iter()
                .filter(|source| source.matches_saved(endpoint));
            let first = matching
                .next()
                .with_context(|| t("relmap_binding.missing").replace("{table}", &endpoint.table))?;
            let source = if let Some(second) = matching.next() {
                [first, second]
                    .into_iter()
                    .chain(matching)
                    .find(|candidate| Some(candidate.tab.id) == self.ids[side])
                    .with_context(|| {
                        t("relmap_binding.ambiguous").replace("{table}", &endpoint.table)
                    })?
            } else {
                first
            };
            source
                .proof
                .check(Path::new(source.path))
                .with_context(|| t("relmap_binding.source_changed"))?;
            let fields: Vec<_> = endpoint
                .columns
                .iter()
                .map(|column| column.name.clone())
                .collect();
            ensure!(
                source.endpoint(fields).is_some(),
                "{}",
                t("relmap_binding.column_changed").replace("{table}", &endpoint.table)
            );
            Ok(source.tab.id)
        };
        let left = resolve(0)?;
        let right = resolve(1)?;
        ensure!(left != right, "{}", t("relmap_binding.same_tab"));
        let endpoints = binding.endpoints();
        let pairs = endpoints[0]
            .columns
            .iter()
            .zip(&endpoints[1].columns)
            .map(|(left, right)| [Some(left.name.clone()), Some(right.name.clone())])
            .collect();
        self.reset();
        self.ids = [Some(left), Some(right)];
        self.pairs = pairs;
        self.saved_binding = Some(binding);
        self.binding_note = Some(t("relmap_binding.loaded"));
        Ok(())
    }

    fn save_binding(&self, sources: &[Source<'_>], path: &Path) -> Result<()> {
        let selection = self.selection(sources);
        let review = self
            .review
            .as_ref()
            .filter(|r| self.work.is_none() && Some(&r.selection) == selection.as_ref())
            .with_context(|| t("relmap_binding.need_review"))?;
        review.plan.check()?;
        let binding = review.plan.binding()?;
        let binding = match review.profiles {
            Some(profiles) => binding.with_baseline(profiles)?,
            None => binding,
        };
        review.plan.check()?;
        binding.write_new(path)
    }

    fn binding_controls(&mut self, ui: &mut egui::Ui, sources: &[Source<'_>]) {
        let mut load = false;
        let mut save = false;
        let enabled = self.work.is_none();
        control_row(ui, |ui| {
            load = ui
                .add_enabled(enabled, egui::Button::new(t("relmap_binding.load")))
                .on_hover_text(t("relmap_binding.load_hint"))
                .on_disabled_hover_text(t("relmap.scanning"))
                .clicked();
            save = ui
                .add_enabled(
                    enabled && self.review.is_some(),
                    egui::Button::new(t("relmap_binding.save")),
                )
                .on_hover_text(t("relmap_binding.save_hint"))
                .on_disabled_hover_text(t("relmap_binding.need_review"))
                .clicked();
        });
        if load
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("JSON", &["json"])
                .pick_file()
            && let Err(error) =
                Binding::read(&path).and_then(|binding| self.load_binding(sources, binding))
        {
            self.error = Some(format!("{error:#}"));
        }
        if save
            && let Some(path) = rfd::FileDialog::new()
                .add_filter("JSON", &["json"])
                .set_file_name("dbmaster-relationship.json")
                .save_file()
        {
            match self.save_binding(sources, &path) {
                Ok(()) => {
                    self.error = None;
                    self.binding_note = Some(t("relmap_binding.saved"));
                }
                Err(error) => self.error = Some(format!("{error:#}")),
            }
        }
        if let Some(note) = &self.binding_note {
            ui.label(note);
        }
    }

    fn cancel(&mut self) {
        if let Some(work) = &self.work {
            self.cancelling = true;
            work.control.cancel();
        }
    }

    fn start(
        &mut self,
        selection: Selection,
        action: impl FnOnce(&Control) -> anyhow::Result<Answer> + Send + 'static,
    ) {
        debug_assert!(self.work.is_none());
        let control = Arc::new(Control::default());
        let worker_control = Arc::clone(&control);
        self.work = Some(Work {
            selection,
            control,
            task: spawn_local_fallible(move || action(&worker_control)),
        });
        self.error = None;
    }

    fn run_page(&mut self, selection: Selection, cursor: Cursor, existing: Option<Plan>) {
        let req = selection.request.clone();
        let versions = selection.versions.clone();
        let binding = self.saved_binding.clone();
        self.start(selection, move |control| {
            for (endpoint, version) in [&req.left, &req.right].into_iter().zip(&versions) {
                version.check(&endpoint.path).context(
                    "An opened DuckDB table changed. Reopen it before checking its keys.",
                )?;
            }
            let plan = match existing {
                Some(plan) => plan,
                None => Plan::bind(&req, control)?,
            };
            anyhow::ensure!(
                [plan.version(Side::Left), plan.version(Side::Right)]
                    == [&versions[0], &versions[1]],
                "An opened DuckDB table changed. Reopen it before checking its keys."
            );
            if let Some(binding) = binding {
                plan.verify_binding(&binding)?;
            }
            let page = plan.page(
                cursor.side,
                cursor.kind,
                cursor.history.last().copied(),
                control,
            )?;
            Ok(Answer::Page { plan, cursor, page })
        });
    }

    fn run_counts(&mut self) {
        let Some(review) = &self.review else { return };
        let (plan, side) = (review.plan.clone(), review.cursor.side);
        self.start(review.selection.clone(), move |control| {
            Ok(Answer::Counts(side, plan.counts(side, control)?))
        });
    }

    fn run_profiles(&mut self) {
        let Some(review) = &self.review else { return };
        let plan = review.plan.clone();
        self.start(review.selection.clone(), move |control| {
            Ok(Answer::Profiles(plan.profiles(control)?))
        });
    }

    fn poll(&mut self, sources: &[Source<'_>], ctx: &egui::Context) {
        let selection = self.selection(sources);
        if self
            .review
            .as_ref()
            .is_some_and(|r| Some(&r.selection) != selection.as_ref())
        {
            self.invalidate_review();
            self.error = Some(t("relmap_native.stale"));
        }
        // An open result must not continue claiming a stale measurement
        // is current. Do not stat multiple files at the frame rate.
        if self.review.as_ref().is_some_and(|r| r.profiles.is_some()) {
            let now = Instant::now();
            if self.next_profile_check.is_none_or(|next| now >= next) {
                if let Some(review) = &self.review
                    && let Err(error) = review.plan.check()
                {
                    self.invalidate_review();
                    self.error = Some(format!("{}: {error:#}", t("relmap_binding.source_changed")));
                } else {
                    self.next_profile_check = Some(now + Duration::from_secs(1));
                }
            }
            if let Some(next) = self.next_profile_check {
                ctx.request_repaint_after(next.saturating_duration_since(now));
            }
        }
        let Some(work) = &self.work else { return };
        if Some(&work.selection) != selection.as_ref() {
            self.cancel();
        }
        let Some(work) = &self.work else { return };
        let answer = match work.task.poll() {
            TaskPoll::Pending => {
                ctx.request_repaint_after(Duration::from_millis(40));
                return;
            }
            other => other,
        };
        let Some(work) = self.work.take() else { return };
        if std::mem::take(&mut self.cancelling) {
            return;
        }
        match answer {
            TaskPoll::Ready(Answer::Page { plan, cursor, page }) => {
                if let Err(err) = plan.check() {
                    self.invalidate_review();
                    self.error = Some(format!("{err:#}"));
                    return;
                }
                let (counts, profiles) = self
                    .review
                    .take()
                    .map_or(([None, None], None), |r| (r.counts, r.profiles));
                if self.saved_binding.is_some() && profiles.is_none() {
                    self.binding_note = Some(t("relmap_binding.checked"));
                }
                self.review = Some(Review {
                    selection: work.selection.clone(),
                    plan,
                    cursor,
                    page,
                    counts,
                    profiles,
                });
            }
            TaskPoll::Ready(Answer::Counts(side, counts)) => {
                if let Some(review) = &mut self.review {
                    match review.plan.check() {
                        Ok(()) => review.counts[side_index(side)] = Some(counts),
                        Err(err) => {
                            self.invalidate_review();
                            self.error = Some(format!("{err:#}"));
                        }
                    }
                }
            }
            TaskPoll::Ready(Answer::Profiles(profiles)) => {
                if let Some(review) = &mut self.review {
                    match review.plan.check() {
                        Ok(()) => {
                            review.profiles = Some(profiles);
                            self.binding_note = Some(t("relmap_uniq.verified"));
                            self.next_profile_check = Some(Instant::now() + Duration::from_secs(1));
                            ctx.request_repaint_after(Duration::from_secs(1));
                        }
                        Err(err) => {
                            self.invalidate_review();
                            self.error = Some(format!("{err:#}"));
                        }
                    }
                }
            }
            TaskPoll::Failed(err) => {
                if self
                    .review
                    .as_ref()
                    .is_some_and(|r| r.plan.check().is_err())
                {
                    self.invalidate_review();
                }
                self.error = Some(err);
            }
            TaskPoll::Cancelled | TaskPoll::Pending => {}
        }
    }

    pub(super) fn render(&mut self, app: &OctaApp, ui: &mut egui::Ui) -> Option<i64> {
        let sources: Vec<_> = app.tabs.iter().filter_map(Source::from_tab).collect();
        self.poll(&sources, ui.ctx());
        let mut jump = None;
        egui::ScrollArea::vertical()
            .id_salt("native_review_content")
            .show(ui, |ui| {
                ui.label(t("relmap_native.scope"));
                if sources.len() < 2 {
                    ui.weak(t("relmap_native.need_tabs"));
                    return;
                }
                self.binding_controls(ui, &sources);
                let busy = self.work.is_some();
                let old = self.ids;
                ui.add_enabled_ui(!busy, |ui| {
                    control_row(ui, |ui| {
                        for (i, label) in ["relmap_unassigned.left", "relmap_unassigned.right"]
                            .into_iter()
                            .enumerate()
                        {
                            ui.label(t(label));
                            source_picker(ui, &sources, &mut self.ids[i], i);
                        }
                    });
                    if old != self.ids {
                        self.pairs = vec![[None, None]];
                        self.reset();
                    }
                    for id in self.ids.into_iter().flatten() {
                        if let Some(source) = sources.iter().find(|s| s.tab.id == id) {
                            ui.add(egui::Label::new(source.path).truncate())
                                .on_hover_text(source.path);
                        }
                    }
                    let mut changed = false;
                    for (idx, pair) in self.pairs.iter_mut().enumerate() {
                        control_row(ui, |ui| {
                            ui.label(t("relmap_native.key").replace("{n}", &(idx + 1).to_string()));
                            for (i, field) in pair.iter_mut().enumerate() {
                                let source = sources.iter().find(|s| Some(s.tab.id) == self.ids[i]);
                                changed |= field_picker(ui, source, field, (idx, i));
                            }
                        });
                    }
                    control_row(ui, |ui| {
                        if ui
                            .add_enabled(
                                self.pairs.len() < super::native_review_engine::MAX_FIELDS,
                                egui::Button::new(t("relmap.trail_add_pair")),
                            )
                            .on_hover_text(t("relmap_native.add_hint"))
                            .clicked()
                        {
                            self.pairs.push([None, None]);
                            changed = true;
                        }
                        if ui
                            .add_enabled(
                                self.pairs.len() > 1,
                                egui::Button::new(t("relmap_native.remove")),
                            )
                            .on_hover_text(t("relmap_native.remove_hint"))
                            .clicked()
                        {
                            self.pairs.pop();
                            changed = true;
                        }
                    });
                    if changed {
                        self.reset();
                    }
                    let selection = self.selection(&sources);
                    if ui
                        .add_enabled(
                            selection.is_some(),
                            egui::Button::new(t("relmap_native.run")),
                        )
                        .on_hover_text(t("relmap_native.run_hint"))
                        .on_disabled_hover_text(t("relmap_native.pick_keys"))
                        .clicked()
                        && let Some(selection) = selection
                    {
                        self.invalidate_review();
                        self.run_page(selection, Cursor::default(), None);
                    }
                });
                if self.work.is_some() {
                    control_line(ui, |ui| {
                        ui.spinner();
                        ui.label(t(if self.cancelling {
                            "relmap_native.stopping"
                        } else {
                            "pushdown.running"
                        }));
                        if ui
                            .add_enabled(!self.cancelling, egui::Button::new(t("relmap.cancel")))
                            .on_hover_text(t("relmap.cancel_hint"))
                            .clicked()
                        {
                            self.cancel();
                        }
                    });
                }
                if let Some(err) = &self.error {
                    ui.label(egui::RichText::new(err).color(ui.visuals().error_fg_color));
                }
                if self.review.is_some() {
                    ui.separator();
                    jump = self.render_results(ui);
                } else if let Some(binding) = &self.saved_binding
                    && let Some(baseline) = binding.baseline()
                {
                    ui.separator();
                    let endpoints = binding.endpoints();
                    show_profiles(
                        ui,
                        [&endpoints[0].table, &endpoints[1].table],
                        Some(baseline),
                        None,
                    );
                }
            });
        jump
    }

    fn render_results(&mut self, ui: &mut egui::Ui) -> Option<i64> {
        let review = self.review.as_ref()?;
        let busy = self.work.is_some();
        let mut cursor = review.cursor.clone();
        let mut count = false;
        let mut measure = false;
        control_row(ui, |ui| {
            for (side, label) in [
                (Side::Left, "relmap_unassigned.left"),
                (Side::Right, "relmap_unassigned.right"),
            ] {
                if ui
                    .add_enabled(
                        !busy,
                        egui::Button::selectable(cursor.side == side, t(label)),
                    )
                    .on_hover_text(t("relmap_native.side_hint"))
                    .clicked()
                {
                    cursor.side = side;
                }
            }
            for (kind, label) in [
                (Kind::NoMatch, "relmap_unassigned.no_match"),
                (Kind::Blank, "relmap_unassigned.blank"),
            ] {
                if ui
                    .add_enabled(
                        !busy,
                        egui::Button::selectable(cursor.kind == kind, t(label)),
                    )
                    .on_hover_text(t("relmap_native.kind_hint"))
                    .clicked()
                {
                    cursor.kind = kind;
                }
            }
            count = ui
                .add_enabled(!busy, egui::Button::new(t("relmap_native.count")))
                .on_hover_text(t("relmap_native.count_hint"))
                .clicked();
            measure = ui
                .add_enabled(!busy, egui::Button::new(t("relmap_uniq.measure")))
                .on_hover_text(t("relmap_uniq.measure_hint"))
                .on_disabled_hover_text(t("pushdown.running"))
                .clicked();
        });
        if measure {
            self.run_profiles();
            return None;
        }
        if cursor.side != review.cursor.side || cursor.kind != review.cursor.kind {
            cursor.history.clear();
            self.run_page(review.selection.clone(), cursor, Some(review.plan.clone()));
            return None;
        }
        if let Some(stats) = &review.counts[side_index(cursor.side)] {
            ui.label(
                t("relmap_native.totals")
                    .replace("{rows}", &stats.rows.to_string())
                    .replace("{missing}", &stats.no_match.to_string())
                    .replace("{blank}", &stats.blank.to_string()),
            );
        }
        if review.profiles.is_some() || self.saved_binding.is_some() {
            let baseline = self.saved_binding.as_ref().and_then(Binding::baseline);
            let labels = [
                review.plan.table_label(Side::Left),
                review.plan.table_label(Side::Right),
            ];
            show_profiles(ui, labels, baseline, review.profiles.as_ref());
        }
        if review.page.rows.is_empty() {
            ui.weak(t("relmap_unassigned.empty"));
        }
        control_row(ui, |ui| {
            ui.label(
                t("relmap_native.page").replace("{n}", &(cursor.history.len() + 1).to_string()),
            );
            if ui
                .add_enabled(
                    !busy && !cursor.history.is_empty(),
                    egui::Button::new(t("relmap_native.previous")),
                )
                .on_hover_text(t("relmap_native.previous_hint"))
                .clicked()
            {
                cursor.history.pop();
            }
            if ui
                .add_enabled(
                    !busy && review.page.more,
                    egui::Button::new(t("relmap_native.next")),
                )
                .on_hover_text(t("relmap_native.next_hint"))
                .clicked()
                && let Some(last) = review.page.rows.last()
            {
                cursor.history.push(last.rowid);
            }
        });
        if count {
            self.run_counts();
            return None;
        }
        if cursor != review.cursor {
            self.run_page(review.selection.clone(), cursor, Some(review.plan.clone()));
            return None;
        }
        let mut jump = None;
        for row in &review.page.rows {
            control_line(ui, |ui| {
                if ui
                    .add_enabled(
                        !busy,
                        egui::Button::new(
                            t("relmap_native.original").replace("{row}", &row.rowid.to_string()),
                        ),
                    )
                    .on_hover_text(t("relmap_native.original_hint"))
                    .clicked()
                {
                    jump = Some(row.rowid);
                }
                let keys = row
                    .keys
                    .iter()
                    .map(|key| {
                        key.as_deref()
                            .map_or_else(|| "NULL".to_owned(), |value| format!("{:?}", value))
                    })
                    .collect::<Vec<_>>()
                    .join(" | ");
                ui.add(egui::Label::new(&keys).truncate())
                    .on_hover_text(&keys);
            });
        }
        jump
    }

    pub(super) fn open_original(&mut self, app: &mut OctaApp, rowid: i64) -> bool {
        if self.work.is_some() {
            return false;
        }
        let Some(review) = &self.review else {
            return false;
        };
        let sources: Vec<_> = app.tabs.iter().filter_map(Source::from_tab).collect();
        if self.selection(&sources).as_ref() != Some(&review.selection) {
            self.review = None;
            self.error = Some(t("relmap_native.stale"));
            return false;
        }
        if let Err(err) = review.plan.check() {
            self.review = None;
            self.error = Some(format!("{err:#}"));
            return false;
        }
        let Some(row) = review.page.rows.iter().find(|row| row.rowid == rowid) else {
            return false;
        };
        let plan = review.plan.clone();
        let side = review.cursor.side;
        let path = plan.path(side).to_owned();
        let table = plan.table_label(side).to_owned();
        let field = plan.first_field(side).to_owned();
        let version = plan.version(side).clone();
        let digest = row.digest.clone();
        let verify = plan.clone();
        let worker_path = path.clone();
        let worker_table = table.clone();
        let ok = app.start_large_lead_origin(
            path,
            table,
            move || {
                plan.check()?;
                let result = native_source::open_native(
                    worker_path,
                    worker_table,
                    field,
                    rowid,
                    digest,
                    version,
                )?;
                plan.check()?;
                Ok(result)
            },
            move || verify.check(),
        );
        if !ok {
            self.error = Some(t("relmap_native.open_busy"));
        }
        ok
    }
}

fn profile_status(profile: KeyProfile) -> &'static str {
    if profile.distinct == 0 {
        "relmap_uniq.empty"
    } else if profile.repeated == 0 {
        "relmap_uniq.unique"
    } else {
        "relmap_uniq.repeated"
    }
}

fn profile_change(before: KeyProfile, now: KeyProfile) -> &'static str {
    if before == now {
        "relmap_uniq.unchanged"
    } else if before.distinct > 0 && before.repeated == 0 && now.repeated > 0 {
        "relmap_uniq.lost"
    } else if before.repeated > 0 && now.distinct > 0 && now.repeated == 0 {
        "relmap_uniq.gained"
    } else {
        "relmap_uniq.changed"
    }
}

fn profile_label(profile: KeyProfile) -> String {
    t("relmap_uniq.stats")
        .replace("{status}", &t(profile_status(profile)))
        .replace("{rows}", &profile.rows.to_string())
        .replace("{blank}", &profile.blank.to_string())
        .replace("{distinct}", &profile.distinct.to_string())
        .replace("{repeated}", &profile.repeated.to_string())
        .replace("{max}", &profile.max_repetitions.to_string())
}

fn show_profiles(
    ui: &mut egui::Ui,
    tables: [&str; 2],
    baseline: Option<&[KeyProfile; 2]>,
    current: Option<&[KeyProfile; 2]>,
) {
    if baseline.is_none() {
        ui.weak(t("relmap_uniq.no_baseline"));
    }
    for (side, label) in [
        (Side::Left, "relmap_unassigned.left"),
        (Side::Right, "relmap_unassigned.right"),
    ] {
        let idx = side_index(side);
        ui.strong(format!("{}: {}", t(label), tables[idx]));
        if let Some(before) = baseline {
            ui.label(t("relmap_uniq.before").replace("{stats}", &profile_label(before[idx])));
        }
        if let Some(now) = current {
            ui.label(t("relmap_uniq.now").replace("{stats}", &profile_label(now[idx])));
            if let Some(before) = baseline {
                ui.label(t(profile_change(before[idx], now[idx])));
            }
        } else {
            ui.weak(t("relmap_uniq.not_measured"));
        }
    }
}

fn source_picker(ui: &mut egui::Ui, sources: &[Source<'_>], id: &mut Option<TabId>, index: usize) {
    let label = sources
        .iter()
        .find(|s| Some(s.tab.id) == *id)
        .map_or_else(|| t("relmap_native.choose"), Source::label);
    egui::ComboBox::from_id_salt(("native_source", index))
        .selected_text(label)
        .show_ui(ui, |ui| {
            for source in sources {
                ui.selectable_value(id, Some(source.tab.id), source.label())
                    .on_hover_text(source.path);
            }
        })
        .response
        .on_hover_text(t("relmap_native.source_hint"));
}

fn field_picker(
    ui: &mut egui::Ui,
    source: Option<&Source<'_>>,
    field: &mut Option<String>,
    key: (usize, usize),
) -> bool {
    let mut changed = false;
    ui.add_enabled_ui(source.is_some(), |ui| {
        egui::ComboBox::from_id_salt(("native_key", key))
            .selected_text(field.clone().unwrap_or_else(|| t("relmap_native.choose")))
            .show_ui(ui, |ui| {
                if let Some(source) = source {
                    for col in &source.tab.table.columns {
                        changed |= ui
                            .selectable_value(field, Some(col.name.clone()), &col.name)
                            .on_hover_text(t("relmap_native.key_hint"))
                            .changed();
                    }
                }
            })
            .response
            .on_hover_text(t("relmap_native.key_hint"));
    });
    changed
}

#[cfg(test)]
#[path = "native_review_tests.rs"]
mod tests;
