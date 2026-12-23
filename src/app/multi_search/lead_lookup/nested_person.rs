//! Opt-in person lookup over selected typed DuckDB STRUCT members.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use duckdb::{Connection, params_from_iter, types::Value};
use dbmaster::{data::DataTable, formats::large::LargeTable};

use super::{
    Control, Hit, MAX_HITS, Phase, Query, Role, RowContext, Scan, cache::Candidate,
    column_sql_with_company_aliases, details, open, origin, quote_ident,
};
use origin::SourceVersion;

#[derive(Clone, Debug)]
pub(super) struct Field {
    root: String,
    member: &'static str,
}

impl Field {
    pub(super) fn detect(root: &str, ty: &str) -> Option<Self> {
        if !ty.starts_with("STRUCT(") {
            return None;
        }
        let member = if root.eq_ignore_ascii_case("raw_data") {
            "ceo_name"
        } else if root.eq_ignore_ascii_case("legal_info") {
            "gf"
        } else {
            return None;
        };
        Some(Self {
            root: root.into(),
            member,
        })
    }

    pub(super) fn root(&self) -> &str {
        &self.root
    }

    pub(super) fn label(&self) -> String {
        format!("{}.{}", self.root, self.member)
    }

    pub(super) fn value_sql(&self) -> String {
        // The member comes only from the fixed typed registry above.
        format!(
            "struct_extract({}, '{}')",
            quote_ident(&self.root),
            self.member
        )
    }

    pub(super) fn projection(&self, source: &str) -> String {
        format!(
            "(SELECT rowid, {} AS lead_value FROM {source}) AS lead_nested",
            self.value_sql()
        )
    }

    pub(super) fn anchor(
        &self,
        rowid: i64,
        digest: String,
        version: &SourceVersion,
    ) -> origin::Anchor {
        origin::Anchor::NestedNative {
            rowid,
            digest,
            version: version.clone(),
            field: self.clone(),
        }
    }

    pub(super) fn is_text_in(&self, conn: &Connection, source: &str) -> bool {
        // Bind the field at catalogue time. STRUCTs with a missing member
        // or a non-text member do not become person-search sources.
        conn.query_row(
            &format!(
                "DESCRIBE SELECT {} AS lead_value FROM {source}",
                self.value_sql()
            ),
            [],
            |row| row.get::<_, String>(1),
        )
        .is_ok_and(|ty| ty == "VARCHAR")
    }

    pub(super) fn search(
        &self,
        conn: &Connection,
        source: &str,
        path: &Path,
        table: &str,
        version: &SourceVersion,
        query: &Query<'_>,
        columns: &details::Columns<String>,
        control: &Control,
    ) -> Result<Vec<Hit>> {
        let mut params = vec![Value::Text(query.text.to_owned())];
        let (relation, locator) = if query.check_facets.is_empty() {
            (self.projection(source), "rowid")
        } else {
            (
                details::native_source_with_value(
                    source,
                    &self.value_sql(),
                    true,
                    Role::Person,
                    (columns, &[]),
                    query,
                    &mut params,
                ),
                "lead_origin",
            )
        };
        let read = |scan| -> Result<Vec<(Candidate, u64)>> {
            let sql = column_sql_with_company_aliases(
                &relation,
                "lead_value",
                Role::Person,
                Phase::Similar,
                Some(locator),
                true,
                scan,
                None,
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt
                .query_map(params_from_iter(params.iter()), |row| {
                    Ok((
                        Candidate {
                            value: row.get(0)?,
                            distance: row.get(1)?,
                            quality: row.get(2)?,
                            rowid: row.get(3)?,
                            digest: row.get(4)?,
                            alias_match: false,
                        },
                        if query.rules.is_some() {
                            row.get(5)?
                        } else {
                            0
                        },
                    ))
                })?
                .collect::<duckdb::Result<_>>()?;
            Ok(rows)
        };
        let mut rows = read(query.scan())?;
        if query.scan() == Scan::Lookup && !control.stopped() {
            let mut total = 0;
            let mut spellings = BTreeSet::new();
            for (row, _) in rows.iter().filter(|(row, _)| row.distance > 0) {
                total += 1;
                if row.value.chars().count() < 256 {
                    spellings.insert(row.value.as_str());
                }
            }
            if total >= MAX_HITS
                && spellings.len() < total
                && let Ok(alternates) = read(Scan::LookupSpellings)
            {
                for candidate in alternates {
                    if !rows.contains(&candidate) {
                        rows.push(candidate);
                    }
                }
            }
        }
        Ok(rows
            .into_iter()
            .filter_map(|(row, rule_mask)| {
                let (rowid, digest) = row.rowid.zip(row.digest)?;
                Some(Hit {
                    path: path.to_owned(),
                    table: table.into(),
                    column: self.label(),
                    value: row.value,
                    role: Role::Person,
                    distance: row.distance,
                    quality: row.quality,
                    alias_match: false,
                    tab: None,
                    scan_row: None,
                    origin: Some(self.anchor(rowid, digest, version)),
                    context: RowContext::default(),
                    namespace: None,
                    rule_mask,
                })
            })
            .collect())
    }

    pub(super) fn open(
        self,
        path: PathBuf,
        table: String,
        rowid: i64,
        member_digest: String,
        version: SourceVersion,
    ) -> Result<(LargeTable, DataTable, usize, usize)> {
        version.check(&path)?;
        let conn = open(&path)?;
        // The qualified table was assembled from individually quoted native
        // catalogue identifiers by the scanner. Confirm the leaf evidence,
        // then use the existing protected row opener to highlight its root.
        let parent_digest: String = conn
            .query_row(
                &format!(
                    "SELECT sha256(CAST({} AS VARCHAR)) FROM {table}
                 WHERE rowid = ? AND sha256({}) = ?",
                    quote_ident(&self.root),
                    self.value_sql(),
                ),
                duckdb::params![rowid, member_digest],
                |row| row.get(0),
            )
            .context("The structured person field no longer matches the original row.")?;
        version.check(&path)?;
        let opened = origin::open_native(path, table, self.root, rowid, parent_digest, version)?;
        ensure!(
            opened.1.get(opened.2, opened.3).is_some(),
            "Original structured cell unavailable."
        );
        Ok(opened)
    }
}
