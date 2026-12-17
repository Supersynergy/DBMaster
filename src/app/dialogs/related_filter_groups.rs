//! Session-only grouped reference predicates for relationship formulas.

use super::{Filter, FilterKind, aggregate, control_row, label, t};
use anyhow::{Result, ensure};
use eframe::egui;
use dbmaster::data::DataTable;

pub(super) type FilterBindings = [Option<usize>; aggregate::FILTER_LEAVES];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Rule {
    Condition(Filter),
    Group {
        logic: aggregate::Logic,
        children: Vec<Self>,
    },
}

impl Rule {
    pub(super) fn from_simple(filter: &Filter) -> Self {
        Self::Group {
            logic: aggregate::Logic::All,
            children: vec![Self::Condition(if filter.enabled {
                filter.clone()
            } else {
                Filter::default()
            })],
        }
    }

    pub(super) fn compile<'a>(
        &'a self,
        reference: &DataTable,
        followed: FilterBindings,
        de: bool,
    ) -> Result<aggregate::Program<'a>> {
        let mut plan = aggregate::Program::default();
        let mut next = 0;
        self.compile_node(reference, &followed, &mut next, 1, &mut plan, de)?;
        Ok(plan)
    }

    fn compile_node<'a>(
        &'a self,
        reference: &DataTable,
        followed: &FilterBindings,
        next: &mut usize,
        depth: usize,
        plan: &mut aggregate::Program<'a>,
        de: bool,
    ) -> Result<()> {
        ensure!(
            depth <= aggregate::FILTER_DEPTH,
            "{}",
            label(
                de,
                "Höchstens vier Filterebenen sind möglich.",
                "Use at most four filter levels."
            )
        );
        match self {
            Self::Condition(filter) => {
                ensure!(
                    *next < aggregate::FILTER_LEAVES,
                    "{}",
                    label(
                        de,
                        "Höchstens sechs Bedingungen sind möglich.",
                        "Use at most six conditions."
                    )
                );
                let bound = filter.bind_condition(reference, followed[*next], de)?;
                *next += 1;
                plan.condition(bound)?;
            }
            Self::Group { logic, children } => {
                ensure!(
                    !children.is_empty(),
                    "{}",
                    label(
                        de,
                        "Jede Gruppe braucht eine Bedingung.",
                        "Each group needs a condition."
                    )
                );
                for child in children {
                    child.compile_node(reference, followed, next, depth + 1, plan, de)?;
                }
                plan.group(*logic, children.len())?;
            }
        }
        Ok(())
    }

    pub(super) fn names(&self) -> [Option<&str>; aggregate::FILTER_LEAVES] {
        let mut names = [None; aggregate::FILTER_LEAVES];
        let mut next = 0;
        self.visit(&mut |filter| {
            if let Some(slot) = names.get_mut(next) {
                *slot = filter.column.as_deref();
                next += 1;
            }
        });
        names
    }

    pub(super) fn set_names(&mut self, names: [Option<&str>; aggregate::FILTER_LEAVES]) {
        let mut names = names.into_iter();
        self.visit_mut(&mut |filter| {
            filter.column = names.next().flatten().map(str::to_owned);
        });
    }

    pub(super) fn clear_columns(&mut self) {
        self.visit_mut(&mut |filter| filter.column = None);
    }

    fn visit<'a>(&'a self, callback: &mut impl FnMut(&'a Filter)) {
        match self {
            Self::Condition(filter) => callback(filter),
            Self::Group { children, .. } => {
                for child in children {
                    child.visit(callback);
                }
            }
        }
    }

    fn visit_mut(&mut self, callback: &mut impl FnMut(&mut Filter)) {
        match self {
            Self::Condition(filter) => callback(filter),
            Self::Group { children, .. } => {
                for child in children {
                    child.visit_mut(callback);
                }
            }
        }
    }

    pub(super) fn summary(&self, de: bool) -> String {
        self.summary_at(de, &mut 0)
    }

    fn summary_at(&self, de: bool, number: &mut usize) -> String {
        match self {
            Self::Condition(filter) => {
                *number += 1;
                let field = filter.column.as_deref().unwrap_or("?");
                let value = match filter.kind {
                    FilterKind::Text | FilterKind::TextContains => {
                        let head: String = filter.term.chars().take(64).collect();
                        let ending = if head.len() < filter.term.len() {
                            "..."
                        } else {
                            ""
                        };
                        format!("{head:?}{ending}")
                    }
                    FilterKind::Integer
                    | FilterKind::IntegerCompare(_)
                    | FilterKind::DecimalCompare(_)
                    | FilterKind::DateCompare(_)
                    | FilterKind::ClockCompare(_)
                    | FilterKind::TimestampCompare(_) => {
                        filter.term.trim().chars().take(64).collect()
                    }
                    _ => filter.kind.title(de).into_owned(),
                };
                let operator = match filter.kind {
                    FilterKind::TextContains => t("cond_op.contains").into(),
                    FilterKind::IntegerCompare(order)
                    | FilterKind::DecimalCompare(order)
                    | FilterKind::DateCompare(order)
                    | FilterKind::ClockCompare(order)
                    | FilterKind::TimestampCompare(order) => {
                        std::borrow::Cow::Borrowed(order.symbol())
                    }
                    _ => "=".into(),
                };
                format!("#{} {field} {operator} {value}", *number)
            }
            Self::Group { logic, children } => {
                let separator = match logic {
                    aggregate::Logic::All => label(de, " UND ", " AND "),
                    aggregate::Logic::Any => label(de, " ODER ", " OR "),
                };
                let parts: Vec<_> = children
                    .iter()
                    .map(|child| child.summary_at(de, number))
                    .collect();
                format!("({})", parts.join(separator))
            }
        }
    }

    pub(super) fn render(&mut self, table: &DataTable, ui: &mut egui::Ui, de: bool) {
        let mut terms = 0;
        self.visit(&mut |_| terms += 1);
        self.render_node(table, ui, de, 1, &mut terms, &mut 0);
    }

    fn render_node(
        &mut self,
        table: &DataTable,
        ui: &mut egui::Ui,
        de: bool,
        depth: usize,
        terms: &mut usize,
        number: &mut usize,
    ) {
        match self {
            Self::Condition(filter) => filter.render_condition(table, ui, de, true),
            Self::Group { logic, children } => {
                ui.group(|ui| {
                    let all = label(de, "Alle Bedingung(en) (UND)", "All conditions (AND)");
                    let any = label(de, "Mindestens eine Bedingung (ODER)", "Any condition (OR)");
                    control_row(ui, |ui| {
                        egui::ComboBox::from_id_salt("formula_rule_logic")
                            .selected_text(if *logic == aggregate::Logic::All {
                                all
                            } else {
                                any
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(logic, aggregate::Logic::All, all);
                                ui.selectable_value(logic, aggregate::Logic::Any, any);
                            })
                            .response
                            .on_hover_text(label(
                                de,
                                "Legt fest, wie die Bedingungen in dieser Gruppe zusammenwirken.",
                                "Controls how the conditions in this group combine.",
                            ));
                    });
                    let mut remove = None;
                    let allow_remove = children.len() > 1;
                    for (i, child) in children.iter_mut().enumerate() {
                        ui.push_id(i, |ui| {
                            control_row(ui, |ui| {
                                match child {
                                    Self::Condition(_) => {
                                        *number += 1;
                                        ui.weak(format!("#{}", *number));
                                    }
                                    Self::Group { .. } => {
                                        ui.weak(label(de, "Untergruppe", "Subgroup"));
                                    }
                                }
                                if ui
                                    .add_enabled(
                                        allow_remove,
                                        egui::Button::new(label(de, "Entfernen", "Remove")),
                                    )
                                    .on_disabled_hover_text(label(
                                        de,
                                        "Jede Gruppe braucht eine Bedingung.",
                                        "Each group needs a condition.",
                                    ))
                                    .on_hover_text(label(
                                        de,
                                        "Entfernt nur diese Bedingung oder Untergruppe.",
                                        "Removes just this condition or subgroup.",
                                    ))
                                    .clicked()
                                {
                                    remove = Some(i);
                                }
                            });
                            child.render_node(table, ui, de, depth + 1, terms, number);
                        });
                    }
                    if let Some(index) = remove {
                        let mut removed = 0;
                        children[index].visit(&mut |_| removed += 1);
                        children.remove(index);
                        *terms -= removed;
                    }
                    let may_add =
                        *terms < aggregate::FILTER_LEAVES && depth < aggregate::FILTER_DEPTH;
                    control_row(ui, |ui| {
                        if ui
                            .add_enabled(
                                may_add,
                                egui::Button::new(label(
                                    de,
                                    "Bedingung hinzufügen",
                                    "Add condition",
                                )),
                            )
                            .on_hover_text(label(
                                de,
                                "Fügt einen typisierten Vergleich hinzu.",
                                "Adds a typed comparison.",
                            ))
                            .on_disabled_hover_text(label(
                                de,
                                "Grenze: sechs Bedingungen, vier Ebenen.",
                                "Limit: six conditions, four levels.",
                            ))
                            .clicked()
                        {
                            children.push(Self::Condition(Filter::default()));
                            *terms += 1;
                        }
                        if ui
                            .add_enabled(
                                may_add
                                    && *terms < aggregate::FILTER_LEAVES
                                    && depth + 1 < aggregate::FILTER_DEPTH,
                                egui::Button::new(label(
                                    de,
                                    "Untergruppe hinzufügen",
                                    "Add subgroup",
                                )),
                            )
                            .on_hover_text(label(
                                de,
                                "Verknüpft mehrere Bedingungen als einen Block.",
                                "Combines conditions into one subgroup.",
                            ))
                            .on_disabled_hover_text(label(
                                de,
                                "Grenze: sechs Bedingungen, vier Ebenen.",
                                "Limit: six conditions, four levels.",
                            ))
                            .clicked()
                        {
                            children.push(Self::from_simple(&Filter::default()));
                            *terms += 1;
                        }
                    });
                });
            }
        }
    }
}

#[cfg(test)]
#[path = "related_filter_groups_tests.rs"]
mod tests;
