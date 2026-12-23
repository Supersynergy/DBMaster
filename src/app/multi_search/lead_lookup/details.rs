//! Typed row criteria and rule projections. Both readers use this SQL before the
//! existing exact/fuzzy top-N, never as a filter over displayed results.

use duckdb::types::Value;
use dbmaster::sql::quote_ident;

use super::{MAX_QUERY_CHARS, Query, Role, label, normalized, normalized_person, short_name_swaps};

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Criteria {
    pub(super) person: String,
    pub(super) company: String,
    pub(super) city: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) rule: Option<super::rules::Rule>,
}

impl Criteria {
    pub(super) fn values(&self) -> impl Iterator<Item = (Facet, &str)> {
        [
            (Facet::Person, self.person.trim()),
            (Facet::Company, self.company.trim()),
            (Facet::City, self.city.trim()),
        ]
        .into_iter()
        .filter(|(_, s)| !s.is_empty())
    }

    pub(super) fn has_input(&self) -> bool {
        self.values().next().is_some() || self.rule.is_some()
    }

    pub(super) fn panel(
        &mut self,
        ui: &mut eframe::egui::Ui,
        de: bool,
    ) -> eframe::egui::collapsing_header::CollapsingResponse<bool> {
        let title = if self.values().next().is_some() {
            label(de, "Detailsuche (aktiv)", "Detailed search (active)")
        } else {
            label(
                de,
                "Detailsuche: Name, Firma, Ort",
                "Detailed search: name, company, city",
            )
        };
        eframe::egui::CollapsingHeader::new(title)
            .id_salt("lead_details_form")
            .show(ui, |ui| {
                let enter = self.render(ui, de);
                if self.values().next().is_some()
                    && ui
                        .small_button(label(de, "Details zurücksetzen", "Clear details"))
                        .clicked()
                {
                    self.person.clear();
                    self.company.clear();
                    self.city.clear();
                }
                enter
            })
    }

    fn render(&mut self, ui: &mut eframe::egui::Ui, de: bool) -> bool {
        let mut enter = false;
        dbmaster::ui::control_row::control_row(ui, |ui| {
            for (value, facet) in [
                (&mut self.person, Facet::Person),
                (&mut self.company, Facet::Company),
                (&mut self.city, Facet::City),
            ] {
                let input = ui.add(
                    eframe::egui::TextEdit::singleline(value)
                        .hint_text(facet.label(de))
                        .desired_width(140.0)
                        .char_limit(MAX_QUERY_CHARS),
                );
                enter |= input.lost_focus()
                    && ui.input(|events| events.key_pressed(eframe::egui::Key::Enter));
            }
        });
        ui.small(label(
            de,
            "Alle Angaben gelten für dieselbe Zeile. Name und Firma sind tippfehlertolerant; der Ort muss normalisiert gleich sein.",
            "All criteria must match the same row. Name and company allow typos; the city must match after normalization.",
        ));
        enter
    }
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub(super) enum Facet {
    Person,
    Company,
    City,
}

impl Facet {
    pub(super) fn role(self) -> Role {
        match self {
            Self::Person => Role::Person,
            Self::Company => Role::Company,
            Self::City => Role::City,
        }
    }

    pub(super) fn from_role(role: Role) -> Option<Self> {
        match role {
            Role::Person => Some(Self::Person),
            Role::Company => Some(Self::Company),
            Role::City => Some(Self::City),
            _ => None,
        }
    }

    pub(super) fn label(self, de: bool) -> &'static str {
        match self {
            Self::Person => label(de, "Name", "Name"),
            Self::Company => label(de, "Firma", "Company"),
            Self::City => label(de, "Ort", "City"),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct Columns<T> {
    person: Vec<T>,
    company: Vec<T>,
    city: Vec<T>,
}

impl<T> Default for Columns<T> {
    fn default() -> Self {
        Self {
            person: Vec::new(),
            company: Vec::new(),
            city: Vec::new(),
        }
    }
}

impl<T> Columns<T> {
    pub(super) fn push(&mut self, facet: Facet, column: T) {
        match facet {
            Facet::Person => &mut self.person,
            Facet::Company => &mut self.company,
            Facet::City => &mut self.city,
        }
        .push(column);
    }

    pub(super) fn get(&self, facet: Facet) -> &[T] {
        match facet {
            Facet::Person => &self.person,
            Facet::Company => &self.company,
            Facet::City => &self.city,
        }
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &T> {
        self.person.iter().chain(&self.company).chain(&self.city)
    }

    pub(super) fn missing(&self, query: &Query<'_>) -> Vec<Facet> {
        let mut missing: Vec<_> = query
            .check_facets
            .iter()
            .copied()
            .chain(query.primary)
            .chain(query.target)
            .filter(|facet| self.get(*facet).is_empty())
            .collect();
        missing.sort_unstable();
        missing.dedup();
        missing
    }

    /// For rule-only result cards, choose one contributing mapped column
    /// before the cap. Earlier columns that do not witness a satisfied branch
    /// cannot steal the row. The positions are one-based for DuckDB lists.
    pub(super) fn earlier(
        &self,
        query: &Query<'_>,
        precedes: impl Fn(&T) -> bool,
    ) -> Vec<Vec<usize>> {
        if !query.rules_only {
            return Vec::new();
        }
        query
            .check_facets
            .iter()
            .map(|facet| {
                self.get(*facet)
                    .iter()
                    .enumerate()
                    .filter_map(|(i, column)| precedes(column).then_some(i + 1))
                    .collect()
            })
            .collect()
    }

    pub(super) fn missing_filters(&self, query: &Query<'_>) -> Vec<Facet> {
        query.check_facets.iter().copied()
            .filter(|facet| self.get(*facet).is_empty())
            .collect()
    }

    pub(super) fn can_search(&self, query: &Query<'_>) -> bool {
        let exists = |facet| !self.get(facet).is_empty();
        query.primary.is_none_or(exists)
            && query.target.is_none_or(exists)
            && self.can_test_filters(query)
    }

    pub(super) fn can_test_filters(&self, query: &Query<'_>) -> bool {
        let exists = |facet| !self.get(facet).is_empty();
        query.conditions.iter().all(|(facet, _)| exists(*facet))
            && query
                .rules
                .as_ref()
                .is_none_or(|program| program.can_match(exists))
    }
}

// A WHERE predicate for a list of cells belonging to just one row. The
// nonblank query and edit budget match the primary Name/Company scorer.
fn predicate(facet: Facet, list: &str, term: &str) -> String {
    let normalize = if facet == Facet::Person { normalized_person } else { normalized };
    let needle = normalize(term);
    let raw = if facet == Facet::City { "trim(v)" } else { "v" };
    let cell = normalize(raw);
    let keep = if facet == Facet::City {
        format!("length({needle}) > 0 AND n = {needle}")
    } else {
        let size = format!("length({needle})");
        let budget = format!(
            "CASE WHEN {size} < 4 THEN 0 WHEN {size} < 8 THEN 1 WHEN {size} < 15 THEN 2 ELSE 3 END"
        );
        let swaps = short_name_swaps(&needle);
        format!(
            "CASE WHEN {size} = 0 THEN FALSE WHEN n = {needle} THEN TRUE
             WHEN {size} = 3 THEN list_contains({swaps}, n)
             WHEN {size} >= 4 AND abs(length(n) - {size}) <= ({budget})
             THEN damerau_levenshtein(n, {needle}) <= ({budget})
             ELSE FALSE END"
        )
    };
    format!(
        "len(list_filter(list_transform({list}, lambda v:
            CASE WHEN length({raw}) <= 512 THEN {cell} END), lambda n: {keep})) > 0"
    )
}

/// Carry the same row's predicate result into the existing scorer so a rule
/// narrows candidates before top-N and its reason survives even without a rowid.
fn filtered_source(
    base: String,
    fields: &str,
    cell: &str,
    role: Role,
    query: &Query<'_>,
    earlier: &[Vec<usize>],
    params: &mut Vec<Value>,
) -> String {
    let list = |facet| {
        let index = query
            .check_facets
            .binary_search(&facet)
            .expect("known field");
        format!("detail_{index}")
    };
    let bind = |params: &mut Vec<Value>, value: &str| {
        params.push(Value::Text(value.to_owned()));
        format!("${}", params.len())
    };
    let restrictions = query
        .conditions
        .iter()
        .map(|(facet, value)| predicate(*facet, &list(*facet), &bind(params, value)))
        .collect::<Vec<_>>()
        .join(" AND ");
    let basic = if restrictions.is_empty() {
        String::new()
    } else {
        format!(" WHERE {restrictions}")
    };
    let Some(program) = &query.rules else {
        return format!("(SELECT {fields} FROM ({base}){basic})");
    };

    let mut tests = Vec::new();
    let mut witnesses = Vec::new();
    let mut prior_bits = Vec::new();
    for (i, (facet, value)) in program.terms.iter().enumerate() {
        let bit = 1u64 << i;
        let needle = bind(params, value);
        let test = predicate(*facet, &list(*facet), &needle);
        tests.push(format!(
            "CASE WHEN {test} THEN {bit}::UBIGINT ELSE 0::UBIGINT END"
        ));
        if query.rules_only {
            if facet.role() == role {
                let on_cell = predicate(*facet, &format!("list_value({cell})"), &needle);
                witnesses.push(format!(
                    "CASE WHEN {on_cell} THEN {bit}::UBIGINT ELSE 0::UBIGINT END"
                ));
            }
            let prior = &earlier[query
                .check_facets
                .binary_search(facet)
                .expect("known field")];
            if !prior.is_empty() {
                let positions = prior
                    .iter()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                let on_prior = predicate(
                    *facet,
                    &format!("list_select({}, [{positions}])", list(*facet)),
                    &needle,
                );
                prior_bits.push(format!(
                    "CASE WHEN {on_prior} THEN {bit}::UBIGINT ELSE 0::UBIGINT END"
                ));
            }
        }
    }
    let bits = tests.join(" | ");
    let mask = program.mask_sql("lead_test_mask");
    let witness = if query.rules_only {
        debug_assert!(
            !witnesses.is_empty(),
            "column must have a matching rule facet"
        );
        format!(" AND (lead_mask & ({})) <> 0", witnesses.join(" | "))
    } else {
        String::new()
    };
    let (prior_in, prior_out, unique) = if prior_bits.is_empty() {
        (String::new(), "", "")
    } else {
        (
            format!(", ({}) AS lead_prior_mask", prior_bits.join(" | ")),
            ", lead_prior_mask",
            " AND (lead_mask & lead_prior_mask) = 0",
        )
    };
    format!(
        "(SELECT {fields}, lead_mask FROM
             (SELECT {fields}, {mask} AS lead_mask{prior_out} FROM
                 (SELECT {fields}, ({bits}) AS lead_test_mask{prior_in} FROM ({base}){basic})
             ) WHERE lead_mask <> 0{witness}{unique})"
    )
}

pub(super) fn native_source(
    source: &str,
    column: &str,
    rowid: bool,
    role: Role,
    catalogue: (&Columns<String>, &[Vec<usize>]),
    query: &Query<'_>,
    params: &mut Vec<Value>,
) -> String {
    native_source_with_value(source, &quote_ident(column), rowid, role, catalogue, query, params)
}

/// The primary value is a trusted catalogue expression (a quoted column or
/// a statically permitted, typed STRUCT extraction). User criteria remain
/// separately bound parameters.
pub(super) fn native_source_with_value(
    source: &str,
    value: &str,
    rowid: bool,
    role: Role,
    catalogue: (&Columns<String>, &[Vec<usize>]),
    query: &Query<'_>,
    params: &mut Vec<Value>,
) -> String {
    native_projected_source(source, value, rowid, role, catalogue, query, params, false)
}

pub(super) fn native_exact_batch_source(
    source: &str,
    value: &str,
    rowid: bool,
    role: Role,
    catalogue: (&Columns<String>, &[Vec<usize>]),
    query: &Query<'_>,
    params: &mut Vec<Value>,
) -> String {
    native_projected_source(source, value, rowid, role, catalogue, query, params, true)
}

fn native_projected_source(
    source: &str,
    value: &str,
    rowid: bool,
    role: Role,
    catalogue: (&Columns<String>, &[Vec<usize>]),
    query: &Query<'_>,
    params: &mut Vec<Value>,
    early_exact: bool,
) -> String {
    let (columns, earlier) = catalogue;
    let (locator_in, locator_out) = if rowid {
        (", rowid AS lead_origin", ", lead_origin")
    } else {
        ("", "")
    };
    let mut base = format!("SELECT {value} AS lead_value{locator_in}");
    for (index, facet) in query.check_facets.iter().enumerate() {
        // Catalogue identifiers only. User text is a prepared parameter.
        let items = columns
            .get(*facet)
            .iter()
            .map(|column| format!("CAST({} AS VARCHAR)", quote_ident(column)))
            .collect::<Vec<_>>()
            .join(", ");
        let values = if items.is_empty() {
            "[]::VARCHAR[]".to_owned()
        } else {
            format!("list_value({items})")
        };
        base.push_str(&format!(", {values} AS detail_{index}"));
    }
    base.push_str(&format!(" FROM {source}"));
    if early_exact {
        let join = super::batch::exact_candidate_join(role, value);
        // A non-restricting LIMIT separates the cheap hash join from
        // the expensive row predicates without spooling candidate rows.
        // DuckDB can push predicates into a MATERIALIZED CTE alone.
        base.push_str(&format!(" {join} LIMIT 9223372036854775807"));
    }
    filtered_source(
        base,
        &format!("lead_value{locator_out}"),
        "lead_value",
        role,
        query,
        earlier,
        params,
    )
}

/// The number generator and nested lists unnest side by side, preserving the
/// row/anchor alignment with the same bound array used by the basic lookup.
pub(super) fn loaded_source(
    query: &Query<'_>,
    role: Role,
    earlier: &[Vec<usize>],
    params: &mut Vec<Value>,
) -> String {
    let projection =
        "unnest($2 :: VARCHAR[]) AS value, generate_subscripts($2 :: VARCHAR[], 1) AS lead_slot";
    if query.check_facets.is_empty() {
        return format!("(SELECT {projection})");
    }
    debug_assert_eq!(params.len(), 2 + query.check_facets.len());
    let mut base = format!("SELECT {projection}");
    for index in 0..query.check_facets.len() {
        base.push_str(&format!(
            ", unnest(${} :: VARCHAR[][]) AS detail_{index}",
            index + 3
        ));
    }
    filtered_source(
        base,
        "value, lead_slot",
        "value",
        role,
        query,
        earlier,
        params,
    )
}
