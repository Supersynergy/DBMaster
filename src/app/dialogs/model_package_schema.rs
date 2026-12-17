//! The file format is an allow-list. It contains neither an arbitrary JSON
//! subtree nor any type from the live table, search session or connection.

use std::{collections::BTreeSet, path::Path};

use anyhow::{Result, ensure};
use dbmaster::i18n::t;
use serde::{Deserialize, Serialize};

pub(super) const MAX_BYTES: usize = 512 * 1024;
pub(crate) const MAX_ROLES: usize = 128;
pub(crate) const MAX_FORMULAS: usize = 32;
pub(super) const MAX_PARAMETERS: usize = 128;

pub(crate) type Slot = u16;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Format {
    DbmasterModel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SourceKind {
    Table,
    NativeFile,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ParameterKind {
    IdentityOrName,
    Text,
    Integer,
    Boolean,
    SchemaName,
    TableName,
    ColumnName,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Column {
    pub(crate) name: String,
    pub(crate) data_type: Option<String>,
}

impl Column {
    pub(crate) fn typed(name: &str, data_type: &str) -> Result<Self> {
        Self::make(name, Some(data_type))
    }

    pub(crate) fn hint(name: &str) -> Result<Self> {
        Self::make(name, None)
    }

    fn make(name: &str, data_type: Option<&str>) -> Result<Self> {
        ensure!(
            safe_label(name, 256) && data_type.is_none_or(|ty| safe_label(ty, 128)),
            "{}",
            t("model_package.metadata")
        );
        Ok(Self {
            name: name.into(),
            data_type: data_type.map(str::to_owned),
        })
    }

    fn valid(&self) -> bool {
        safe_label(&self.name, 256)
            && self
                .data_type
                .as_deref()
                .is_none_or(|ty| safe_label(ty, 128))
    }
}

fn safe_label(label: &str, max: usize) -> bool {
    let name = label.trim();
    !name.is_empty()
        && label.len() <= max
        && !label.chars().any(char::is_control)
        && !Path::new(name).is_absolute()
        && !name.starts_with('~')
        && !name.contains('\u{005c}')
        && !name.contains("://")
        && !name.split_whitespace().any(|word| {
            word.split_once('@')
                .is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.'))
        })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum OutputSlot {
    Value,
    Status,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Input {
    Column { column: Column },
    Output { formula: Slot, output: OutputSlot },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Criterion {
    Parameter { parameter: Slot },
    IsNull,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Filter {
    pub(crate) column: Input,
    pub(crate) criterion: Criterion,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Calculation {
    Lookup {
        value: Input,
        leave_ambiguous_blank: bool,
    },
    Count {
        filter: Option<Filter>,
    },
    Sum {
        value: Input,
        filter: Option<Filter>,
        leave_invalid_sums_blank: bool,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Formula {
    pub(crate) id: Slot,
    pub(crate) destination: Slot,
    pub(crate) destination_key: Input,
    pub(crate) reference: Slot,
    pub(crate) reference_key: Input,
    pub(crate) calculation: Calculation,
    pub(crate) value_output: Column,
    pub(crate) status_output: Column,
    pub(crate) abort_missing: bool,
}

impl Formula {
    pub(crate) fn inputs(&self) -> Vec<(Slot, &Input)> {
        let mut inputs = vec![
            (self.destination, &self.destination_key),
            (self.reference, &self.reference_key),
        ];
        let filter = match &self.calculation {
            Calculation::Lookup { value, .. } => {
                inputs.push((self.reference, value));
                None
            }
            Calculation::Count { filter } => filter.as_ref(),
            Calculation::Sum { value, filter, .. } => {
                inputs.push((self.reference, value));
                filter.as_ref()
            }
        };
        if let Some(filter) = filter {
            inputs.push((self.reference, &filter.column));
        }
        inputs
    }

    fn criterion(&self) -> Option<Criterion> {
        match &self.calculation {
            Calculation::Lookup { .. } => None,
            Calculation::Count { filter } | Calculation::Sum { filter, .. } => {
                filter.as_ref().map(|f| f.criterion)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Facet {
    Person,
    Company,
    City,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum LeadField {
    Ignore,
    Id,
    Email,
    Company,
    Person,
    City,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Results {
    All,
    Exact,
    Similar,
    Review,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Order {
    Rank,
    Source,
    Company,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Logic {
    All,
    Any,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Rule {
    Match { facet: Facet, parameter: Slot },
    Group { logic: Logic, rules: Vec<Rule> },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Detail {
    pub(crate) facet: Facet,
    pub(crate) parameter: Slot,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LeadColumn {
    pub(crate) column: Column,
    pub(crate) field: Option<LeadField>,
    pub(crate) id_namespace: Option<Slot>,
}

/// Native file mappings deliberately require a new table binding. No stored
/// schema/table label or physical database is exported as its identity.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Mapping {
    pub(crate) source: Slot,
    pub(crate) native_table: Option<Slot>,
    pub(crate) columns: Vec<LeadColumn>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Search {
    pub(crate) sources: Vec<Slot>,
    pub(crate) lookup: Option<Slot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) target: Option<Facet>,
    pub(crate) details: Vec<Detail>,
    pub(crate) rule: Option<Rule>,
    pub(crate) schema: Option<Slot>,
    pub(crate) table: Option<Slot>,
    pub(crate) column: Option<Slot>,
    pub(crate) results: Results,
    pub(crate) order: Order,
    pub(crate) mappings: Vec<Mapping>,
    pub(crate) id_namespace_count: Slot,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Document {
    format: Format,
    version: u16,
    /// Position + 1 gives the package-local slot. There are no live IDs.
    pub(crate) sources: Vec<SourceKind>,
    pub(crate) parameters: Vec<ParameterKind>,
    pub(crate) search: Option<Search>,
    pub(crate) formulas: Vec<Formula>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_parameter_names"
    )]
    parameter_names: Option<Vec<String>>,
}

// A missing field is valid in V1 only. Explicit null is invalid in either
// version, so do not deserialize a present field as an Option.
fn present_parameter_names<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Vec::<String>::deserialize(deserializer).map(Some)
}

fn valid_parameter_name(name: &str) -> bool {
    let [first, rest @ ..] = name.as_bytes() else {
        return false;
    };
    rest.len() < 40
        && first.is_ascii_lowercase()
        && rest
            .iter()
            .all(|&byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

impl Default for Document {
    fn default() -> Self {
        Self {
            format: Format::DbmasterModel,
            version: 1,
            sources: vec![],
            parameters: vec![],
            search: None,
            formulas: vec![],
            parameter_names: None,
        }
    }
}

fn at<T>(values: &[T], id: Slot) -> Option<&T> {
    id.checked_sub(1).and_then(|i| values.get(usize::from(i)))
}

impl Document {
    /// Names label the same positional typed slots used by both versions.
    pub(crate) fn parameter_names(&self) -> Option<&[String]> {
        self.parameter_names.as_deref()
    }

    pub(super) fn with_parameter_names(mut self, names: Vec<String>) -> Result<Self> {
        self.version = 2;
        self.parameter_names = Some(names);
        self.encode()?;
        Ok(self)
    }

    fn validate(&self) -> Result<()> {
        let invalid = || t("model_package.invalid");
        ensure!(
            self.search.is_some() || !self.formulas.is_empty(),
            "{}",
            invalid()
        );
        ensure!(
            !self.sources.is_empty()
                && self.sources.len() <= MAX_ROLES
                && self.parameters.len() <= MAX_PARAMETERS
                && self.formulas.len() <= MAX_FORMULAS,
            "{}",
            invalid()
        );
        ensure!(
            match (self.version, self.parameter_names()) {
                (1, None) => true,
                (2, Some(names)) => {
                    let mut unique = BTreeSet::new();
                    !names.is_empty()
                        && names.len() == self.parameters.len()
                        && names
                            .iter()
                            .all(|name| valid_parameter_name(name) && unique.insert(name))
                }
                _ => false,
            },
            "{}",
            invalid()
        );
        let mut used_parameters = BTreeSet::new();
        let mut parameter = |id, kinds: &[ParameterKind]| {
            at(&self.parameters, id).is_some_and(|kind| kinds.contains(kind))
                && used_parameters.insert(id)
        };
        let mut used_sources = BTreeSet::new();
        if let Some(search) = &self.search {
            let sources: BTreeSet<_> = search.sources.iter().copied().collect();
            ensure!(
                !sources.is_empty()
                    && sources.len() == search.sources.len()
                    && sources.iter().all(|&id| at(&self.sources, id).is_some())
                    && (search.lookup.is_some()
                        || !search.details.is_empty()
                        || search.rule.is_some()),
                "{}",
                invalid()
            );
            used_sources.extend(sources.iter().copied());
            for (p, k) in [
                (search.lookup, ParameterKind::IdentityOrName),
                (search.schema, ParameterKind::SchemaName),
                (search.table, ParameterKind::TableName),
                (search.column, ParameterKind::ColumnName),
            ] {
                ensure!(p.is_none_or(|id| parameter(id, &[k])), "{}", invalid());
            }
            let mut details = BTreeSet::new();
            for detail in &search.details {
                ensure!(
                    details.insert(detail.facet)
                        && parameter(detail.parameter, &[ParameterKind::Text]),
                    "{}",
                    invalid()
                );
            }
            if let Some(rule) = &search.rule {
                let mut leaves = 0;
                ensure!(
                    valid_rule(rule, &mut parameter, 1, &mut leaves),
                    "{}",
                    invalid()
                );
            }
            let mut mappings = BTreeSet::new();
            let mut namespace_ids = BTreeSet::new();
            for mapping in &search.mappings {
                ensure!(
                    sources.contains(&mapping.source)
                        && !mapping.columns.is_empty()
                        && mappings.insert((mapping.source, mapping.native_table))
                        && match at(&self.sources, mapping.source) {
                            Some(SourceKind::Table) => mapping.native_table.is_none(),
                            Some(SourceKind::NativeFile) =>
                                mapping.native_table.is_some_and(|n| n > 0),
                            None => false,
                        },
                    "{}",
                    invalid()
                );
                let mut columns = BTreeSet::new();
                for col in &mapping.columns {
                    ensure!(
                        columns.insert(&col.column.name)
                            && col.column.valid()
                            && (col.field.is_some() || col.id_namespace.is_some())
                            && col.id_namespace.is_none_or(|id| {
                                namespace_ids.insert(id);
                                id > 0 && id <= search.id_namespace_count
                            }),
                        "{}",
                        invalid()
                    );
                }
            }
            ensure!(
                namespace_ids.len() == usize::from(search.id_namespace_count),
                "{}",
                invalid()
            );
        }

        let mut outputs = BTreeSet::new();
        let mut edges = vec![vec![]; self.formulas.len()];
        for (i, formula) in self.formulas.iter().enumerate() {
            ensure!(
                usize::from(formula.id) == i + 1
                    && formula.destination != formula.reference
                    && at(&self.sources, formula.destination) == Some(&SourceKind::Table)
                    && at(&self.sources, formula.reference) == Some(&SourceKind::Table),
                "{}",
                invalid()
            );
            used_sources.extend([formula.destination, formula.reference]);
            for col in [&formula.value_output, &formula.status_output] {
                ensure!(
                    col.valid()
                        && col.data_type.is_some()
                        && outputs.insert((formula.destination, &col.name)),
                    "{}",
                    invalid()
                );
            }
            if let Some(Criterion::Parameter { parameter: id }) = formula.criterion() {
                ensure!(
                    parameter(
                        id,
                        &[
                            ParameterKind::Text,
                            ParameterKind::Integer,
                            ParameterKind::Boolean
                        ]
                    ),
                    "{}",
                    invalid()
                );
            }
            for (role, input) in formula.inputs() {
                match input {
                    Input::Column { column } => ensure!(
                        column.valid() && column.data_type.is_some(),
                        "{}",
                        invalid()
                    ),
                    Input::Output { formula: id, .. } => {
                        ensure!(
                            at(&self.formulas, *id).is_some_and(|f| f.destination == role),
                            "{}",
                            invalid()
                        );
                        edges[i].push(usize::from(*id) - 1);
                    }
                }
            }
        }
        // A raw input cannot masquerade as another formula's named output.
        for formula in &self.formulas {
            for (role, input) in formula.inputs() {
                if let Input::Column { column } = input {
                    ensure!(!outputs.contains(&(role, &column.name)), "{}", invalid());
                }
            }
        }
        ensure!(
            used_sources.len() == self.sources.len()
                && used_parameters.len() == self.parameters.len()
                && super::acyclic(&edges),
            "{}",
            invalid()
        );
        Ok(())
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self> {
        ensure!(bytes.len() <= MAX_BYTES, "{}", t("model_package.limit"));
        // Do not surface arbitrary input strings from malformed model files.
        let doc: Self = serde_json::from_slice(bytes)
            .map_err(|_| anyhow::anyhow!("{}", t("model_package.invalid")))?;
        doc.validate()?;
        if doc.version == 2 {
            // Derived structs can also deserialize positional arrays, even
            // when nested. V2 accepts the named JSON structure the exporter
            // emits, regardless of whitespace or object field order. V1
            // keeps the legacy decoder and its existing accepted forms.
            let supplied: serde_json::Value = serde_json::from_slice(bytes)
                .map_err(|_| anyhow::anyhow!("{}", t("model_package.invalid")))?;
            ensure!(
                supplied == serde_json::to_value(&doc)?,
                "{}",
                t("model_package.invalid")
            );
        }
        Ok(doc)
    }

    pub(super) fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut result = serde_json::to_vec_pretty(self)?;
        result.push(b'\n');
        ensure!(result.len() <= MAX_BYTES, "{}", t("model_package.limit"));
        Ok(result)
    }
}

fn valid_rule(
    rule: &Rule,
    parameter: &mut impl FnMut(Slot, &[ParameterKind]) -> bool,
    depth: usize,
    leaves: &mut usize,
) -> bool {
    depth <= 4
        && match rule {
            Rule::Match { parameter: id, .. } => {
                *leaves += 1;
                *leaves <= 12 && parameter(*id, &[ParameterKind::Text])
            }
            Rule::Group { rules, .. } => {
                !rules.is_empty()
                    && rules
                        .iter()
                        .all(|rule| valid_rule(rule, parameter, depth + 1, leaves))
            }
        }
}
