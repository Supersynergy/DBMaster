//! Conditional formatting dialog. Edits the active tab's session-scoped list
//! of [`CondRule`]s: each rule colours matching cells or entire rows
//! (`<column> <operator> <value> -> colour`). Rules apply live - the table
//! re-evaluates them every frame (see `dbmaster::data::conditional_format` and the
//! evaluation in `src/ui/table_view/rows.rs`), so there is no Apply step; the
//! dialog just adds / edits / removes entries.

use eframe::egui;
use egui::RichText;

use dbmaster::data::conditional_format::{
    CondOp, CondRule, RowCondition, RuleOutcome, matches_row, row_rule_ready, rule_outcomes,
};
use dbmaster::data::{DataTable, MarkColor};
use dbmaster::i18n::t;
use dbmaster::ui::settings::{DialogSize, dialog_header, remember_dialog_rect, size_dialog_window};
use dbmaster::ui::theme::ThemeColors;

use super::super::state::OctaApp;

#[path = "row_rule_exchange.rs"]
pub(crate) mod row_rule_exchange;

const ROW_PREVIEW_LIMIT: usize = 100;

fn row_preview(rule: &CondRule, table: &DataTable, filtered: &[usize]) -> (usize, usize) {
    let rows = &filtered[..filtered.len().min(ROW_PREVIEW_LIMIT)];
    let matches = rows
        .iter()
        .filter(|&&row| matches_row(rule, table, row))
        .count();
    (matches, rows.len())
}

/// Which rule wins where, over the same rows as the row preview. Shown under
/// every rule so a rule that never colours anything is visible as such.
fn outcome_line(ui: &mut egui::Ui, outcome: RuleOutcome, checked: usize) {
    let text = format!(
        "{}: {}",
        t("dialog.cnf_priority"),
        t("dialog.cnf_outcome")
            .replace("{decides}", &outcome.decides.to_string())
            .replace("{checked}", &checked.to_string())
            .replace("{hidden}", &outcome.hidden.to_string())
    );
    let colour = if outcome.decides == 0 && outcome.hidden > 0 {
        ui.visuals().warn_fg_color
    } else {
        ui.visuals().weak_text_color()
    };
    ui.label(RichText::new(text).small().color(colour));
}

fn row_scope(
    ui: &mut egui::Ui,
    rule: &mut CondRule,
    table: &DataTable,
    filtered: &[usize],
) -> bool {
    let valid_column = rule.column.is_some_and(|c| c < table.col_count());
    // Keep the option reachable to turn off an existing rule with a missing
    // column, but do not let a new row rule silently target the wrong column.
    let hint = t("dialog.cnf_whole_row_hint");
    let response = ui
        .add_enabled(
            rule.whole_row || valid_column,
            egui::Checkbox::new(&mut rule.whole_row, t("dialog.cnf_whole_row")),
        )
        .on_hover_text(&hint)
        .on_disabled_hover_text(hint);
    let add = ui
        .add_enabled(
            rule.whole_row && valid_column,
            egui::Button::new(t("ccol.add_condition")),
        )
        .on_hover_text(t("ccol.add_condition_hint"))
        .on_disabled_hover_text(t("dialog.cnf_whole_row_hint"));
    if add.clicked() {
        rule.additional_conditions.push(RowCondition::default());
    }

    if rule.whole_row && ui.is_rect_visible(response.rect) {
        let preview = if row_rule_ready(rule, table.col_count()) {
            let (matched, checked) = row_preview(rule, table, filtered);
            t("dialog.cnf_row_preview")
                .replace("{matched}", &matched.to_string())
                .replace("{checked}", &checked.to_string())
        } else {
            t("dialog.cnf_incomplete")
        };
        ui.label(
            RichText::new(preview)
                .small()
                .color(ui.visuals().weak_text_color()),
        );
    }
    response.changed() || add.clicked()
}

fn column_picker(
    ui: &mut egui::Ui,
    id: impl egui::AsIdSalt,
    table: &DataTable,
    column: &mut Option<usize>,
    any_enabled: Option<bool>,
) -> bool {
    let before = *column;
    let label = column
        .and_then(|col| table.columns.get(col))
        .map(|info| std::borrow::Cow::Borrowed(info.name.as_str()))
        .unwrap_or_else(|| {
            std::borrow::Cow::Owned(t(if any_enabled == Some(true) && column.is_none() {
                "dialog.cnf_any_column"
            } else {
                "ccol.pick_column"
            }))
        });
    egui::ComboBox::from_id_salt(id)
        .selected_text(label.as_ref())
        .width(150.0)
        .truncate()
        .show_ui(ui, |ui| {
            if let Some(enabled) = any_enabled
                && ui
                    .add_enabled(
                        enabled,
                        egui::Button::selectable(column.is_none(), t("dialog.cnf_any_column")),
                    )
                    .on_disabled_hover_text(t("dialog.cnf_whole_row_hint"))
                    .clicked()
            {
                *column = None;
            }
            for (idx, info) in table.columns.iter().enumerate() {
                ui.selectable_value(column, Some(idx), &info.name);
            }
        })
        .response
        .on_hover_text(label);
    before != *column
}

fn operator_picker(ui: &mut egui::Ui, id: impl egui::AsIdSalt, op: &mut CondOp) -> bool {
    let before = *op;
    egui::ComboBox::from_id_salt(id)
        .selected_text(op.label_t())
        .width(150.0)
        .show_ui(ui, |ui| {
            for &option in CondOp::ALL {
                ui.selectable_value(op, option, option.label_t());
            }
        });
    before != *op
}

fn comparison_value(ui: &mut egui::Ui, op: CondOp, value: &mut String) -> bool {
    ui.add_enabled(
        op.uses_value(),
        egui::TextEdit::singleline(value)
            .desired_width(90.0)
            .hint_text(t("dialog.cnf_value")),
    )
    .changed()
}

fn connector_label(require_all: bool) -> String {
    t(if require_all { "ccol.and" } else { "ccol.or" })
}

/// One predicate below the main rule, sharing its column, operator and value
/// tracks. Keep the connector and remove button beside the criterion even
/// when the right-hand colour and rule buttons have to scroll horizontally.
fn extra_condition_row(
    ui: &mut egui::Ui,
    table: &DataTable,
    rule_idx: usize,
    j: usize,
    require_all: &mut bool,
    condition: &mut RowCondition,
) -> (bool, bool) {
    let before_join = *require_all;
    let mut changed = false;
    let mut remove = false;
    ui.vertical(|ui| {
        ui.set_max_width(165.0);
        if j == 0 {
            egui::ComboBox::from_id_salt(("cf_join", rule_idx))
                .selected_text(connector_label(*require_all))
                .width(75.0)
                .show_ui(ui, |ui| {
                    for all in [true, false] {
                        ui.selectable_value(require_all, all, connector_label(all));
                    }
                })
                .response
                .on_hover_text(t("ccol.combine_hint"));
        } else {
            ui.label(connector_label(*require_all));
        }
        changed |= column_picker(
            ui,
            ("cf_extra_col", rule_idx, j),
            table,
            &mut condition.column,
            None,
        );
        let label = t("ccol.remove_condition_hint");
        let response = ui.small_button("X");
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
        remove = response.on_hover_text(label).clicked();
    });
    changed |= operator_picker(ui, ("cf_extra_op", rule_idx, j), &mut condition.op);
    changed |= comparison_value(ui, condition.op, &mut condition.value);
    ui.label("");
    changed |= ui
        .checkbox(&mut condition.case_sensitive, t("dialog.cnf_case"))
        .changed();
    ui.label("");
    ui.end_row();
    (changed || before_join != *require_all, remove)
}

pub(crate) fn render_conditional_format_dialog(app: &mut OctaApp, ctx: &egui::Context) {
    if !app.tabs[app.active_tab].show_conditional_format {
        return;
    }

    let tab = &mut app.tabs[app.active_tab];
    let rules = &mut tab.conditional_format_rules;
    let exchange = &mut tab.conditional_format_exchange;
    let mut request = None;
    let mut close_requested = false;
    let mut changed = false;
    let mut remove_idx: Option<usize> = None;
    let mut move_up: Option<usize> = None;
    let mut move_down: Option<usize> = None;
    let mut size = tab.conditional_format_size;
    let minimized = size == DialogSize::Minimized;

    let dialog_id = egui::Id::new("octa_conditional_format_dialog");
    let window = egui::Window::new("octa_conditional_format")
        .title_bar(false)
        .collapsible(false);
    let window = size_dialog_window(ctx, dialog_id, size, window, |w| {
        w.resizable(true)
            .default_width(620.0)
            .default_height(400.0)
            .min_width(460.0)
            .min_height(200.0)
    });

    let inner = window.show(ctx, |ui| {
        // Header: title + window controls (minimize / maximize / close).
        if dialog_header(
            ui,
            "cnf_header",
            RichText::new(dbmaster::i18n::t("dialog.cnf_title")),
            &mut size,
        ) {
            close_requested = true;
        }

        if minimized {
            return;
        }

        // Footer: Add rule / Clear all / Close.
        egui::Panel::bottom("cnf_footer")
            .frame(egui::Frame::default().inner_margin(egui::Margin::symmetric(0, 8)))
            .show(ui, |ui| {
                dbmaster::ui::control_row::control_line(ui, |ui| {
                    if ui.button(dbmaster::i18n::t("dialog.cnf_add_rule")).clicked() {
                        rules.push(CondRule::new());
                        changed = true;
                    }
                    if !rules.is_empty()
                        && ui.button(dbmaster::i18n::t("dialog.cnf_clear_all")).clicked()
                    {
                        rules.clear();
                        changed = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(dbmaster::i18n::t("common.close")).clicked() {
                            close_requested = true;
                        }
                    });
                });
            });

        // Body: rule list (scrolls), in the central area.
        egui::CentralPanel::default().show(ui, |ui| {
            ui.label(
                RichText::new(dbmaster::i18n::t("dialog.cnf_desc"))
                    .size(10.0)
                    .color(ui.visuals().weak_text_color()),
            );
            ui.label(
                RichText::new(dbmaster::i18n::t("dialog.cnf_order_hint"))
                    .size(10.0)
                    .color(ui.visuals().weak_text_color()),
            );
            ui.add_space(6.0);
            request = exchange.toolbar(ui, rules);
            if let Some(action) = exchange.show_preview(ui, &tab.table, &tab.filtered_rows) {
                request = Some(action);
            }
            ui.separator();
            let rule_count = rules.len();
            let preview_rows = &tab.filtered_rows[..tab.filtered_rows.len().min(ROW_PREVIEW_LIMIT)];
            let outcomes = rule_outcomes(rules, &tab.table, preview_rows);
            egui::ScrollArea::both()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // A grid, not one `horizontal` per rule: `ComboBox::width`
                    // is a desired width, not a cap, so a long column name
                    // widens its button and shifts everything after it right
                    // on that row alone. A grid sizes each column to the
                    // widest row, so the pickers line up. Same fix as the
                    // Data validation dialog, which has the same shape.
                    egui::Grid::new("cond_format_rules")
                        .num_columns(6)
                        .spacing([8.0, 6.0])
                        .show(ui, |ui| {
                            dbmaster::ui::control_row::pin_control_height(ui);
                            for (i, rule) in rules.iter_mut().enumerate() {
                                {
                                    ui.vertical(|ui| {
                                        ui.set_max_width(165.0);
                                        changed |= column_picker(
                                            ui,
                                            ("cf_col", i),
                                            &tab.table,
                                            &mut rule.column,
                                            Some(!rule.whole_row),
                                        );
                                        changed |=
                                            row_scope(ui, rule, &tab.table, &tab.filtered_rows);
                                        if let Some(&outcome) = outcomes.get(i) {
                                            outcome_line(ui, outcome, preview_rows.len());
                                        }
                                    });
                                    changed |= operator_picker(ui, ("cf_op", i), &mut rule.op);
                                    changed |= comparison_value(ui, rule.op, &mut rule.value);

                                    // Colour picker, each entry tinted with its swatch.
                                    egui::ComboBox::from_id_salt(("cf_color", i))
                                        .selected_text(
                                            RichText::new(rule.color.label_t())
                                                .color(ThemeColors::mark_swatch(rule.color)),
                                        )
                                        .width(90.0)
                                        .show_ui(ui, |ui| {
                                            for &mc in MarkColor::ALL {
                                                let label = RichText::new(mc.label_t())
                                                    .color(ThemeColors::mark_swatch(mc));
                                                if ui
                                                    .selectable_label(rule.color == mc, label)
                                                    .clicked()
                                                {
                                                    rule.color = mc;
                                                    changed = true;
                                                }
                                            }
                                        });

                                    changed |= ui
                                        .checkbox(&mut rule.case_sensitive, t("dialog.cnf_case"))
                                        .changed();

                                    // Reorder and remove share one cell, so the three
                                    // buttons stay together at the end of every row.
                                    dbmaster::ui::control_row::control_line(ui, |ui| {
                                        // Rules are first-match-wins, so order is the
                                        // if / else-if chain the user builds.
                                        // All three at the standard interact
                                        // height, so they match the combo
                                        // boxes beside them instead of
                                        // floating short in the row.
                                        let btn = [24.0, ui.spacing().interact_size.y];
                                        if ui
                                            .add_enabled_ui(i > 0, |ui| {
                                                ui.add_sized(btn, egui::Button::new("^"))
                                            })
                                            .inner
                                            .on_hover_text(dbmaster::i18n::t("dialog.cnf_move_up"))
                                            .clicked()
                                        {
                                            move_up = Some(i);
                                        }
                                        if ui
                                            .add_enabled_ui(i + 1 < rule_count, |ui| {
                                                ui.add_sized(btn, egui::Button::new("v"))
                                            })
                                            .inner
                                            .on_hover_text(dbmaster::i18n::t("dialog.cnf_move_down"))
                                            .clicked()
                                        {
                                            move_down = Some(i);
                                        }
                                        if ui
                                            .add_sized(btn, egui::Button::new("X"))
                                            .on_hover_text(dbmaster::i18n::t("dialog.cnf_remove"))
                                            .clicked()
                                        {
                                            remove_idx = Some(i);
                                        }
                                    });
                                    ui.end_row();
                                }
                                if rule.whole_row {
                                    let mut remove = None;
                                    for (j, condition) in
                                        rule.additional_conditions.iter_mut().enumerate()
                                    {
                                        let (updated, remove_this) = extra_condition_row(
                                            ui,
                                            &tab.table,
                                            i,
                                            j,
                                            &mut rule.require_all,
                                            condition,
                                        );
                                        changed |= updated;
                                        if remove_this {
                                            remove = Some(j);
                                        }
                                    }
                                    if let Some(j) = remove {
                                        rule.additional_conditions.remove(j);
                                        if rule.additional_conditions.is_empty() {
                                            rule.require_all = true;
                                        }
                                        changed = true;
                                    }
                                }
                            }
                        });
                    if rules.is_empty() {
                        ui.label(
                            RichText::new(dbmaster::i18n::t("dialog.cnf_empty"))
                                .size(11.0)
                                .color(ui.visuals().weak_text_color()),
                        );
                    }
                });
        });
    });

    if let Some(inner) = inner.as_ref() {
        remember_dialog_rect(ctx, dialog_id, size, inner.response.rect);
    }
    tab.conditional_format_size = size;

    if let Some(i) = remove_idx
        && i < rules.len()
    {
        rules.remove(i);
        changed = true;
    }
    if let Some(i) = move_up
        && i > 0
        && i < rules.len()
    {
        rules.swap(i, i - 1);
        changed = true;
    }
    if let Some(i) = move_down
        && i + 1 < rules.len()
    {
        rules.swap(i, i + 1);
        changed = true;
    }

    if close_requested {
        *exchange = Default::default();
    } else if let Some(request) = request {
        changed |= exchange.handle(request, &tab.table, rules);
        ctx.request_repaint();
    }
    if changed {
        tab.configured_colours_changed();
        ctx.request_repaint();
    }
    if close_requested {
        tab.show_conditional_format = false;
    }
}

#[cfg(test)]
#[path = "conditional_format_tests.rs"]
mod tests;
