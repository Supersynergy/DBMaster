//! Group display evidence, never the source records. Two cells can share a
//! row card only if their physical origin was proved. Contact comparisons
//! connect those cards without making a claim about a person's identity.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::Path,
};

use super::{Hit, ResultFilter, Role, origin};

#[derive(PartialEq, Eq, Hash)]
enum RowKey<'a> {
    Native(&'a Path, &'a str, i64, &'a origin::SourceVersion),
    Loaded(u64, &'a origin::LoadedAnchor),
    ScannedLoaded(u64, usize),
    ScannedNative(&'a Path, &'a str, usize),
}

fn key(hit: &Hit) -> Option<RowKey<'_>> {
    // The loaded producer captured a row slot while reading the result. It
    // distinguishes equal rows for comparison, even when neither has a safe
    // bookmark. Only the separate verified Anchor can open a source row.
    if let Some((tab, row)) = hit.tab.zip(hit.scan_row) {
        return Some(RowKey::ScannedLoaded(tab, row));
    }
    if let Some(row) = hit.scan_row {
        return Some(RowKey::ScannedNative(&hit.path, &hit.table, row));
    }
    match hit.origin.as_ref()? {
        origin::Anchor::Native { rowid, version, .. }
        | origin::Anchor::NestedNative { rowid, version, .. } => {
            Some(RowKey::Native(&hit.path, &hit.table, *rowid, version))
        }
        origin::Anchor::Loaded(anchor) => hit.tab.map(|tab| RowKey::Loaded(tab, anchor)),
        origin::Anchor::Sqlite(_) | origin::Anchor::Parquet(_) | origin::Anchor::Jsonl(_) => None,
        #[cfg(unix)]
        origin::Anchor::Delimited(_) | origin::Anchor::Xlsx(_) => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum SharedKey {
    Email(String),
    ScopedId { space: String, value: String },
}

impl SharedKey {
    fn of(hit: &Hit) -> Option<Self> {
        if hit.distance != 0 || hit.value.is_empty() {
            return None;
        }
        match hit.role {
            Role::Email => Self::email(&hit.value),
            Role::Id => hit.namespace.as_ref().map(|space| Self::ScopedId {
                space: space.clone(),
                value: hit.value.clone(),
            }),
            _ => None,
        }
    }

    fn email(value: &str) -> Option<Self> {
        let (local, domain) = value.split_once('@')?;
        (!local.is_empty()
            && !domain.is_empty()
            && !domain.contains('@')
            && !value
                .chars()
                .any(|c| c.is_whitespace() || c.is_control() || matches!(c, ',' | ';' | '<' | '>')))
        .then(|| Self::Email(value.to_lowercase()))
    }
}

#[derive(Default)]
pub(super) struct Differences {
    pub(super) person: bool,
    pub(super) company: bool,
    pub(super) city: bool,
}

impl Differences {
    pub(super) fn any(&self) -> bool {
        self.person || self.company || self.city
    }
}

pub(super) struct Shared {
    pub(super) count: usize,
    pub(super) differences: Differences,
}

#[derive(Default)]
pub(super) struct Row {
    indices: Vec<usize>,
    pub(super) shared: Vec<SharedKey>,
    pub(super) unscoped_id_collision: bool,
    pub(super) name_collision: bool,
    verified: bool,
}

impl Row {
    /// A snapshot-local entry id, only for distinct row cards with proven grouping.
    pub(super) fn comparison_id(&self) -> Option<usize> {
        self.verified.then(|| self.indices[0])
    }

    fn review(&self) -> bool {
        !self.shared.is_empty() || self.unscoped_id_collision || self.name_collision
    }
}

pub(super) struct View {
    rows: Vec<Row>,
    pub(super) shared: BTreeMap<SharedKey, Shared>,
}

fn normalized(value: &str) -> String {
    value
        .split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

/// A warning compares reported values; empty fields are missing evidence, not
/// contradictions. No heuristic can decide that two people are the same.
fn differences(rows: &[Row], indices: &BTreeSet<usize>, hits: &[Hit]) -> Differences {
    let differs = |get: fn(&Hit) -> Option<&(String, String)>| {
        let mut first = None;
        for i in indices {
            for j in &rows[*i].indices {
                if let Some((_, value)) = get(&hits[*j]) {
                    let value = normalized(value);
                    if value.is_empty() {
                        continue;
                    }
                    if first.as_ref().is_some_and(|s| s != &value) {
                        return true;
                    }
                    first = Some(value);
                }
            }
        }
        false
    };
    Differences {
        person: differs(|hit| hit.context.person.as_ref()),
        company: differs(|hit| hit.context.company.as_ref()),
        city: differs(|hit| hit.context.city.as_ref()),
    }
}

/// Display identical spellings once, in order of their first ranked row.
/// Indices still address every input row; neither search results nor proofs
/// are changed. A truncated spelling cannot prove textual equality.
pub(super) fn spelling_buckets<'a>(
    heads: impl IntoIterator<Item = (usize, &'a Hit)>,
    enabled: bool,
) -> Vec<Vec<usize>> {
    let mut groups = Vec::<Vec<usize>>::new();
    let mut seen = BTreeMap::new();
    for (index, hit) in heads {
        let eligible = enabled
            && matches!(hit.role, Role::Company | Role::Person)
            && !hit.value.trim().is_empty()
            && hit.value.chars().count() < 256;
        if eligible {
            let key = (hit.rank_band(), hit.role, hit.distance, hit.value.as_str());
            let group = *seen.entry(key).or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
            groups[group].push(index);
        } else {
            groups.push(vec![index]);
        }
    }
    groups
}

impl View {
    pub(super) fn from_hits(hits: &[Hit]) -> Self {
        let mut rows: Vec<Row> = Vec::new();
        let mut known = HashMap::new();
        for (i, hit) in hits.iter().enumerate() {
            // Unproven provenance is always a separate record candidate.
            // Sorting by first occurrence preserves exact-first ranking.
            let index = if let Some(key) = key(hit) {
                *known.entry(key).or_insert_with(|| {
                    rows.push(Row {
                        verified: true,
                        ..Row::default()
                    });
                    rows.len() - 1
                })
            } else {
                rows.push(Row::default());
                rows.len() - 1
            };
            rows[index].indices.push(i);
        }

        let mut common = BTreeMap::<SharedKey, BTreeSet<usize>>::new();
        let mut ids = BTreeMap::<&str, BTreeSet<usize>>::new();
        // A returned normalized-exact person name is compared to the same
        // submitted name. Keep the sources distinct even if spelling after
        // accent and punctuation normalization agrees.
        let mut names = BTreeSet::<usize>::new();
        for (i, row) in rows.iter().enumerate().filter(|(_, row)| row.verified) {
            for j in &row.indices {
                let hit = &hits[*j];
                if let Some(k) = SharedKey::of(hit) {
                    common.entry(k).or_default().insert(i);
                }
                if hit.distance == 0 && hit.role == Role::Id && !hit.value.is_empty() {
                    ids.entry(hit.value.as_str()).or_default().insert(i);
                }
                if hit.distance == 0 && hit.role == Role::Person {
                    names.insert(i);
                }
                for key in hit
                    .context
                    .emails
                    .iter()
                    .filter_map(|value| SharedKey::email(value))
                {
                    common.entry(key).or_default().insert(i);
                }
                for (space, value) in &hit.context.scoped_ids {
                    common
                        .entry(SharedKey::ScopedId {
                            space: space.clone(),
                            value: value.clone(),
                        })
                        .or_default()
                        .insert(i);
                }
            }
        }

        let mut shared = BTreeMap::new();
        for (key, members) in common.into_iter().filter(|(_, m)| m.len() > 1) {
            let comparison = Shared {
                count: members.len(),
                differences: differences(&rows, &members, hits),
            };
            for i in members {
                rows[i].shared.push(key.clone());
            }
            shared.insert(key, comparison);
        }
        for (value, members) in ids.into_iter().filter(|(_, m)| m.len() > 1) {
            for i in members {
                rows[i].unscoped_id_collision |= rows[i].indices.iter().any(|j| {
                    let hit = &hits[*j];
                    hit.role == Role::Id
                        && hit.distance == 0
                        && hit.value == value
                        && hit.namespace.is_none()
                });
            }
        }
        if names.len() > 1 {
            for i in names {
                rows[i].name_collision = true;
            }
        }
        Self { rows, shared }
    }

    pub(super) fn comparison_proofs<'a>(&self, id: usize, hits: &'a [Hit]) -> Option<Vec<&'a Hit>> {
        let row = self
            .rows
            .iter()
            .find(|row| row.comparison_id() == Some(id))?;
        row.indices.iter().map(|i| hits.get(*i)).collect()
    }

    pub(super) fn ordered<'v, 'h>(
        &'v self,
        hits: &'h [Hit],
        filter: ResultFilter,
        selected: Option<&SharedKey>,
        order: super::presets::Order,
    ) -> Vec<(&'v Row, Vec<&'h Hit>)> {
        self.ordered_where(hits, filter, selected, order, |_| true)
    }

    pub(super) fn ordered_where<'v, 'h>(
        &'v self, hits: &'h [Hit], filter: ResultFilter,
        selected: Option<&SharedKey>, order: super::presets::Order,
        include: impl Fn(&Hit) -> bool,
    ) -> Vec<(&'v Row, Vec<&'h Hit>)> {
        let mut rows = self.visible_where(hits, filter, selected, include);
        order.sort(&mut rows);
        rows
    }

    #[cfg(test)]
    pub(super) fn visible<'v, 'h>(
        &'v self, hits: &'h [Hit], filter: ResultFilter, selected: Option<&SharedKey>,
    ) -> Vec<(&'v Row, Vec<&'h Hit>)> {
        self.visible_where(hits, filter, selected, |_| true)
    }

    fn visible_where<'v, 'h>(
        &'v self,
        hits: &'h [Hit],
        filter: ResultFilter,
        selected: Option<&SharedKey>,
        include: impl Fn(&Hit) -> bool,
    ) -> Vec<(&'v Row, Vec<&'h Hit>)> {
        // With a filter, the first visible evidence determines a row's
        // position, rather than a hidden exact cell moving its fuzzy proof up.
        let mut output: Vec<_> = self
            .rows
            .iter()
            .filter_map(|row| {
                if (filter == ResultFilter::Review && !row.review())
                    || selected.is_some_and(|group| !row.shared.contains(group))
                {
                    return None;
                }
                let indices: Vec<_> = row
                    .indices
                    .iter()
                    .copied()
                    .filter(|i| filter.matches(&hits[*i]) && include(&hits[*i]))
                    .collect();
                let first = *indices.first()?;
                Some((first, row, indices.into_iter().map(|i| &hits[i]).collect()))
            })
            .collect();
        output.sort_unstable_by_key(|(i, _, _)| *i);
        output
            .into_iter()
            .map(|(_, row, hits)| (row, hits))
            .collect()
    }
}
