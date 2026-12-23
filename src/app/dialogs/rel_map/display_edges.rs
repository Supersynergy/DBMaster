//! Translate declared catalogue parts into visual edges. The underlying map
//! intentionally stays flat for per-column measurement and existing clients.

use std::collections::{BTreeMap, BTreeSet};

use super::*;

#[derive(Clone, Debug)]
pub(super) struct DisplayEdge {
    pub(super) index: usize,
    /// Map-edge indices in catalogue order. Always at least one.
    pub(super) parts: Vec<usize>,
    /// The catalogue has rows for this constraint that this map cannot resolve.
    pub(super) incomplete: bool,
    pub(super) confirmed: Option<Confirmed>,
}

#[derive(Clone, Debug)]
pub(super) struct Confirmed {
    pub(super) step: usize,
    pub(super) declared: Option<String>,
    pub(super) profile: trail_eval::Profile,
}

impl DisplayEdge {
    pub(super) fn compound(&self) -> bool {
        self.parts.len() > 1
    }

    pub(super) fn inspectable(&self, map: &RelMap) -> bool {
        self.confirmed.is_some() || map.edges[self.index].constraint.is_some()
    }
}

type Key<'a> = (String, String, &'a str);

/// Accept exact catalogue names; a case-insensitive alias must be unique.
/// In particular, "ID" and "id" in the same table must not be conflated.
fn column(cols: &[String], name: &str) -> Option<usize> {
    if let Some(i) = cols.iter().position(|v| v == name) {
        return Some(i);
    }
    let mut matched = cols
        .iter()
        .enumerate()
        .filter(|(_, v)| v.eq_ignore_ascii_case(name));
    let (i, _) = matched.next()?;
    matched.next().is_none().then_some(i)
}

pub(super) fn edges(map: &RelMap, foreign_keys: &[ForeignKey]) -> Vec<DisplayEdge> {
    let single = |index, incomplete| DisplayEdge {
        index,
        parts: vec![index],
        incomplete,
        confirmed: None,
    };
    if foreign_keys.is_empty() {
        return (0..map.edges.len()).map(|i| single(i, false)).collect();
    }
    let mut catalogue = BTreeMap::<Key<'_>, Vec<&ForeignKey>>::new();
    for fk in foreign_keys {
        if !fk.constraint.trim().is_empty() {
            catalogue
                .entry((fk.child(), fk.parent(), &fk.constraint))
                .or_default()
                .push(fk);
        }
    }

    let mut declared = BTreeMap::<(usize, usize, &str), Vec<usize>>::new();
    let mut visible = Vec::new();
    for (i, edge) in map.edges.iter().enumerate() {
        if let Some(name) = edge.constraint.as_deref().filter(|s| !s.trim().is_empty()) {
            declared
                .entry((edge.left_table, edge.right_table, name))
                .or_default()
                .push(i);
        } else {
            visible.push(single(i, false));
        }
    }
    for ((left, right, name), members) in declared {
        let (Some(left), Some(right)) = (map.nodes.get(left), map.nodes.get(right)) else {
            continue;
        };
        let Some(expected) = catalogue.get(&(left.name.clone(), right.name.clone(), name)) else {
            visible.extend(members.into_iter().map(|i| single(i, false)));
            continue;
        };
        let observed: BTreeMap<_, _> = members
            .iter()
            .map(|&i| {
                let e = &map.edges[i];
                ((e.left_col, e.right_col), i)
            })
            .collect();

        let first = expected[0];
        let mut found = BTreeSet::new();
        let complete: Option<Vec<usize>> = expected
            .iter()
            .map(|fk| {
                // The public map uses a dotted display name. Refuse to combine
                // different raw identifiers even if that display name is equal.
                if (
                    &fk.child_schema,
                    &fk.child_table,
                    &fk.parent_schema,
                    &fk.parent_table,
                ) != (
                    &first.child_schema,
                    &first.child_table,
                    &first.parent_schema,
                    &first.parent_table,
                ) {
                    return None;
                }
                let pair = (
                    column(&left.columns, &fk.child_column)?,
                    column(&right.columns, &fk.parent_column)?,
                );
                let edge = observed.get(&pair)?;
                Some(found.insert(pair).then_some(*edge))
            })
            .collect::<Option<Vec<_>>>()
            .map(|v| v.into_iter().flatten().collect());

        if let Some(parts) = complete.filter(|p| p.len() == observed.len()) {
            // Duplicated catalogue rows do not inflate the key's arity.
            visible.push(DisplayEdge {
                index: members[0],
                parts,
                incomplete: false,
                confirmed: None,
            });
        } else {
            // Do not display a fragment of a key as the complete tuple.
            visible.extend(members.into_iter().map(|i| single(i, true)));
        }
    }
    visible.sort_unstable_by_key(|edge| edge.index);
    visible
}

#[cfg(test)]
#[path = "display_edges_tests.rs"]
mod tests;
