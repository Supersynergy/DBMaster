//! Session-only form and result view for a list of exact lead identifiers.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{Arc, Mutex},
};

use eframe::egui;
use dbmaster::i18n::t;
use dbmaster::ui::control_row::{control_line, control_row};

use super::{
    FieldScope, Hit, SourceKey, aliases, batch, display_value, evidence_label, file_label, label, loaded,
    mapping, result_kinds, result_sources,
};
use crate::app::state::TabState;

pub(super) type Preview = Arc<Mutex<Vec<batch::PreviewRow>>>;

#[derive(Default)]
pub(super) struct Panel {
    pub(super) draft: String,
    pub(super) mode: batch::Mode,
    pub(super) focus: bool,
    pub(super) result: Option<batch::ResultSet>,
    pub(super) preview: Option<Preview>,
    pub(super) feeding: Option<Arc<batch::Request>>,
    pub(super) targets: Vec<loaded::Target>,
    name_contexts: BTreeMap<u64, loaded::NameContext>,
    pub(super) needs_validation: bool,
    pub(super) submitted_draft: String,
    pub(super) submitted_fields: FieldScope,
    pub(super) submitted_sources: BTreeSet<SourceKey>,
    pub(super) submitted_mappings: mapping::Mappings,
    pub(super) submitted_alias_book: Option<aliases::Book>,
    selected: Option<usize>,
    status_filter: StatusFilter,
    result_kind: result_kinds::Filter,
    result_source: result_sources::Filter,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum StatusFilter {
    #[default]
    All,
    One,
    Review,
    Missing,
    Incomplete,
}

impl StatusFilter {
    const OPTIONS: [Self; 5] = [Self::All, Self::One, Self::Review, Self::Missing, Self::Incomplete];

    fn key(self) -> &'static str {
        match self {
            Self::All => "lead_target.all",
            Self::One => "lead_batch.status_one",
            Self::Review => "lead_batch.status_review",
            Self::Missing => "lead_batch.status_missing",
            Self::Incomplete => "lead_batch.status_incomplete",
        }
    }

    fn accepts(self, summary: &batch::Summary<'_>) -> bool {
        use batch::Status;
        if self == Self::All {
            return true;
        }
        let status = if summary.partial || summary.status == Status::Unchecked {
            Self::Incomplete
        } else {
            match summary.status {
                Status::Found => Self::One,
                Status::Unresolved | Status::Ambiguous => Self::Review,
                Status::Missing => Self::Missing,
                Status::Unchecked => Self::Incomplete,
            }
        };
        self == status
    }

    fn lines(self, result: &batch::ResultSet) -> Cow<'_, [(usize, usize)]> {
        if self == Self::All {
            return Cow::Borrowed(&result.request.lines);
        }
        let visible: Vec<_> = (0..result.request.entries.len())
            .map(|slot| self.accepts(&result.summary(slot)))
            .collect();
        Cow::Owned(
            result.request.lines.iter().copied().filter(|(_, slot)| visible[*slot]).collect(),
        )
    }
}

#[derive(Clone, Copy)]
pub(super) struct FilteredScope {
    filter: StatusFilter,
    pub(super) shown: usize,
    total: usize,
}

impl FilteredScope {
    pub(super) fn includes(self, summary: &batch::Summary<'_>) -> bool {
        self.filter.accepts(summary)
    }

    pub(super) fn note(self) -> String {
        t("lead_review.filtered_scope")
            .replace("{shown}", &self.shown.to_string())
            .replace("{total}", &self.total.to_string())
    }
}

#[derive(Default)]
pub(super) struct Action {
    pub(super) submit: bool,
    pub(super) cancel: bool,
    pub(super) close: bool,
    pub(super) origin: Option<Hit>,
    pub(super) tab: Option<u64>,
    pub(super) followup: Option<usize>,
    pub(super) reveal: Option<PathBuf>,
}

impl Panel {
    pub(super) fn filtered_scope(&self) -> Option<FilteredScope> {
        let result = self.result.as_ref()?;
        let filter = self.status_filter;
        (filter != StatusFilter::All).then(|| FilteredScope {
            filter,
            shown: filter.lines(result).len(),
            total: result.request.lines.len(),
        })
    }

    pub(super) fn contact_offer(&self) -> Option<super::contact::Offer> {
        let result = self.result.as_ref()?;
        let slot = self.selected?;
        let offer = super::contact::Offer::batch(result, slot)?;
        if (self.result_source.active() || self.result_kind.active())
            && !result.summary(slot).hits.iter().any(|hit|
                self.result_source.matches(hit) && self.result_kind.matches(hit) && offer.belongs_to(hit))
        {
            return None;
        }
        Some(offer)
    }

    pub(super) fn focus_result_source(&mut self) {
        self.result_source.focus();
    }

    pub(super) fn result_source_active(&self) -> bool {
        self.selected.is_some() && self.result_source.active()
    }

    pub(super) fn clear_selection(&mut self) {
        self.selected = None;
        self.result_kind = result_kinds::Filter::default();
        self.result_source = result_sources::Filter::default();
    }

    #[cfg(test)]
    pub(super) fn validate(&mut self, tabs: &[TabState]) {
        self.validate_with_coverage(tabs, None);
    }

    pub(super) fn validate_with_coverage(
        &mut self,
        tabs: &[TabState],
        coverage: Option<&super::coverage::Ledger>,
    ) {
        if !std::mem::take(&mut self.needs_validation) {
            return;
        }
        self.name_contexts.clear();
        if let Some(result) = &mut self.result {
            let fuzzy = result.request.mode != batch::Mode::Exact;
            for lane in &mut result.lanes {
                let SourceKey::Loaded(id) = lane.key else {
                    continue;
                };
                if let Some(target) = self
                    .targets
                    .iter()
                    .find(|target| target.verifies_batch(id, tabs))
                {
                    if fuzzy && let Some(context) = target.batch_name_context() {
                        self.name_contexts.insert(id, context);
                    }
                } else {
                    if let Some(ledger) = coverage {
                        ledger.invalidate(&lane.key);
                    }
                    lane.invalidate("Source changed before final results were delivered.".into());
                }
            }
        }
        self.targets.clear();
    }

    pub(super) fn render(
        &mut self,
        ui: &mut egui::Ui,
        de: bool,
        running: bool,
        disabled: Option<&str>,
        stale: bool,
        tabs: &[TabState],
    ) -> Action {
        let mut action = Action::default();
        control_line(ui, |ui| {
            let label = ui.label(t("multi_search.mode"));
            ui.add_enabled_ui(!running, |ui| {
                egui::ComboBox::from_id_salt("lead_batch_mode")
                    .selected_text(t(self.mode.key()))
                    .show_ui(ui, |ui| {
                        for mode in [
                            batch::Mode::Exact,
                            batch::Mode::Company,
                            batch::Mode::Person,
                            batch::Mode::Mixed,
                        ] {
                            ui.selectable_value(&mut self.mode, mode, t(mode.key()))
                                .on_hover_text(t("lead_batch.match_mode_hint"));
                        }
                    })
                    .response
                    .labelled_by(label.id)
                    .on_hover_text(t("lead_batch.match_mode_hint"));
            });
        });
        let input_hint = match self.mode {
            batch::Mode::Exact => "lead_batch.input_hint",
            batch::Mode::Mixed => "lead_batch.mixed_hint",
            _ => "lead_batch.fuzzy_input_hint",
        };
        let id = ui.make_persistent_id("lead_batch_input");
        // Consume Ctrl/Cmd+Enter before TextEdit can insert a newline.
        let focused = ui.memory(|m| m.has_focus(id));
        let mut paste_refused = false;
        let submit_key = focused
            && ui.input_mut(|input| {
                let mut used = self.draft.chars().count();
                input.events.retain(|event| {
                    let egui::Event::Paste(paste) = event else {
                        return true;
                    };
                    let added = paste.chars().take(batch::MAX_DRAFT_CHARS + 1).count();
                    if used.saturating_add(added) > batch::MAX_DRAFT_CHARS {
                        paste_refused = true;
                        false
                    } else {
                        used += added;
                        true
                    }
                });
                input.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)
            });
        let input = ui
            .add(
                egui::TextEdit::multiline(&mut self.draft)
                    .id(id)
                    .desired_rows(3)
                    .desired_width(f32::INFINITY)
                    .hint_text(t(input_hint)),
            )
            .on_hover_text(t(input_hint));
        // A huge paste is rejected whole rather than cut into valid-looking
        // IDs. Validate the complete draft separately on submission as well.
        if paste_refused {
            ui.small(label(
                de,
                "Einfügen abgelehnt: Die Liste wäre zu lang.",
                "Paste refused: the list would be too long.",
            ));
        }
        if self.draft.chars().take(batch::MAX_DRAFT_CHARS + 1).count() > batch::MAX_DRAFT_CHARS {
            ui.small(label(
                de,
                "Eingabe zu lang. Kürze die Liste vor dem Start.",
                "Input is too long. Shorten the list before searching.",
            ));
        }
        if std::mem::take(&mut self.focus) {
            input.request_focus();
        }
        control_line(ui, |ui| {
            if running {
                action.cancel = ui
                    .button(t("common.cancel"))
                    .on_hover_text(t("treesearch.cancel_hint"))
                    .clicked();
            } else {
                let allowed = disabled.is_none();
                action.submit = ui
                    .add_enabled(allowed, egui::Button::new(t("multi_search.search")))
                    .on_hover_text(t("lead_batch.mode_hint"))
                    .on_disabled_hover_text(disabled.unwrap_or_default())
                    .clicked()
                    || (allowed && submit_key);
            }
            action.close = ui
                .small_button("×")
                .on_hover_text(t("multi_search.close_hint"))
                .clicked();
        });
        if let Some(reason) = disabled {
            ui.small(reason);
        }
        if running {
            ui.spinner();
            if !stale && let Some(preview) = &self.preview {
                let rows = preview.lock().map(|rows| rows.clone()).unwrap_or_default();
                if !rows.is_empty() {
                    ui.strong(label(de, "Vorläufige Stapeltreffer", "Preliminary batch matches"));
                    ui.small(label(
                        de,
                        "Bis zu 12 Eingaben. Weitere Quellen können die Reihenfolge ändern. Aktionen erst nach Abschluss.",
                        "Up to 12 inputs. Other sources may change the ranking. Actions unlock when the search finishes.",
                    ));
                    egui::ScrollArea::vertical()
                        .id_salt("preliminary_batch_matches")
                        .max_height(155.0)
                        .show(ui, |ui| {
                            for row in rows {
                                let reason = if row.spelling_only {
                                    label(de, "Schreibvariante ß/ss", "ß/ss spelling variant")
                                } else if de {
                                    &row.reason_de
                                } else {
                                    &row.reason_en
                                };
                                let source = if row.source.is_empty() {
                                    label(de, "Offener Tab", "Open tab")
                                } else {
                                    &row.source
                                };
                                ui.label(format!("{}: {} - {reason}", row.line, row.value));
                                ui.small(format!("{source} - {} - {}", row.table, row.column));
                            }
                        });
                }
            }
        }
        let Some(result) = &self.result else {
            return action;
        };
        if stale || self.mode != result.request.mode {
            ui.small(label(
                de,
                "Diese Ergebnisse stammen aus dem vorherigen Stapel.",
                "These results are from the previous batch.",
            ));
        }
        if result.request.has_row_filters() {
            ui.small(label(
                de,
                "Der Stapel prüft Filter auf derselben Quellzeile vor der Rangfolge.",
                "The batch checks filters on the same source row before ranking.",
            ));
        }
        egui::CollapsingHeader::new(label(de, "Geprüfte Quellen", "Checked sources"))
            .id_salt("lead_batch_coverage")
            .show(ui, |ui| {
                for lane in &result.lanes {
                    ui.small(format!(
                        "{}: {} {}",
                        lane.title,
                        lane.tables,
                        label(de, "Tabellen", "tables")
                    ));
                    if lane.partial || lane.checked.is_empty() {
                        ui.small(label(de, "Prüfung unvollständig", "Check incomplete"));
                    }
                    for issue in &lane.issues {
                        ui.small(issue);
                    }
                }
            });
        control_row(ui, |ui| {
            let caption = ui.label(t("lead_batch.status_filter"));
            for filter in StatusFilter::OPTIONS {
                ui.selectable_value(&mut self.status_filter, filter, t(filter.key()))
                    .labelled_by(caption.id)
                    .on_hover_text(t("lead_batch.status_filter_hint"));
            }
        });
        let lines = self.status_filter.lines(result);
        if self.status_filter != StatusFilter::All {
            control_row(ui, |ui| {
                ui.label(format!("{}/{}", lines.len(), result.request.lines.len()));
                ui.small(t("lead_batch.status_export_all"));
            });
            if self.selected.is_some_and(|slot| !lines.iter().any(|(_, visible)| slot == *visible)) {
                // Keep the result borrow local to this frame.
                self.selected = None;
                self.result_kind = result_kinds::Filter::default();
                self.result_source = result_sources::Filter::default();
            }
        }
        if lines.is_empty() {
            ui.label(t("search.no_matches"));
        }
        egui::ScrollArea::vertical()
            .id_salt(("lead_batch_results", self.status_filter))
            .max_height(155.0)
            .show_rows(ui, 26.0, lines.len(), |ui, rows| {
                for (line, slot) in &lines[rows] {
                    let summary = result.summary(*slot);
                    let status = if result.request.wants_names(&result.request.entries[*slot])
                        && !summary.hits.first().is_some_and(|hit| hit.role.exact())
                    {
                        match summary.status {
                            _ if summary.hits.is_empty()
                                && summary.orthographic_spelling.is_some() =>
                            {
                                if summary.partial {
                                    label(
                                        de,
                                        "Schreibvariante ß/ss, Prüfung offen",
                                        "ß/ss spelling variant, check incomplete",
                                    )
                                } else {
                                    label(de, "Schreibvariante ß/ss", "ß/ss spelling variant")
                                }
                            }
                            batch::Status::Found if summary.partial => label(
                                de,
                                "1 Vorschlag, Prüfung offen",
                                "1 suggestion, check incomplete",
                            ),
                            batch::Status::Found => label(de, "Ein Vorschlag", "One suggestion"),
                            batch::Status::Unresolved | batch::Status::Ambiguous
                                if summary.partial =>
                            {
                                label(
                                    de,
                                    "Vorschläge, Prüfung offen",
                                    "Suggestions, check incomplete",
                                )
                            }
                            batch::Status::Ambiguous => {
                                label(de, "Mehrere Zeilen belegt", "Several rows found")
                            }
                            batch::Status::Unresolved => label(
                                de,
                                "Feldbelege, Zuordnung offen",
                                "Field matches, row identity unknown",
                            ),
                            batch::Status::Missing => {
                                label(de, "Kein Namensvorschlag", "No name suggestion")
                            }
                            batch::Status::Unchecked => label(
                                de,
                                "Nicht prüfbar oder Prüfung offen",
                                "Uncheckable or incomplete",
                            ),
                        }
                    } else {
                        match summary.status {
                            batch::Status::Found if summary.partial => {
                                label(de, "1 Beleg, Prüfung offen", "1 match, check incomplete")
                            }
                            batch::Status::Found => {
                                label(de, "Genau ein Treffer", "One exact match")
                            }
                            batch::Status::Ambiguous if summary.partial => label(
                                de,
                                "Mehrdeutig, Prüfung offen",
                                "Ambiguous, check incomplete",
                            ),
                            batch::Status::Ambiguous => label(de, "Mehrdeutig", "Ambiguous"),
                            batch::Status::Unresolved => label(
                                de,
                                "Feldbelege, Zeilenzuordnung offen",
                                "Field matches, row identity unknown",
                            ),
                            batch::Status::Missing => label(de, "Nicht gefunden", "Not found"),
                            batch::Status::Unchecked => {
                                label(de, "Nicht vollständig geprüft", "Not fully checked")
                            }
                        }
                    };
                    let value = display_value(&result.request.entries[*slot]);
                    let text = format!("{line}: {value} - {status}");
                    let response = ui
                        .add_sized(
                            [ui.available_width(), 26.0],
                            egui::Button::selectable(self.selected == Some(*slot), &text)
                                .wrap_mode(egui::TextWrapMode::Truncate),
                        )
                        .on_hover_text(text);
                    if response.clicked() && self.selected != Some(*slot) {
                        if self.selected.is_some() {
                            self.result_source = result_sources::Filter::default();
                            self.result_kind = result_kinds::Filter::default();
                        }
                        self.selected = Some(*slot);
                    }
                }
            });
        if let Some(slot) = self
            .selected
            .filter(|slot| *slot < result.request.entries.len())
        {
            if result.request.mode.role().is_some()
                && ui
                    .add_enabled(
                        !running
                            && !stale
                            && disabled.is_none()
                            && self.mode == result.request.mode,
                        egui::Button::new(t("lead_batch.more_names")),
                    )
                    .on_hover_text(t("lead_batch.more_names_hint"))
                    .on_disabled_hover_text(t("lead_review.need_current"))
                    .clicked()
            {
                action.followup = Some(slot);
            }
            if result.request.alias_conflicts.contains(&slot) {
                ui.colored_label(ui.visuals().warn_fg_color, t("lead_alias.conflict"));
            }
            let summary = result.summary(slot);
            action.reveal = self.result_source.show(ui, summary.hits.iter().copied()
                .chain(summary.suggestions.iter().copied())
                .chain(summary.alternative_spelling.iter().map(|alt| alt.hit))
                .chain(summary.orthographic_spelling.iter().map(|alt| alt.hit)),
                !running,
                !running && !stale && !action.submit && disabled.is_none()
                    && self.mode == result.request.mode && self.draft == self.submitted_draft,
            ).reveal;
            self.result_kind.show(ui, summary.hits.iter().copied()
                .chain(summary.suggestions.iter().copied())
                .chain(summary.alternative_spelling.iter().map(|alt| alt.hit))
                .chain(summary.orthographic_spelling.iter().map(|alt| alt.hit)), !running, de);
            let filtered = self.result_source.active() || self.result_kind.active();
            if filtered {
                ui.small(t("lead_result_source.batch_note"));
            }
            let mut shown = false;
            let rules = result.request.rule().and_then(|rule| rule.compile().ok());
            for (hit, alternate, orthographic, starts_suggestions) in summary
                .hits
                .into_iter()
                .map(|hit| (hit, None, false, false))
                .chain(summary.suggestions.into_iter()
                    .filter(|hit| self.result_source.matches(hit) && self.result_kind.matches(hit))
                    .enumerate()
                    .map(|(i, hit)| (hit, None, false, i == 0)))
                .chain(
                    summary
                        .alternative_spelling
                        .map(|alt| (alt.hit, Some(alt.raw), false, false)),
                )
                .chain(
                    summary
                        .orthographic_spelling
                        .map(|alt| (alt.hit, Some(alt.raw), true, false)),
                )
            {
                if !self.result_source.matches(hit) || !self.result_kind.matches(hit) {
                    continue;
                }
                shown = true;
                if starts_suggestions {
                    ui.separator();
                    ui.strong(label(de, "Namensvorschläge", "Name suggestions"));
                }
                if let Some(raw) = alternate {
                    ui.separator();
                    if orthographic {
                        ui.strong(label(de, "Schreibvariante ß/ss", "ß/ss spelling variant"));
                        ui.label(display_value(raw));
                    } else {
                        ui.strong(label(de, "Andere Schreibweise", "Other spelling"));
                        if raw != hit.value {
                            ui.small(display_value(raw));
                        }
                    }
                }
                if !orthographic {
                    ui.label(evidence_label(hit, de));
                }
                if !stale && hit.rule_mask != 0 && let Some(program) = &rules {
                    let reason = program.reason(hit.rule_mask, de);
                    if !reason.is_empty() {
                        ui.small(format!("{}: {reason}", label(de, "Erfüllte Regeln", "Satisfied rules")));
                    }
                }
                let source = if hit.path.as_os_str().is_empty() {
                    label(de, "Offener Tab", "Open tab").to_owned()
                } else {
                    file_label(&hit.path)
                };
                ui.small(format!("{source} - {} - {}", hit.table, hit.column))
                    .on_hover_text(hit.path.display().to_string());
                if !stale && !hit.role.exact() {
                    let local = hit
                        .tab
                        .and_then(|id| self.name_contexts.get(&id))
                        .and_then(|binding| binding.verified(hit, tabs));
                    if let Some(context) =
                        local.as_ref().or_else(|| batch::verified_name_context(hit))
                    {
                        for (title, context) in [
                            (label(de, "Firma", "Company"), &context.company),
                            (label(de, "Ort", "City"), &context.city),
                        ] {
                            if let Some((field, value)) = context {
                                ui.small(format!("{title}: {}", display_value(value)))
                                    .on_hover_text(field);
                            }
                        }
                    }
                }
                control_row(ui, |ui| {
                    // A valid source-row anchor cannot prove that a
                    // removed alias still links that row to the input.
                    let open = !(stale && (hit.alias_match || result.request.has_row_filters()));
                    if hit.origin.is_some()
                        && ui
                            .add_enabled(open, egui::Button::new(label(de, "Originalzeile", "Original row")).small())
                            .on_hover_text(t("lead_batch.evidence_hint"))
                            .on_disabled_hover_text(t("lead_review.need_current"))
                            .clicked()
                    {
                        action.origin = Some(hit.clone());
                    }
                    if let Some(tab) = hit.tab
                        && ui
                            .add_enabled(open, egui::Button::new(label(de, "Quelltab", "Source tab")).small())
                            .on_hover_text(t("lead_batch.evidence_hint"))
                            .on_disabled_hover_text(t("lead_review.need_current"))
                            .clicked()
                    {
                        action.tab = Some(tab);
                    }
                });
            }
            if filtered && !shown {
                ui.weak(t("search.no_matches"));
            }
        }
        action
    }

    pub(super) fn is_stale(
        &self,
        fields: &FieldScope,
        sources: &BTreeSet<SourceKey>,
        mappings: &mapping::Mappings,
        alias_book: &aliases::Book,
    ) -> bool {
        self.draft != self.submitted_draft
            || *fields != self.submitted_fields
            || *sources != self.submitted_sources
            || *mappings != self.submitted_mappings
            || self.submitted_alias_book.as_ref().is_some_and(|book| book != alias_book)
    }

    pub(super) fn native_paths(
        selected: &BTreeSet<SourceKey>,
        pinned: Option<&[PathBuf]>,
    ) -> Vec<PathBuf> {
        pinned.map_or_else(
            || {
                selected
                    .iter()
                    .filter_map(|src| match src {
                        SourceKey::Native(path) => Some(path.clone()),
                        SourceKey::Loaded(_) => None,
                    })
                    .collect()
            },
            |paths| paths.to_vec(),
        )
    }
}

#[cfg(test)]
#[path = "batch_panel_filter_tests.rs"]
mod filter_tests;
