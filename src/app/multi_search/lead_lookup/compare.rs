//! Compare search candidates without turning search positions into identities.
//! Only the separate decision journal can save a verified pair for reuse.

use std::time::{Duration, Instant};

use eframe::egui;
use dbmaster::i18n::t;
use dbmaster::ui::control_row::control_row;

use super::{
    Hit,
    decisions::{Pair, SearchContext, Store, Verdict},
    display_value, evidence_label, file_label, groups, label, rules,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Left,
    Right,
    Neither,
}

impl Choice {
    const ALL: [Self; 3] = [Self::Left, Self::Right, Self::Neither];

    fn stored(self, reversed: bool) -> Verdict {
        match (self, reversed) {
            (Self::Neither, _) => Verdict::Neither,
            (Self::Left, false) | (Self::Right, true) => Verdict::First,
            (Self::Right, false) | (Self::Left, true) => Verdict::Second,
        }
    }

    fn from_stored(verdict: Verdict, reversed: bool) -> Self {
        match (verdict, reversed) {
            (Verdict::Neither, _) => Self::Neither,
            (Verdict::First, false) | (Verdict::Second, true) => Self::Left,
            (Verdict::Second, false) | (Verdict::First, true) => Self::Right,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Left => "lead_compare.left",
            Self::Right => "lead_compare.right",
            Self::Neither => "lead_compare.neither",
        }
    }
}

#[derive(Default)]
pub(super) struct Compare {
    pub(super) open: bool,
    rows: Vec<usize>,
    choice: Option<Choice>,
    edited: bool,
    store: Option<Store>,
    pair: Option<Pair>,
    last_check: Option<Instant>,
}

impl Compare {
    pub(super) fn invalidate(&mut self) {
        self.rows.clear();
        self.clear_choice();
    }

    fn clear_choice(&mut self) {
        self.choice = None;
        self.edited = false;
        self.pair = None;
        self.last_check = None;
    }

    pub(super) fn bind(
        &mut self,
        view: &groups::View,
        hits: &[Hit],
        context: Option<&SearchContext>,
    ) {
        if !self.open {
            return;
        }
        let opened_store = self.store.is_none();
        let store = self
            .store
            .get_or_insert_with(|| Store::at(dbmaster::ui::settings::AppSettings::config_dir()));
        if self.rows.len() < 2
            || self
                .last_check
                .is_some_and(|t| t.elapsed() < Duration::from_millis(650))
        {
            return;
        }
        self.last_check = Some(Instant::now());
        let next = view
            .comparison_proofs(self.rows[0], hits)
            .zip(view.comparison_proofs(self.rows[1], hits))
            .and_then(|(a, b)| Pair::prove(&a, &b, context?));
        if self.pair != next || (opened_store && !self.edited) {
            self.edited = false;
            self.choice = next.as_ref().and_then(|pair| {
                store
                    .get(&pair.id)
                    .map(|v| Choice::from_stored(v, pair.reversed))
            });
            self.pair = next;
        }
    }

    fn save_choice(&mut self) {
        if let (Some(store), Some(pair), Some(choice)) = (&mut self.store, &self.pair, self.choice)
        {
            if store.save(pair, choice.stored(pair.reversed)) {
                self.edited = false;
            } else if !pair.fresh() {
                // The source changed between rendering and activating the button.
                self.clear_choice();
            }
        }
    }

    fn saved_choice(&self) -> Option<Choice> {
        let pair = self.pair.as_ref()?;
        self.store
            .as_ref()?
            .get(&pair.id)
            .map(|v| Choice::from_stored(v, pair.reversed))
    }

    fn undo(&mut self) {
        let saved = self.saved_choice();
        if self.edited && self.choice != saved {
            // Discard the unsaved draft before offering to remove the saved choice.
            self.choice = saved;
            self.edited = false;
            return;
        }
        if saved.is_some()
            && let (Some(store), Some(pair)) = (&mut self.store, &self.pair)
            && !store.remove(&pair.id)
        {
            return;
        }
        self.choice = None;
        self.edited = false;
    }

    fn toggle(&mut self, index: usize) {
        if let Some(pos) = self.rows.iter().position(|row| *row == index) {
            self.rows.remove(pos);
        } else if self.rows.len() < 2 {
            self.rows.push(index);
        } else {
            return;
        }
        self.clear_choice();
    }

    pub(super) fn launcher(&mut self, ui: &mut egui::Ui) {
        let title = t("lead_compare.title");
        if ui
            .button(format!("{title} ({}/2)", self.rows.len()))
            .on_hover_text(t("lead_compare.title_hint"))
            .clicked()
        {
            self.open = true;
        }
    }

    pub(super) fn pick_button(&mut self, ui: &mut egui::Ui, index: usize) {
        let picked = self.rows.contains(&index);
        // A visible snapshot reference also distinguishes two otherwise
        // identical records; it is not a physical row number.
        let text = format!("{} #{}", t("lead_compare.pick"), index + 1);
        let text = match self.rows.iter().position(|row| *row == index) {
            Some(0) => format!("{text} (A)"),
            Some(_) => format!("{text} (B)"),
            None => text,
        };
        let hint = t("lead_compare.pick_hint");
        if ui
            .add_enabled(
                picked || self.rows.len() < 2,
                egui::Button::selectable(picked, text).small(),
            )
            .on_hover_text(&hint)
            .on_disabled_hover_text(hint)
            .clicked()
        {
            self.toggle(index);
        }
    }

    pub(super) fn render(
        &mut self,
        ctx: &egui::Context,
        view: &groups::View,
        hits: &[Hit],
        rules: Option<&rules::Program<'_>>,
        rule_only: bool,
        de: bool,
        filtered_results: bool,
    ) {
        if !self.open {
            return;
        }
        let mut open = true;
        let width = (ctx.content_rect().width() - 24.0).clamp(280.0, 780.0);
        let [first_id, second_id] = [self.rows.first().copied(), self.rows.get(1).copied()];
        let [first, second] =
            [first_id, second_id].map(|index| index.and_then(|i| view.comparison_proofs(i, hits)));

        egui::Window::new(t("lead_compare.title"))
            .id(egui::Id::new("lead_candidate_compare"))
            .open(&mut open)
            .collapsible(false)
            .default_width(width)
            .max_width(width)
            .show(ctx, |ui| {
                ui.label(t("lead_compare.decision_hint"));
                if filtered_results {
                    ui.small(label(
                        de,
                        "Der Vergleich zeigt alle Belege der gewählten Zeilen, auch ausgeblendete.",
                        "The comparison shows all evidence for the selected rows, including hidden results.",
                    ));
                }
                control_row(ui, |ui| {
                    let allowed = first.is_some() && second.is_some();
                    for choice in Choice::ALL {
                        let hint = if allowed {
                            "lead_compare.decision_hint"
                        } else {
                            "lead_compare.need_two"
                        };
                        if ui
                            .add_enabled(
                                allowed,
                                egui::Button::selectable(
                                    self.choice == Some(choice),
                                    t(choice.key()),
                                ),
                            )
                            .on_hover_text(t(hint))
                            .on_disabled_hover_text(t(hint))
                            .clicked()
                        {
                            self.choice = Some(choice);
                            self.edited = true;
                        }
                    }
                    self.persistence_controls(ui);
                    let saved = self.saved_choice();
                    let undo_hint = if saved.is_some() && (!self.edited || self.choice == saved) {
                        "lead_decisions.remove_hint"
                    } else {
                        "lead_compare.undo_hint"
                    };
                    if ui
                        .add_enabled(
                            self.choice.is_some() || self.saved_choice().is_some(),
                            egui::Button::new(t("lead_compare.undo")),
                        )
                        .on_hover_text(t(undo_hint))
                        .on_disabled_hover_text(t(undo_hint))
                        .clicked()
                    {
                        self.undo();
                    }
                    if ui
                        .add_enabled(
                            !self.rows.is_empty(),
                            egui::Button::new(t("union_tree.clear")),
                        )
                        .on_hover_text(t("lead_compare.pick_hint"))
                        .on_disabled_hover_text(t("lead_compare.need_two"))
                        .clicked()
                    {
                        self.invalidate();
                    }
                });
                if let Some(choice) = self.choice {
                    ui.strong(t("lead_compare.choice").replace("{choice}", &t(choice.key())));
                }
                if let Some(saved) = self.saved_choice()
                    && let Some(pair) = &self.pair
                {
                    ui.label(format!(
                        "{} / #{}",
                        t("lead_decisions.saved").replace("{choice}", &t(saved.key())),
                        &pair.id[..12]
                    ));
                }
                self.manage(ui);
                ui.separator();
                if first.is_none() || second.is_none() {
                    ui.weak(t("lead_compare.need_two"));
                }
                egui::ScrollArea::vertical()
                    .max_height((ctx.content_rect().height() * 0.58).max(130.0))
                    .show(ui, |ui| {
                        if width >= 585.0 {
                            ui.columns(2, |cols| {
                                card(
                                    &mut cols[0],
                                    "A",
                                    first_id,
                                    first.as_deref(),
                                    rules,
                                    rule_only,
                                    de,
                                );
                                card(
                                    &mut cols[1],
                                    "B",
                                    second_id,
                                    second.as_deref(),
                                    rules,
                                    rule_only,
                                    de,
                                );
                            });
                        } else {
                            card(ui, "A", first_id, first.as_deref(), rules, rule_only, de);
                            ui.separator();
                            card(ui, "B", second_id, second.as_deref(), rules, rule_only, de);
                        }
                    });
            });
        if !open {
            // Keep the session choice, but refresh the journal when reopened.
            self.last_check = None;
            self.store = None;
        }
        self.open = open;
    }

    fn persistence_controls(&mut self, ui: &mut egui::Ui) {
        let available = self.store.as_ref().is_some_and(|s| s.available);
        let hint = if self.pair.is_none() {
            "lead_decisions.unavailable"
        } else if !available {
            "lead_decisions.store_error"
        } else if self.choice.is_none() {
            "lead_decisions.choose_first"
        } else {
            "lead_decisions.save_hint"
        };
        if ui
            .add_enabled(
                available && self.pair.is_some() && self.choice.is_some(),
                egui::Button::new(t("lead_decisions.save")),
            )
            .on_hover_text(t(hint))
            .on_disabled_hover_text(t(hint))
            .clicked()
        {
            self.save_choice();
        }
    }

    fn manage(&mut self, ui: &mut egui::Ui) {
        let Some(store) = self.store.as_ref() else {
            return;
        };
        if !store.available {
            ui.colored_label(ui.visuals().warn_fg_color, t("lead_decisions.store_error"));
        }
        let mut reload = false;
        let mut remove = None;
        let header = egui::CollapsingHeader::new(t("lead_decisions.manage"))
            .id_salt("saved_lead_decisions")
            .show(ui, |ui| {
                reload = ui
                    .button(t("lead_decisions.reload"))
                    .on_hover_text(t("lead_decisions.reload_hint"))
                    .clicked();
                let mut entries: Vec<_> = store.entries().collect();
                entries.sort_unstable_by_key(|e| (std::cmp::Reverse(e.saved_at), &e.id));
                if entries.is_empty() && store.available {
                    ui.weak(t("lead_decisions.empty"));
                }
                egui::ScrollArea::vertical()
                    .id_salt("decision_entries")
                    .max_height(155.0)
                    .show(ui, |ui| {
                        for entry in entries {
                            ui.push_id(&entry.id, |ui| {
                                control_row(ui, |ui| {
                                    let date =
                                        chrono::DateTime::from_timestamp_millis(entry.saved_at)
                                            .map(|date| {
                                                date.format("%Y-%m-%d %H:%M UTC").to_string()
                                            })
                                            .unwrap_or_default();
                                    let label = t(if entry.verdict == Verdict::Neither {
                                        "lead_compare.neither"
                                    } else {
                                        "lead_decisions.approved"
                                    });
                                    ui.label(format!("{date} / #{} / {label}", &entry.id[..12]));
                                    if ui
                                        .button(t("common.delete"))
                                        .on_hover_text(t("lead_decisions.remove_hint"))
                                        .clicked()
                                    {
                                        remove = Some(entry.id.clone());
                                    }
                                })
                            });
                        }
                    });
            });
        header
            .header_response
            .on_hover_text(t("lead_decisions.manage_hint"));
        let Some(store) = self.store.as_mut() else {
            return;
        };
        if reload {
            store.reload();
            if !self.edited
                && let Some(pair) = &self.pair
            {
                self.choice = store
                    .get(&pair.id)
                    .map(|v| Choice::from_stored(v, pair.reversed));
            }
        }
        if let Some(id) = remove
            && store.remove(&id)
            && self.pair.as_ref().is_some_and(|p| p.id == id)
        {
            self.choice = None;
            self.edited = false;
        }
    }
}

fn card(
    ui: &mut egui::Ui,
    side: &str,
    index: Option<usize>,
    proofs: Option<&[&Hit]>,
    rules: Option<&rules::Program<'_>>,
    rule_only: bool,
    de: bool,
) {
    ui.heading(match index {
        Some(id) => format!("{side} / #{}", id + 1),
        None => side.to_owned(),
    });
    let Some(proofs) = proofs else { return };
    let Some(hit) = proofs.first() else { return };
    let file = if hit.path.as_os_str().is_empty() {
        label(de, "Offener Tab", "Open tab").to_owned()
    } else {
        file_label(&hit.path)
    };
    ui.strong(format!("{file} / {}", hit.table))
        .on_hover_text(hit.path.display().to_string());
    for (name, value) in [
        (label(de, "Name", "Name"), &hit.context.person),
        (label(de, "Firma", "Company"), &hit.context.company),
        (label(de, "Ort", "City"), &hit.context.city),
    ] {
        if let Some((field, value)) = value {
            ui.label(format!("{name}: {}", display_value(value)))
                .on_hover_text(field);
        }
    }
    for proof in proofs {
        ui.separator();
        ui.label(format!("{}: {}", proof.column, display_value(&proof.value)))
            .on_hover_text(&proof.value);
        if !rule_only {
            ui.small(evidence_label(proof, de));
        }
        if let Some(program) = rules
            && proof.rule_mask != 0
        {
            ui.small(program.reason(proof.rule_mask, de));
        }
        if proof.role == super::Role::Id {
            let space = proof
                .namespace
                .as_deref()
                .map(display_value)
                .unwrap_or_else(|| label(de, "nicht bestätigt", "not confirmed").into());
            ui.small(format!("{}: {space}", label(de, "ID-Raum", "ID namespace")));
        }
    }
    for (space, value) in &hit.context.scoped_ids {
        ui.small(format!(
            "{}: {} / {}",
            label(de, "ID-Raum", "ID namespace"),
            display_value(space),
            display_value(value)
        ));
    }
}

#[cfg(test)]
#[path = "compare_tests.rs"]
mod tests;
