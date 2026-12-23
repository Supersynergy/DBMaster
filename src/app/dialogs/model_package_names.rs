//! Derive input roles from the validated model structure, never from values
//! entered into the exporter or from the active tab's private row data.
use dbmaster::i18n::t;

use super::{
    Calculation, Criterion, Document, Facet, Input, OutputSlot, ParameterKind, Rule, Slot,
};

#[derive(Clone, Debug)]
pub(crate) struct ParameterField {
    pub(crate) slot: Slot,
    pub(crate) kind: ParameterKind,
    stored_name: Option<String>,
    pub(super) suggested: String,
    pub(super) purpose: String,
}

impl ParameterField {
    pub(crate) fn caption(&self) -> String {
        let name = self
            .stored_name
            .clone()
            .unwrap_or_else(|| format!("{} {}", t("model_import.parameter"), self.slot));
        format!("{name} ({}) - {}", self.kind.label(), self.purpose)
    }
}

impl ParameterKind {
    pub(crate) fn label(self) -> String {
        t(match self {
            Self::IdentityOrName => "model_names.id_name",
            Self::Text => "model_names.text",
            Self::Integer => "model_names.integer",
            Self::Boolean => "model_names.boolean",
            Self::SchemaName => "model_names.use_schema",
            Self::TableName => "model_names.use_table",
            Self::ColumnName => "model_names.use_column",
        })
    }
}

fn facet_label(facet: Facet) -> (&'static str, String) {
    match facet {
        Facet::Person => ("person", t("lead_target.person")),
        Facet::Company => ("company", t("lead_target.company")),
        Facet::City => ("city", t("lead_target.location")),
    }
}

fn rule_fields(rule: &Rule, path: &mut Vec<usize>, set: &mut impl FnMut(Slot, String, String)) {
    match rule {
        Rule::Match { facet, parameter } => {
            let path: Vec<_> = path.iter().map(usize::to_string).collect();
            let (_, field) = facet_label(*facet);
            set(
                *parameter,
                format!("lead_rule_{}", path.join("_")),
                t("model_names.use_rule")
                    .replace("{rule}", &path.join("."))
                    .replace("{field}", &field),
            );
        }
        Rule::Group { rules, .. } => {
            for (index, child) in rules.iter().enumerate() {
                path.push(index + 1);
                rule_fields(child, path, set);
                path.pop();
            }
        }
    }
}

impl Document {
    pub(crate) fn parameter_fields(&self) -> Vec<ParameterField> {
        let names = self.parameter_names();
        let mut fields: Vec<_> = self
            .parameters
            .iter()
            .enumerate()
            .map(|(i, &kind)| ParameterField {
                slot: (i + 1) as Slot,
                kind,
                stored_name: names.and_then(|n| n.get(i)).cloned(),
                suggested: format!("parameter_{}", i + 1),
                purpose: t("model_import.parameter"),
            })
            .collect();

        let mut set = |slot: Slot, suggested: String, purpose: String| {
            if let Some(field) = slot
                .checked_sub(1)
                .and_then(|i| fields.get_mut(usize::from(i)))
            {
                field.suggested = suggested;
                field.purpose = purpose;
            }
        };
        for formula in &self.formulas {
            let filter = match &formula.calculation {
                Calculation::Count { filter } | Calculation::Sum { filter, .. } => filter.as_ref(),
                Calculation::Lookup { .. } => None,
            };
            let Some(filter) = filter else { continue };
            let Criterion::Parameter { parameter } = filter.criterion else {
                continue;
            };
            let column = match &filter.column {
                Input::Column { column } => Some(column.name.as_str()),
                Input::Output { formula, output } => formula
                    .checked_sub(1)
                    .and_then(|i| self.formulas.get(usize::from(i)))
                    .map(|source| match output {
                        OutputSlot::Value => source.value_output.name.as_str(),
                        OutputSlot::Status => source.status_output.name.as_str(),
                    }),
            };
            let fallback = t("model_names.use_column");
            let format = t("model_names.use_formula");
            let purpose = expand_formula_caption(
                &format,
                &formula.value_output.name,
                column.unwrap_or(&fallback),
            );
            set(parameter, format!("formula_{}_filter", formula.id), purpose);
        }
        if let Some(search) = &self.search {
            for (slot, suggested, purpose) in [
                (search.lookup, "lead_query", "model_names.use_query"),
                (search.schema, "lead_schema", "model_names.use_schema"),
                (search.table, "lead_table", "model_names.use_table"),
                (search.column, "lead_column", "model_names.use_column"),
            ] {
                if let Some(slot) = slot {
                    set(slot, suggested.into(), t(purpose));
                }
            }
            for detail in &search.details {
                let (name, label) = facet_label(detail.facet);
                set(
                    detail.parameter,
                    format!("lead_{name}"),
                    t("model_names.use_detail").replace("{field}", &label),
                );
            }
            if let Some(rule) = &search.rule {
                rule_fields(rule, &mut vec![1], &mut set);
            }
        }
        fields
    }
}

/// Expand both slots in one pass so a literally named column with braces
/// cannot be mistaken for another placeholder introduced by the model.
fn expand_formula_caption(mut format: &str, formula: &str, column: &str) -> String {
    let mut result = String::new();
    while let Some(open) = format.find('{') {
        result.push_str(&format[..open]);
        format = &format[open..];
        if let Some(rest) = format.strip_prefix("{formula}") {
            result.push_str(formula);
            format = rest;
        } else if let Some(rest) = format.strip_prefix("{column}") {
            result.push_str(column);
            format = rest;
        } else {
            result.push('{');
            format = &format[1..];
        }
    }
    result.push_str(format);
    result
}
