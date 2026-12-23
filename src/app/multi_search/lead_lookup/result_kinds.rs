//! Filter the retained evidence without starting a new search or weakening
//! the evidence used to classify ambiguous results.
use eframe::egui::{self, Ui};
use std::collections::BTreeMap;

use super::{Hit, Role, label};

#[derive(Clone, Copy, Default)]
pub(super) struct Filter(Option<Role>);

impl Filter {
    pub(super) fn active(self) -> bool {
        self.0.is_some()
    }

    pub(super) fn matches(self, hit: &Hit) -> bool {
        self.0.is_none_or(|role| role == hit.role)
    }

    pub(super) fn show<'a>(
        &mut self,
        ui: &mut Ui,
        hits: impl IntoIterator<Item = &'a Hit>,
        enabled: bool,
        de: bool,
    ) -> bool {
        let mut counts = BTreeMap::<Role, usize>::new();
        for hit in hits {
            *counts.entry(hit.role).or_default() += 1;
        }
        let before = self.0;
        if enabled && self.0.is_some_and(|role| !counts.contains_key(&role)) {
            self.0 = None;
        }
        if counts.len() < 2 && self.0.is_none() {
            return before != self.0;
        }
        let all = label(de, "Alle Arten", "All kinds");
        let title = label(de, "Trefferart", "Evidence kind");
        let current = self.0.map_or(all, |role| role_title(role, de));
        ui.add_enabled_ui(enabled, |ui| {
            egui::ComboBox::from_id_salt("lead_results_kind")
                .selected_text(format!("{title}: {current}"))
                .show_ui(ui, |ui| {
                    if ui.selectable_value(&mut self.0, None, all).clicked() {
                        ui.close();
                    }
                    for (&role, &count) in &counts {
                        let name = role_title(role, de);
                        if ui.selectable_value(&mut self.0, Some(role), format!("{name} · {count}")).clicked() {
                            ui.close();
                        }
                    }
                })
                .response
                .on_hover_text(label(
                    de,
                    "Filtert angezeigte Belege, ohne die Suche oder ihren Prüfstatus zu ändern.",
                    "Filters visible evidence without changing the search or its review status.",
                ));
        });
        before != self.0
    }
}

fn role_title(role: Role, de: bool) -> &'static str {
    match role {
        Role::Email => label(de, "E-Mails", "Emails"),
        Role::Id => label(de, "IDs", "IDs"),
        Role::Company => label(de, "Firmen", "Companies"),
        Role::Person => label(de, "Personen", "People"),
        Role::City => label(de, "Orte", "Cities"),
        Role::EmailDomain => label(de, "E-Mail-Domains", "Email domains"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{Control, FieldScope, ResultFilter, batch, groups, mapping, origin, presets, review, run_search};
    use std::{path::PathBuf, sync::Arc};
    use egui::accesskit::{Action, ActionRequest, TreeId};

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let a = root.join("leads.duckdb");
        let b = root.join("import.duckdb");
        duckdb::Connection::open(&a).unwrap().execute_batch("
            CREATE TABLE crm(id VARCHAR, company_name VARCHAR);
            INSERT INTO crm VALUES ('Marhta Corp', 'Martha Corp'), ('X2', 'Marhta Corp');"
        ).unwrap();
        duckdb::Connection::open(&b).unwrap().execute_batch("
            CREATE TABLE branches(id VARCHAR, company_name VARCHAR);
            INSERT INTO branches VALUES ('Marhta Corp', 'Fringe GmbH');"
        ).unwrap();
        (dir, a, b)
    }

    #[test]
    fn result_kinds_combine_with_source_without_hiding_conflicts_or_originals() {
        let (_dir, a, b) = fixture();
        let control = Control::default();
        let out = run_search(vec![a.clone(), b.clone()], "Marhta Corp", &control, |_| {}).unwrap();
        assert!(out.finished && out.errors.is_empty());
        assert_eq!(out.hits[0].role, Role::Id);
        let view = groups::View::from_hits(&out.hits);
        let filter = Filter(Some(Role::Company));
        let include = |hit: &Hit| hit.path == a && filter.matches(hit);
        let rows = view.ordered_where(&out.hits, ResultFilter::All, None, presets::Order::Rank, include);
        assert_eq!(rows.iter().map(|(_, proofs)| proofs[0].distance).collect::<Vec<_>>(), [0, 1]);
        assert!(rows.iter().all(|(_, proofs)| proofs.iter().all(|h| include(h))));
        let review_rows = view.ordered_where(&out.hits, ResultFilter::Review, None, presets::Order::Rank, include);
        assert_eq!(review_rows.len(), 1);
        assert!(review_rows[0].0.unscoped_id_collision);
        let hit = review_rows[0].1[0];
        let Some(origin::Anchor::Native { rowid, digest, version }) = hit.origin.clone()
            else { panic!("native bookmark was discarded") };
        let (_, page, row, col) = origin::open_native(a.clone(), hit.table.clone(), hit.column.clone(),
            rowid, digest, version).unwrap();
        assert_eq!(page.get(row, col).unwrap().to_string(), "Martha Corp");
        let report = review::for_single(&out, "Marhta Corp", false, &rows, None, review::Privacy::Full).unwrap();
        let column = report.columns.iter().position(|c| c.name == "column").unwrap();
        let kinds = report.columns.iter().position(|c| c.name == "kind").unwrap();
        let witnesses: Vec<_> = report.rows.iter().filter(|r| r[kinds].to_string() == "witness").collect();
        assert_eq!(witnesses.len(), 2);
        assert!(witnesses.iter().all(|r| r[column].to_string() == "company_name"));

        let request = Arc::new(batch::Request::in_mode("Marhta Corp", batch::Mode::Mixed).unwrap());
        let plan = request.build_fuzzy(None).unwrap();
        let lanes = batch::native_planned(vec![a, b], &batch::ColumnSearch { request: &request, fuzzy: plan.as_ref() },
            &Control::default(), &FieldScope::default(), &mapping::Mappings::default());
        let output = batch::ResultSet { request, lanes };
        let before = review::for_batch(&output, review::Privacy::Redacted).unwrap();
        let status = output.summary(0).status;
        assert_eq!(status, batch::Status::Ambiguous);
        assert!(output.summary(0).suggestions.iter().any(|h| filter.matches(h)));
        assert!(output.summary(0).hits.iter().all(|h| !filter.matches(h)));
        assert_eq!(before.rows, review::for_batch(&output, review::Privacy::Redacted).unwrap().rows);
        assert_eq!(output.summary(0).status, status);
    }

    #[test]
    fn result_kind_picker_is_keyboard_reachable_and_clears_with_retired_evidence() {
        let (_dir, a, b) = fixture();
        let out = run_search(vec![a, b], "Marhta Corp", &Control::default(), |_| {}).unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut filter = Filter::default();
        let draw = |filter: &mut Filter, hits: &[Hit], events| {
            let mut output = ctx.run_ui(egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(740.0, 900.0))),
                events, ..Default::default()
            }, |ui| { filter.show(ui, hits, true, true); });
            output.textures_delta.clear();
            output
        };
        let node = |output: &egui::FullOutput, predicate: &dyn Fn(&egui::accesskit::Node) -> bool| {
            output.platform_output.accesskit_update.as_ref().unwrap().nodes.iter()
                .find_map(|(id, node)| predicate(node).then_some(*id))
        };
        let action = |target_node, action| egui::Event::AccessKitActionRequest(ActionRequest {
            action, target_node, target_tree: TreeId::ROOT, data: None,
        });
        let enter = |pressed| egui::Event::Key {
            key: egui::Key::Enter, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE,
        };
        let first = draw(&mut filter, &out.hits, vec![]);
        let combo = node(&first, &|n| n.role() == egui::accesskit::Role::ComboBox
            && n.value().is_some_and(|v| v.starts_with("Trefferart"))
            && n.supports_action(Action::Focus)).expect("focusable evidence picker");
        let focused = draw(&mut filter, &out.hits, vec![action(combo, Action::Focus)]);
        assert_eq!(focused.platform_output.accesskit_update.as_ref().unwrap().focus, combo);
        draw(&mut filter, &out.hits, vec![enter(true)]);
        let popup = draw(&mut filter, &out.hits, vec![enter(false)]);
        let companies = node(&popup, &|n| n.label().is_some_and(|v| v.starts_with("Firmen"))
            && n.supports_action(Action::Focus))
            .expect("focusable companies in picker");
        let focused_choice = draw(&mut filter, &out.hits, vec![action(companies, Action::Focus)]);
        assert_eq!(focused_choice.platform_output.accesskit_update.as_ref().unwrap().focus, companies);
        draw(&mut filter, &out.hits, vec![enter(true)]);
        draw(&mut filter, &out.hits, vec![enter(false)]);
        assert!(filter.active());
        assert!(out.hits.iter().any(|h| h.role == Role::Company && filter.matches(h)));
        assert!(out.hits.iter().all(|h| h.role != Role::Id || !filter.matches(h)));
        draw(&mut filter, &[], vec![]);
        assert!(!filter.active());
    }
}
