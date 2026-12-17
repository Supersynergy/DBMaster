//! Read names, never data rows. The local matcher is authoritative for both
//! server catalogue pages and the connector's schema-by-schema listings.
use std::sync::atomic::{AtomicBool, Ordering};

use dbmaster::db::{DbConnection, DbConnector, DbEngine};

use super::catalog_match::{Term, leaf_matches, terms_below};
use super::{DbHit, catalogue_inventory};

#[derive(Default)]
pub(super) struct Scan {
    pub(super) hits: Vec<DbHit>,
    pub(super) schemas: usize,
    pub(super) capped: bool,
    /// At least one catalogue or schema could not be listed by the fallback.
    pub(super) incomplete: bool,
}

fn hit(conn: &DbConnection, catalog: Option<&str>, schema: &str, table: String) -> DbHit {
    DbHit {
        conn_id: conn.id.clone(),
        conn_name: conn.name.clone(),
        catalog: catalog.map(str::to_owned),
        schema: schema.to_owned(),
        table,
    }
}

// None: discard any partial pages and take the connector's own listings.
// This also avoids relying on server case folding or SQL wildcard semantics.
fn inventory(
    c: &mut dyn DbConnector,
    conn: &DbConnection,
    catalog: Option<&str>,
    words: &[&Term],
    stop: &AtomicBool,
) -> Option<Vec<DbHit>> {
    if matches!(
        conn.engine,
        DbEngine::Mssql | DbEngine::Trino | DbEngine::Snowflake | DbEngine::Databricks
    ) {
        return None; // These connectors' tree uses different views or SHOW.
    }
    let sql = catalogue_inventory::sql(conn.engine, catalog)?;
    let size = dbmaster::formats::initial_load_rows().clamp(1, 4096);
    let mut offset = 0usize;
    let mut hits = Vec::new();
    while !stop.load(Ordering::Relaxed) {
        // Keep equal table names in different schemas on stable pages.
        let limit = match conn.engine {
            DbEngine::Oracle => format!("OFFSET {offset} ROWS FETCH NEXT {size} ROWS ONLY"),
            _ => format!("LIMIT {size} OFFSET {offset}"),
        };
        let page = c.query(&format!("{sql} ORDER BY 1, 2 {limit}")).ok()?;
        let n = page.row_count();
        if n > size || (n < size && page.is_partial()) {
            return None;
        }
        for row in page.rows {
            let [schema, table, ..] = row.as_slice() else {
                return None;
            };
            let schema = schema.to_string();
            let table = table.to_string();
            if leaf_matches(&terms_below(words, &schema), &table) {
                hits.push(hit(conn, catalog, &schema, table));
            }
        }
        if n < size {
            break;
        }
        offset = offset.checked_add(n)?;
    }
    Some(hits)
}

pub(super) fn scan(
    c: &mut dyn DbConnector,
    conn: &DbConnection,
    terms: &[Term],
    stop: &AtomicBool,
    schema_budget: usize,
) -> anyhow::Result<Scan> {
    let mut out = Scan::default();
    let words: Vec<_> = terms.iter().collect();
    let connection_terms = terms_below(&words, &conn.name);
    let catalogs = if conn.engine.has_catalogs() {
        c.list_catalogs()?.into_iter().map(Some).collect()
    } else {
        vec![None]
    };
    for catalog in &catalogs {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let catalog = catalog.as_deref();
        let remaining = terms_below(&connection_terms, catalog.unwrap_or(""));
        if let Some(hits) = inventory(c, conn, catalog, &remaining, stop) {
            out.hits.extend(hits);
            continue;
        }
        let schemas = match c.list_schemas(catalog) {
            Ok(schemas) => schemas,
            Err(_) if catalog.is_some() => {
                out.incomplete = true;
                continue;
            }
            // A failed root listing must still reach the cache's reconnect path.
            Err(e) => return Err(e),
        };
        for schema in schemas {
            if stop.load(Ordering::Relaxed) {
                return Ok(out);
            }
            if out.schemas == schema_budget {
                out.capped = true;
                return Ok(out);
            }
            out.schemas += 1;
            let Ok(tables) = c.list_tables(catalog, &schema) else {
                out.incomplete = true;
                continue;
            };
            let terms = terms_below(&remaining, &schema);
            out.hits.extend(
                tables
                    .into_iter()
                    .filter(|t| leaf_matches(&terms, t))
                    .map(|table| hit(conn, catalog, &schema, table)),
            );
        }
    }
    Ok(out)
}
