//! Named row-colour templates. The file picker only chooses a path. Loading
//! prepares a preview for this tab; only Apply changes the live rules.

use std::path::Path;

use eframe::egui;
use dbmaster::data::DataTable;
use dbmaster::data::conditional_format::CondRule;
use dbmaster::i18n::t;
use dbmaster::ui::control_row::control_row;
use dbmaster::ui::settings::draw_result_message;
use dbmaster::ui::theme::ThemeColors;

use crate::cli::workbook::marks::{
    compile_row_rules, encode_row_rules, read_rule_file, write_new_rule_file,
};

use super::row_preview;

#[derive(Default)]
pub(crate) struct Exchange {
    pending: Option<Preview>,
    message: Option<(bool, String)>,
    restore_load_focus: bool,
}

struct Preview {
    rules: Vec<CondRule>,
    columns: Vec<String>,
    label: String,
    focus_apply: bool,
}

impl Preview {
    fn matches_schema(&self, table: &DataTable) -> bool {
        self.columns
            .iter()
            .map(String::as_str)
            .eq(table.columns.iter().map(|c| c.name.as_str()))
    }
}

pub(super) enum Request {
    Load,
    Save,
    Apply,
    Cancel,
}

impl Exchange {
    pub(super) fn toolbar(&mut self, ui: &mut egui::Ui, rules: &[CondRule]) -> Option<Request> {
        let mut request = None;
        control_row(ui, |ui| {
            let load = ui
                .button(t("dialog.cnf_load_rows"))
                .on_hover_text(t("dialog.cnf_load_rows_hint"));
            if self.restore_load_focus && load.enabled() {
                load.request_focus();
                self.restore_load_focus = false;
            }
            if load.clicked() {
                request = Some(Request::Load);
            }
            let can_save = rules.iter().any(|rule| rule.whole_row);
            if ui
                .add_enabled(can_save, egui::Button::new(t("dialog.cnf_save_rows")))
                .on_hover_text(t("dialog.cnf_save_rows_hint"))
                .on_disabled_hover_text(t("dialog.cnf_no_rows_hint"))
                .clicked()
            {
                request = Some(Request::Save);
            }
        });
        request
    }

    pub(super) fn show_preview(
        &mut self,
        ui: &mut egui::Ui,
        table: &DataTable,
        filtered: &[usize],
    ) -> Option<Request> {
        // An index from a prior schema could target a different column after
        // a rename, refresh or reorder. Do not even show stale samples.
        if self
            .pending
            .as_ref()
            .is_some_and(|preview| !preview.matches_schema(table))
        {
            self.invalidate_preview();
            ui.ctx().request_repaint();
        }
        if let Some((ok, msg)) = &self.message {
            draw_result_message(ui, *ok, msg);
        }
        let preview = self.pending.as_mut()?;
        let mut action = None;
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.label(
                egui::RichText::new(format!("{} ({})", preview.label, preview.rules.len()))
                    .strong(),
            );
            let height = ui.spacing().interact_size.y;
            egui::ScrollArea::vertical()
                .id_salt("cnf_row_template_preview")
                .max_height(3.0 * height)
                .auto_shrink([false, true])
                .show_rows(ui, height, preview.rules.len(), |ui, range| {
                    for i in range {
                        let rule = &preview.rules[i];
                        let (matched, checked) = row_preview(rule, table, filtered);
                        let summary = t("dialog.cnf_row_preview")
                            .replace("{matched}", &matched.to_string())
                            .replace("{checked}", &checked.to_string());
                        let column = rule
                            .column
                            .and_then(|c| table.columns.get(c))
                            .map_or("", |c| c.name.as_str());
                        let title =
                            format!("{}. {}: {summary} {column}", i + 1, rule.color.label_t());
                        control_row(ui, |ui| {
                            let (rect, _) = ui
                                .allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                            ui.painter().rect_filled(
                                rect,
                                3.0,
                                ThemeColors::mark_swatch(rule.color),
                            );
                            ui.add(egui::Label::new(&title).truncate())
                                .on_hover_text(title);
                        });
                    }
                });
            control_row(ui, |ui| {
                let apply = ui
                    .button(t("dialog.cnf_add_rows"))
                    .on_hover_text(t("dialog.cnf_add_rows_hint"));
                if preview.focus_apply && apply.enabled() {
                    apply.request_focus();
                    preview.focus_apply = false;
                }
                if apply.clicked() {
                    action = Some(Request::Apply);
                }
                if ui
                    .button(t("common.cancel"))
                    .on_hover_text(t("retype.cancel_hint"))
                    .clicked()
                {
                    action = Some(Request::Cancel);
                }
            });
        });
        action
    }

    pub(super) fn stage(&mut self, path: &Path, table: &DataTable) {
        self.pending = None;
        self.message = None;
        match read_rule_file(path).and_then(|named| compile_row_rules(table, &named)) {
            Ok(rules) => {
                self.pending = Some(Preview {
                    rules,
                    columns: table.columns.iter().map(|c| c.name.clone()).collect(),
                    label: path
                        .file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy()
                        .into_owned(),
                    focus_apply: true,
                });
            }
            Err(error) => self.message = Some((false, format!("{error:#}"))),
        }
    }

    fn invalidate_preview(&mut self) {
        self.pending = None;
        self.restore_load_focus = true;
        self.message = Some((false, t("dialog.cnf_reload_rows")));
    }

    fn apply(&mut self, table: &DataTable, rules: &mut Vec<CondRule>) -> bool {
        let Some(preview) = self.pending.take() else {
            return false;
        };
        if !preview.matches_schema(table) {
            self.invalidate_preview();
            return false;
        }
        let added = preview.rules.len();
        rules.extend(preview.rules);
        self.restore_load_focus = true;
        self.message = Some((true, t("rules.loaded").replace("{n}", &added.to_string())));
        true
    }

    pub(super) fn handle(
        &mut self,
        request: Request,
        table: &DataTable,
        rules: &mut Vec<CondRule>,
    ) -> bool {
        match request {
            Request::Apply => return self.apply(table, rules),
            Request::Cancel => {
                *self = Self {
                    restore_load_focus: true,
                    ..Self::default()
                };
            }
            Request::Load => {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("JSON", &["json"])
                    .pick_file()
                {
                    self.stage(&path, table);
                }
            }
            Request::Save => match encode_row_rules(table, rules) {
                Ok(bytes) => {
                    if let Some(mut path) = rfd::FileDialog::new()
                        .add_filter("JSON", &["json"])
                        .set_file_name("row-colours.json")
                        .save_file()
                    {
                        if path.extension().is_none() {
                            path.set_extension("json");
                        }
                        self.message = Some(match write_new_rule_file(&path, &bytes) {
                            Ok(()) => (
                                true,
                                t("rules.saved").replace("{path}", &path.display().to_string()),
                            ),
                            Err(error) => (false, format!("{error:#}")),
                        });
                    }
                }
                Err(error) => self.message = Some((false, format!("{error:#}"))),
            },
        }
        false
    }
}
