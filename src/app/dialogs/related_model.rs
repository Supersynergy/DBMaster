//! Translate live recipes through proven physical columns to portable roles.

use super::*;
use crate::app::dialogs::model_package as model;

impl OctaApp {
    pub(crate) fn portable_related_model(
        &self,
        out: &mut model::Builder,
    ) -> Result<Vec<model::Formula>> {
        let count = self
            .tabs
            .iter()
            .map(|tab| tab.related_recipes.len())
            .sum::<usize>();
        ensure!(count > 0, "{}", t("model_package.no_formulas"));
        ensure!(count <= model::MAX_FORMULAS, "{}", t("model_package.limit"));
        let de = dbmaster::i18n::current_language() == "de";
        let mut bindings = Vec::with_capacity(count);
        let mut ids = std::collections::BTreeMap::new();
        for tab in &self.tabs {
            for recipe in &tab.related_recipes {
                let bound = Draft::bind_tracked(self, tab, &recipe.spec.name, de)?;
                ensure!(
                    recipe
                        .lineage
                        .confirms_columns(bound.fields, bound.source, bound.reference),
                    "{}",
                    t("formula_deps.changed_identity")
                );
                let id = (bindings.len() + 1) as model::Slot;
                ensure!(
                    ids.insert(recipe.lineage.id, id).is_none(),
                    "{}",
                    t("model_package.invalid")
                );
                bindings.push(bound);
            }
        }
        let mut owners = std::collections::HashMap::new();
        let mut input = |tab: &TabState, column: usize| -> Result<model::Input> {
            match *owners
                .entry((tab.id.0, column))
                .or_insert_with(|| lineage::dependency_owner(tab, column))
            {
                lineage::Mark::Raw => Ok(model::Input::Column {
                    column: portable_column(tab, column)?,
                }),
                lineage::Mark::Formula { id, .. } => {
                    let formula = *ids.get(&id).context(t("model_package.invalid"))?;
                    let producer = &bindings[usize::from(formula) - 1];
                    ensure!(
                        producer.source.id == tab.id,
                        "{}",
                        t("model_package.invalid")
                    );
                    let output = if column == producer.output[0] {
                        model::OutputSlot::Value
                    } else if column == producer.output[1] {
                        model::OutputSlot::Status
                    } else {
                        bail!("{}", t("model_package.invalid"));
                    };
                    Ok(model::Input::Output { formula, output })
                }
                lineage::Mark::Unproven => bail!("{}", t("formula_deps.changed_identity")),
            }
        };
        bindings
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let destination = out.source(model::LiveSource::Table(b.source.id.0), || {
                    caption(b.source)
                })?;
                let reference = out.source(model::LiveSource::Table(b.reference.id.0), || {
                    caption(b.reference)
                })?;
                let [_, reference_key, ..] = lineage::field_columns(b.fields);
                let destination_key = input(b.source, b.fields.source_key())?;
                let reference_key = input(
                    b.reference,
                    reference_key.context(t("model_package.invalid"))?,
                )?;
                let choice = &b.recipe.spec.choice;
                let calculation = match b.fields {
                    ResolvedFields::Lookup(f) => model::Calculation::Lookup {
                        value: input(b.reference, f.reference_value)?,
                        leave_ambiguous_blank: choice.leave_ambiguous_blank,
                    },
                    ResolvedFields::Aggregate(f) => {
                        ensure!(
                            f.program.is_none(),
                            "{}: {}",
                            b.recipe.spec.name,
                            label(de,
                                "Verschachtelte Filtergruppen sind im Modellpaket nicht enthalten. Die Formel bleibt in dieser Sitzung nutzbar.",
                                "Model packages cannot store nested filter groups. The formula remains available in this session.")
                        );
                        let filter = f
                            .criterion
                            .map(|(column, criterion)| {
                                use aggregate::Criterion::*;
                                let criterion = match criterion {
                                    Text(_) => model::Criterion::Parameter {
                                        parameter: out.parameter(model::ParameterKind::Text)?,
                                    },
                                    Integer(_) => model::Criterion::Parameter {
                                        parameter: out.parameter(model::ParameterKind::Integer)?,
                                    },
                                    Boolean(_) => model::Criterion::Parameter {
                                        parameter: out.parameter(model::ParameterKind::Boolean)?,
                                    },
                                    Null => model::Criterion::IsNull,
                                    TextContains(_) | IntegerCompare(..) | DecimalCompare(_) | DateCompare(..) | ClockCompare(..) | TimestampCompare(..) => anyhow::bail!(
                                        "{}",
                                        label(de, "Das Modellpaket unterstützt diesen Vergleich nicht.",
                                            "The model package does not support this comparison.")
                                    ),
                                };
                                Ok::<_, anyhow::Error>(model::Filter {
                                    column: input(b.reference, column)?,
                                    criterion,
                                })
                            })
                            .transpose()?;
                        match f.value {
                            Some(value) => model::Calculation::Sum {
                                value: input(b.reference, value)?,
                                filter,
                                leave_invalid_sums_blank: choice.leave_invalid_sums_blank,
                            },
                            None => model::Calculation::Count { filter },
                        }
                    }
                };
                Ok(model::Formula {
                    id: (i + 1) as model::Slot,
                    destination,
                    destination_key,
                    reference,
                    reference_key,
                    calculation,
                    value_output: portable_column(b.source, b.output[0])?,
                    status_output: portable_column(b.source, b.output[1])?,
                    abort_missing: choice.abort_missing,
                })
            })
            .collect()
    }
}

fn portable_column(tab: &TabState, index: usize) -> Result<model::Column> {
    let col = tab
        .table
        .columns
        .get(index)
        .context(t("model_package.invalid"))?;
    model::Column::typed(&col.name, &col.data_type)
}

#[cfg(test)]
impl OctaApp {
    pub(crate) fn setup_portable_formula_fixture(&mut self, secret: &str) {
        self.setup_portable_filter_fixture(FilterKind::Text, secret);
    }

    pub(crate) fn setup_portable_boolean_fixture(&mut self) {
        self.tabs[2].table.columns[1].data_type = "Boolean".into();
        self.tabs[2].table.rows[0][1] = CellValue::Bool(true);
        self.tabs[2].table.rows[1][1] = CellValue::Bool(false);
        self.setup_portable_filter_fixture(FilterKind::True, "");
    }

    fn setup_portable_filter_fixture(&mut self, kind: FilterKind, term: &str) {
        self.active_tab = 1;
        self.tabs[1].new_col_name = "filtered_count".into();
        let mut count = Draft {
            enabled: true,
            choice: Choice {
                source_key: Some("key".into()),
                reference: Some(self.tabs[2].id.0),
                reference_key: Some("key".into()),
                operation: Operation::Count,
                filter: super::Filter {
                    enabled: true,
                    column: Some("tag".into()),
                    kind,
                    term: term.into(),
                },
                ..Default::default()
            },
            ..Default::default()
        };
        count.check(self, false).unwrap();
        count.apply(self, false).unwrap();
        cases::capture_current_for_test(self, "filtered_count", "private-case-label", 0).unwrap();
        self.active_tab = 0;
        self.tabs[0].new_col_name = "downstream".into();
        let mut lookup = Draft {
            enabled: true,
            choice: Choice {
                source_key: Some("key".into()),
                reference: Some(self.tabs[1].id.0),
                reference_key: Some("key".into()),
                reference_value: Some("filtered_count_status".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        lookup.check(self, false).unwrap();
        lookup.apply(self, false).unwrap();
    }
}
