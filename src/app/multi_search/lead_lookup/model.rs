//! Preserve the structure and exact search bucket preferences without needles
//! or file bindings. A parameter slot must be filled again in the destination.

use super::*;
use crate::app::dialogs::model_package as package;
use dbmaster::i18n::t;

impl OctaApp {
    pub(crate) fn lead_model_active(&self) -> bool {
        self.multi_search.lead.enabled
    }

    pub(crate) fn portable_lead_model(
        &mut self,
        out: &mut package::Builder,
    ) -> Result<package::Search> {
        let (sources, alternatives, _) = lead_sources(self);
        let lead = &mut self.multi_search.lead;
        anyhow::ensure!(
            !lead.scope.email_domain,
            "Turn off email-domain search before packaging a search model."
        );
        anyhow::ensure!(
            lead.scope.ranges.is_none(),
            "Turn off the session range list before packaging a search model."
        );
        lead.field_editor.init();
        let (selected, catalogue) = if let Some(scope) = &lead.import_scope {
            let resolved = scope.resolve(&self.tabs, &sources, &alternatives);
            anyhow::ensure!(resolved.ready(), "{}", t("model_package.no_sources"));
            (
                resolved.selected,
                sources.into_iter().chain(alternatives).collect(),
            )
        } else if let Some((_, scope)) = &lead.preset_scope {
            let all = sources.into_iter().chain(alternatives).collect();
            let bindings = presets::Catalogue::new(&self.tabs, &all);
            let resolved = bindings.resolve(scope);
            anyhow::ensure!(resolved.ready(), "{}", t("model_package.no_sources"));
            (resolved.selected, all)
        } else {
            let selected = sources
                .keys()
                .filter(|key| !lead.excluded.contains(*key))
                .cloned()
                .collect();
            (selected, sources)
        };
        anyhow::ensure!(!selected.is_empty(), "{}", t("model_package.no_sources"));
        let shape = &lead.scope;
        let need_lookup = !self.multi_search.query.trim().is_empty() || !shape.criteria.has_input();
        let lookup = need_lookup
            .then(|| out.parameter(package::ParameterKind::IdentityOrName))
            .transpose()?;
        let details = shape
            .criteria
            .values()
            .map(|(kind, _)| {
                Ok::<_, anyhow::Error>(package::Detail {
                    facet: facet(kind),
                    parameter: out.parameter(package::ParameterKind::Text)?,
                })
            })
            .collect::<Result<_>>()?;
        let rule = shape
            .criteria
            .rule
            .as_ref()
            .map(|rule| {
                // Validate the active rule's nesting/arity without exporting its text.
                rule.compile()?;
                portable_rule(rule, out)
            })
            .transpose()?;
        let mut filter_parameter = |raw: &str, kind| {
            (!raw.trim().is_empty())
                .then(|| out.parameter(kind))
                .transpose()
        };
        let schema = filter_parameter(&shape.schema, package::ParameterKind::SchemaName)?;
        let table = filter_parameter(&shape.table, package::ParameterKind::TableName)?;
        let column = filter_parameter(&shape.column, package::ParameterKind::ColumnName)?;
        let mut namespaces = BTreeMap::new();
        let mut roles = Vec::new();
        let mut mappings = Vec::new();
        for key in selected {
            let label = || {
                catalogue
                    .get(&key)
                    .map(|(name, _)| name.clone())
                    .unwrap_or_default()
            };
            let raw = lead.effective_mappings();
            match &key {
                SourceKey::Native(path) => {
                    let source = out.source(package::LiveSource::File(path.clone()), label)?;
                    roles.push(source);
                    let mut native_table = 0u16;
                    for (rules, spaces) in raw.portable_native_tables(path) {
                        let columns = portable_columns(rules, spaces, &mut namespaces, None)?;
                        if columns.is_empty() {
                            continue;
                        }
                        native_table = native_table
                            .checked_add(1)
                            .context(t("model_package.limit"))?;
                        mappings.push(package::Mapping {
                            source,
                            native_table: Some(native_table),
                            columns,
                        });
                    }
                }
                SourceKey::Loaded(id) => {
                    let source = out.source(package::LiveSource::Table(*id), label)?;
                    roles.push(source);
                    let tab = self
                        .tabs
                        .iter()
                        .find(|t| t.id.0 == *id)
                        .context(t("model_package.no_sources"))?;
                    let columns = portable_columns(
                        raw.tab_rules(tab),
                        raw.tab_spaces(tab),
                        &mut namespaces,
                        Some(tab),
                    )?;
                    if !columns.is_empty() {
                        mappings.push(package::Mapping {
                            source,
                            native_table: None,
                            columns,
                        });
                    }
                }
            }
        }
        roles.sort_unstable();
        Ok(package::Search {
            sources: roles,
            lookup,
            target: shape.target.map(facet),
            details,
            rule,
            schema,
            table,
            column,
            mappings,
            order: match lead.order {
                presets::Order::Rank => package::Order::Rank,
                presets::Order::Source => package::Order::Source,
                presets::Order::Company => package::Order::Company,
            },
            results: match lead.filter {
                ResultFilter::All => package::Results::All,
                ResultFilter::Exact => package::Results::Exact,
                ResultFilter::Similar => package::Results::Similar,
                ResultFilter::Review => package::Results::Review,
            },
            id_namespace_count: package::Slot::try_from(namespaces.len())
                .context(t("model_package.limit"))?,
        })
    }
}

fn facet(value: details::Facet) -> package::Facet {
    match value {
        details::Facet::Person => package::Facet::Person,
        details::Facet::Company => package::Facet::Company,
        details::Facet::City => package::Facet::City,
    }
}

fn portable_rule(rule: &rules::Rule, b: &mut package::Builder) -> Result<package::Rule> {
    Ok(match rule {
        rules::Rule::Match { facet: kind, .. } => package::Rule::Match {
            facet: facet(*kind),
            parameter: b.parameter(package::ParameterKind::Text)?,
        },
        rules::Rule::Group {
            op,
            rules: children,
        } => package::Rule::Group {
            logic: match op {
                rules::Logic::All => package::Logic::All,
                rules::Logic::Any => package::Logic::Any,
            },
            rules: children
                .iter()
                .map(|rule| portable_rule(rule, b))
                .collect::<Result<_>>()?,
        },
    })
}

fn portable_columns(
    rules: Option<&mapping::Rules>,
    spaces: Option<&mapping::Spaces>,
    namespaces: &mut BTreeMap<String, package::Slot>,
    tab: Option<&TabState>,
) -> Result<Vec<package::LeadColumn>> {
    let names: BTreeSet<_> = rules
        .iter()
        .flat_map(|m| m.keys())
        .chain(spaces.iter().flat_map(|m| m.keys()))
        .collect();
    names
        .into_iter()
        .map(|name| {
            let field = rules.and_then(|m| m.get(name)).map(|rule| match rule {
                mapping::Rule::Ignore => package::LeadField::Ignore,
                mapping::Rule::Id => package::LeadField::Id,
                mapping::Rule::Email => package::LeadField::Email,
                mapping::Rule::Company => package::LeadField::Company,
                mapping::Rule::Person => package::LeadField::Person,
                mapping::Rule::City => package::LeadField::City,
            });
            let id_namespace = spaces
                .and_then(|m| m.get(name))
                .map(|name| {
                    let next = package::Slot::try_from(namespaces.len().saturating_add(1))
                        .context(t("model_package.limit"))?;
                    Ok::<_, anyhow::Error>(*namespaces.entry(name.clone()).or_insert(next))
                })
                .transpose()?;
            let column =
                match tab.and_then(|tab| tab.table.columns.iter().find(|c| &c.name == name)) {
                    Some(col) => package::Column::typed(name, &col.data_type)?,
                    None => package::Column::hint(name)?,
                };
            Ok(package::LeadColumn {
                column,
                field,
                id_namespace,
            })
        })
        .collect()
}

#[cfg(test)]
impl OctaApp {
    pub(crate) fn setup_portable_search_fixture(&mut self, private: &str) {
        let lead = &mut self.multi_search.lead;
        self.multi_search.query = private.into();
        lead.enabled = true;
        lead.order = presets::Order::Company;
        lead.filter = ResultFilter::Similar;
        lead.field_editor = mapping::Editor::at(None);
        lead.field_editor
            .mappings
            .portable_fixture(self.tabs[0].id.0, private);
        lead.excluded.insert(SourceKey::Loaded(self.tabs[1].id.0));
        lead.scope = FieldScope {
            ranges: None,
            email_domain: false,
            target: None,
            schema: private.into(),
            table: private.into(),
            column: private.into(),
            criteria: details::Criteria {
                person: private.into(),
                company: private.into(),
                city: String::new(),
                rule: Some(rules::Rule::Group {
                    op: rules::Logic::All,
                    rules: vec![
                        rules::Rule::Match {
                            facet: details::Facet::City,
                            term: private.into(),
                        },
                        rules::Rule::Group {
                            op: rules::Logic::Any,
                            rules: vec![
                                rules::Rule::Match {
                                    facet: details::Facet::Person,
                                    term: private.into(),
                                },
                                rules::Rule::Match {
                                    facet: details::Facet::Company,
                                    term: private.into(),
                                },
                            ],
                        },
                    ],
                }),
            },
        };
    }
}

#[cfg(test)]
impl OctaApp {
    pub(crate) fn set_portable_search_target_fixture(&mut self, target: package::Facet) {
        self.multi_search.lead.scope.target = Some(match target {
            package::Facet::Person => details::Facet::Person,
            package::Facet::Company => details::Facet::Company,
            package::Facet::City => details::Facet::City,
        });
    }
}
