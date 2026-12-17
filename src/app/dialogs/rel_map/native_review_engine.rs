//! Exact DuckDB tuple diagnosis. SQL is assembled only from inspected native
//! identifiers, fixed clauses, and bound cursor values.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use duckdb::{Config, Connection, InterruptHandle};
use dbmaster::{formats::TableInfo, i18n::t, sql::quote_ident};

use super::native_binding::{Binding, Column, Endpoint as SavedEndpoint, KeyProfile};

use crate::app::native_source::SourceVersion;

const PAGE_SIZE: usize = 50;
pub(super) const MAX_FIELDS: usize = 32;
// Rust's char::is_whitespace (Unicode White_Space), including NEL and NBSP.
const WHITE_SPACE: &str = r"[\x{0009}-\x{000D}\x{0020}\x{0085}\x{00A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}]*";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Endpoint {
    pub(super) path: PathBuf,
    pub(super) table: String,
    pub(super) fields: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Request {
    pub(super) left: Endpoint,
    pub(super) right: Endpoint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Side {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    NoMatch,
    Blank,
}

#[derive(Debug)]
pub(super) struct Page {
    pub(super) rows: Vec<Row>,
    pub(super) more: bool,
}

#[derive(Debug)]
pub(super) struct Row {
    pub(super) rowid: i64,
    pub(super) keys: Vec<Option<String>>,
    pub(super) digest: String,
}

#[derive(Debug)]
pub(super) struct Counts {
    pub(super) rows: u64,
    pub(super) no_match: u64,
    pub(super) blank: u64,
}

#[derive(Default)]
pub(super) struct Control {
    cancelled: AtomicBool,
    active: Mutex<Option<Arc<Active>>>,
}

struct Active {
    handle: Arc<InterruptHandle>,
    finished: AtomicBool,
}

struct Running<'a>(&'a Control, Arc<Active>);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.1.finished.store(true, Ordering::Release);
        if let Ok(mut active) = self.0.active.lock() {
            *active = None;
        }
    }
}

impl Control {
    pub(super) fn cancel(&self) {
        if self.cancelled.swap(true, Ordering::AcqRel) {
            return;
        }
        let active = self.active.lock().ok().and_then(|slot| slot.clone());
        if let Some(active) = active {
            active.handle.interrupt();
            // DuckDB can reset an interrupt while starting a statement. If
            // cancellation won that gap, replay it until the operation unwinds.
            let _ = std::thread::Builder::new()
                .name("native-review-interrupt".into())
                .spawn(move || {
                    while !active.finished.load(Ordering::Acquire) {
                        std::thread::sleep(Duration::from_millis(10));
                        if !active.finished.load(Ordering::Acquire) {
                            active.handle.interrupt();
                        }
                    }
                });
        }
    }

    fn check(&self) -> Result<()> {
        ensure!(
            !self.cancelled.load(Ordering::Acquire),
            "Native DuckDB review cancelled"
        );
        Ok(())
    }

    fn install(&self, conn: &Connection) -> Result<Running<'_>> {
        let mut slot = self
            .active
            .lock()
            .map_err(|_| anyhow::anyhow!("Native review control unavailable"))?;
        self.check()?;
        ensure!(slot.is_none(), "Native review control already in use");
        let active = Arc::new(Active {
            handle: conn.interrupt_handle(),
            finished: AtomicBool::new(false),
        });
        *slot = Some(active.clone());
        Ok(Running(self, active))
    }
}

#[derive(Clone, Debug)]
struct Source {
    requested: PathBuf,
    resolved: PathBuf,
    version: SourceVersion,
}

impl Source {
    fn capture(path: &Path) -> Result<Self> {
        let resolved = path.canonicalize()?;
        ensure!(resolved.is_file(), "Expected an on-disk DuckDB database");
        let version = SourceVersion::read(&resolved)?;
        Ok(Self {
            requested: path.into(),
            resolved,
            version,
        })
    }

    fn check(&self) -> Result<()> {
        ensure!(
            self.requested.canonicalize().ok().as_ref() == Some(&self.resolved),
            "Native DuckDB source path changed"
        );
        self.version.check(&self.resolved)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyType {
    Text,
    Bool,
    Tiny,
    Small,
    Integer,
    Big,
    Huge,
}

impl KeyType {
    fn sql(self) -> &'static str {
        match self {
            Self::Text => "VARCHAR",
            Self::Bool => "BOOLEAN",
            Self::Tiny => "TINYINT",
            Self::Small => "SMALLINT",
            Self::Integer => "INTEGER",
            Self::Big => "BIGINT",
            Self::Huge => "HUGEINT",
        }
    }

    fn from_sql(ty: &str) -> Option<Self> {
        Some(match ty {
            "VARCHAR" => Self::Text,
            "BOOLEAN" => Self::Bool,
            "TINYINT" => Self::Tiny,
            "SMALLINT" => Self::Small,
            "INTEGER" => Self::Integer,
            "BIGINT" => Self::Big,
            "HUGEINT" => Self::Huge,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
struct Bound {
    label: String,
    relation: String,
    fields: Vec<String>,
    types: Vec<KeyType>,
}

impl Bound {
    fn bind(conn: &Connection, db: &str, endpoint: &Endpoint) -> Result<Self> {
        let mut table = None;
        let mut statement = conn.prepare(
            "SELECT table_schema, table_name FROM information_schema.tables
             WHERE table_catalog = ? AND table_type = 'BASE TABLE'
             AND table_schema NOT IN ('information_schema', 'pg_catalog', 'temp')",
        )?;
        let mut rows = statement.query([db])?;
        while let Some(row) = rows.next()? {
            let schema: String = row.get(0)?;
            let name: String = row.get(1)?;
            let label = TableInfo {
                schema: Some(schema.clone()),
                name: name.clone(),
                columns: Vec::new(),
                row_count: None,
            }
            .qualified_name();
            let qualified = format!("{}.{}", quote_ident(&schema), quote_ident(&name));
            if endpoint.table == label
                || endpoint.table == qualified
                || (schema == "main" && endpoint.table == format!("main.{name}"))
            {
                ensure!(table.is_none(), "Ambiguous DuckDB table label");
                table = Some((schema, name, label, qualified));
            }
        }
        let (schema, table, label, qualified) = table.context("DuckDB base table not found")?;
        let mut statement = conn.prepare(
            "SELECT column_name, data_type, is_generated FROM information_schema.columns
             WHERE table_catalog = ? AND table_schema = ? AND table_name = ?",
        )?;
        let mut result = statement.query([db, &schema, &table])?;
        let mut types = vec![None; endpoint.fields.len()];
        while let Some(row) = result.next()? {
            let name: String = row.get(0)?;
            ensure!(
                !name.eq_ignore_ascii_case("rowid"),
                "DuckDB physical rowid is shadowed"
            );
            if let Some(index) = endpoint.fields.iter().position(|field| *field == name) {
                let ty: String = row.get(1)?;
                let generated: Option<String> = row.get(2)?;
                ensure!(
                    generated.as_deref().is_none_or(|value| value == "NEVER"),
                    "Generated DuckDB key columns are not supported"
                );
                types[index] = Some(KeyType::from_sql(&ty).context("Unsupported DuckDB key type")?);
            }
        }
        Ok(Self {
            label,
            relation: format!("{db}.{qualified}"),
            fields: endpoint.fields.clone(),
            types: types
                .into_iter()
                .collect::<Option<_>>()
                .context("DuckDB key column not found")?,
        })
    }

    fn fields(&self, alias: &str) -> impl Iterator<Item = String> + '_ {
        let alias = alias.to_owned();
        self.fields
            .iter()
            .map(move |name| format!("{alias}.{}", quote_ident(name)))
    }

    fn blank(&self) -> String {
        self.fields("s")
            .zip(&self.types)
            .map(|(field, ty)| {
                if *ty == KeyType::Text {
                    format!("({field} IS NULL OR regexp_full_match({field}, '{WHITE_SPACE}'))")
                } else {
                    format!("{field} IS NULL")
                }
            })
            .collect::<Vec<_>>()
            .join(" OR ")
    }

    fn group_expressions(&self, alias: &str) -> String {
        self.fields(alias)
            .zip(&self.types)
            .map(|(field, ty)| exact_expression(&field, *ty))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn equal_keys(
        &self,
        from: impl Iterator<Item = String>,
        to: impl Iterator<Item = String>,
    ) -> String {
        from.zip(to)
            .zip(&self.types)
            .map(|((from, to), ty)| {
                format!(
                    "{} = {}",
                    exact_expression(&from, *ty),
                    exact_expression(&to, *ty)
                )
            })
            .collect::<Vec<_>>()
            .join(" AND ")
    }

    fn anti_join(&self, other: &Bound) -> String {
        let equality = self.equal_keys(self.fields("s"), other.fields("t"));
        format!("ANTI JOIN {} AS t ON {equality}", other.relation)
    }
}

fn exact_expression(field: &str, ty: KeyType) -> String {
    if ty == KeyType::Text {
        // Exact UTF-8 bytes rather than a column's optional NOCASE/NOACCENT
        // collation. Counting groups and comparing tuples must agree.
        format!("encode({field})")
    } else {
        field.to_owned()
    }
}

#[derive(Clone, Debug)]
pub(super) struct Plan {
    sources: [Source; 2],
    bound: [Bound; 2],
}

impl Plan {
    pub(super) fn bind(request: &Request, control: &Control) -> Result<Self> {
        control.check()?;
        let endpoints = [&request.left, &request.right];
        ensure!(
            !request.left.fields.is_empty()
                && request.left.fields.len() == request.right.fields.len()
                && request.left.fields.len() <= MAX_FIELDS,
            "Select equally many DuckDB key columns on each side (1 to {MAX_FIELDS})"
        );
        for endpoint in endpoints {
            let mut seen = std::collections::HashSet::new();
            ensure!(
                endpoint
                    .fields
                    .iter()
                    .all(|field| seen.insert(field.as_str())),
                "A DuckDB key column cannot be used twice"
            );
        }
        let sources = [
            Source::capture(&request.left.path)?,
            Source::capture(&request.right.path)?,
        ];
        let bound = with_sources(&sources, control, |conn, db| {
            let left = Bound::bind(conn, db[0], endpoints[0])?;
            check_sources(&sources)?;
            control.check()?;
            let right = Bound::bind(conn, db[1], endpoints[1])?;
            ensure!(
                left.types == right.types,
                "DuckDB key column types must be identical"
            );
            Ok([left, right])
        })?;
        Ok(Self { sources, bound })
    }

    pub(super) fn check(&self) -> Result<()> {
        check_sources(&self.sources)
    }

    pub(super) fn path(&self, side: Side) -> &Path {
        &self.sources[side.index()].resolved
    }

    pub(super) fn table_label(&self, side: Side) -> &str {
        &self.bound[side.index()].label
    }

    pub(super) fn binding(&self) -> Result<Binding> {
        let endpoint = |side: Side| -> Result<SavedEndpoint> {
            let source = &self.sources[side.index()];
            let bound = &self.bound[side.index()];
            let source_id = source
                .version
                .binding_id(&source.resolved)
                .with_context(|| t("relmap_binding.identity_unavailable"))?;
            Ok(SavedEndpoint {
                source_id,
                table: bound.label.clone(),
                columns: bound
                    .fields
                    .iter()
                    .zip(&bound.types)
                    .map(|(name, ty)| Column {
                        name: name.clone(),
                        sql_type: ty.sql().to_owned(),
                    })
                    .collect(),
            })
        };
        Binding::new([endpoint(Side::Left)?, endpoint(Side::Right)?])
    }

    pub(super) fn verify_binding(&self, expected: &Binding) -> Result<()> {
        ensure!(
            self.binding()?.endpoints() == expected.endpoints(),
            "{}",
            t("relmap_binding.type_changed")
        );
        Ok(())
    }

    pub(super) fn version(&self, side: Side) -> &SourceVersion {
        &self.sources[side.index()].version
    }

    pub(super) fn first_field(&self, side: Side) -> &str {
        &self.bound[side.index()].fields[0]
    }

    pub(super) fn counts(&self, side: Side, control: &Control) -> Result<Counts> {
        let (source, target) = self.tables(side);
        let blank = source.blank();
        let unmatched = source.anti_join(target);
        // Keep the mismatch count as a separate anti-join: no result
        // materialisation and no repeated lookup per Rust-side source row.
        let relation = &source.relation;
        let query = format!(
            "SELECT (SELECT count(*) FROM {relation}),
                    (SELECT count(*) FROM {relation} AS s WHERE {blank}),
                    (SELECT count(*) FROM {relation} AS s {unmatched} WHERE NOT ({blank}))"
        );
        with_sources(&self.sources, control, |conn, _| {
            Ok(conn.query_row(&query, [], |row| {
                Ok(Counts {
                    rows: row.get(0)?,
                    blank: row.get(1)?,
                    no_match: row.get(2)?,
                })
            })?)
        })
    }

    /// Measure both sides with one read-only attachment and one set of
    /// file/WAL fences. Only the aggregate statistics cross into Rust.
    pub(super) fn profiles(&self, control: &Control) -> Result<[KeyProfile; 2]> {
        with_sources(&self.sources, control, |conn, _| {
            let snapshot = conn.unchecked_transaction()?;
            let left = self.measure_profile(&snapshot, Side::Left)?;
            check_sources(&self.sources)?;
            control.check()?;
            let right = self.measure_profile(&snapshot, Side::Right)?;
            snapshot.commit()?;
            Ok([left, right])
        })
    }

    fn measure_profile(&self, conn: &Connection, side: Side) -> Result<KeyProfile> {
        let source = &self.bound[side.index()];
        let relation = &source.relation;
        let blank = source.blank();
        let grouped = source.group_expressions("s");
        let sql = format!(
            "SELECT size.total, CAST(size.total - profile.nonblank AS BIGINT),
                    profile.key_count, profile.repeated, profile.maximum
             FROM (SELECT count(*) AS total FROM {relation}) AS size
             CROSS JOIN (
                 SELECT coalesce(sum(group_rows), 0) AS nonblank,
                        count(*) AS key_count,
                        count(*) FILTER (WHERE group_rows > 1) AS repeated,
                        coalesce(max(group_rows), 0) AS maximum
                 FROM (
                     SELECT count(*) AS group_rows FROM {relation} AS s
                     WHERE NOT ({blank}) GROUP BY {grouped}
                 ) AS key_groups
             ) AS profile"
        );
        Ok(conn.query_row(&sql, [], |row| {
            Ok(KeyProfile {
                rows: row.get(0)?,
                blank: row.get(1)?,
                distinct: row.get(2)?,
                repeated: row.get(3)?,
                max_repetitions: row.get(4)?,
            })
        })?)
    }

    pub(super) fn page(
        &self,
        side: Side,
        kind: Kind,
        after: Option<i64>,
        control: &Control,
    ) -> Result<Page> {
        let (source, target) = self.tables(side);
        let blank = source.blank();
        let (join, predicate) = match kind {
            Kind::Blank => (String::new(), blank),
            Kind::NoMatch => (source.anti_join(target), format!("NOT ({blank})")),
        };
        let count = source.fields.len();
        let keys = |alias| (0..count).map(move |col| format!("{alias}.key_{col}"));
        let selected = source
            .fields("s")
            .enumerate()
            .map(|(i, field)| format!("{field} AS key_{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let fields: Vec<_> = keys("p")
            .map(|key| format!("CAST({key} AS VARCHAR)"))
            .collect();
        let first = &fields[0];
        let display = fields.iter().map(|field| format!(
            "CASE WHEN length({field}) > 120 THEN left({field}, 120) || '...' ELSE {field} END"
        )).collect::<Vec<_>>().join(", ");
        let cursor = if after.is_some() {
            "s.rowid > ? AND "
        } else {
            ""
        };
        let limit = PAGE_SIZE + 1;
        let relation = &source.relation;
        // Materialise only the limited page before computing the digest;
        // otherwise the optimizer may hash every unmatched row before Top N.
        let output = format!(
            "SELECT p.native_id, coalesce(sha256({first}), 'null'), {display}
            FROM picked AS p ORDER BY p.native_id"
        );
        let query = format!(
            "WITH picked AS MATERIALIZED (
                SELECT s.rowid AS native_id, {selected} FROM {relation} AS s {join}
                WHERE {cursor}({predicate}) ORDER BY s.rowid LIMIT {limit}
            ) {output}"
        );
        with_sources(&self.sources, control, |conn, _| {
            if kind == Kind::NoMatch {
                // In the usual case, the next page fits in a short prefix.
                // Stream the target over that small build side rather than
                // hashing millions of target keys on every next-page click.
                // On sparse or empty results, the full exact query is the
                // fallback. A short speculative answer is never returned.
                let equality = source.equal_keys(keys("p"), target.fields("t"));
                let target = &target.relation;
                let prefix = format!(
                    "WITH prefix AS MATERIALIZED (
                       SELECT s.rowid AS native_id, {selected} FROM {relation} AS s
                       WHERE {cursor}({predicate}) ORDER BY s.rowid LIMIT 1024
                     ), found AS (
                       SELECT DISTINCT p.native_id FROM {target} AS t INNER JOIN prefix AS p ON {equality}
                     ), picked AS MATERIALIZED (
                       SELECT p.* FROM prefix AS p ANTI JOIN found AS f ON p.native_id = f.native_id
                       ORDER BY p.native_id LIMIT {limit}
                     ) {output}"
                );
                let quick = read_page(conn, &prefix, after, count, control)?;
                if quick.more {
                    return Ok(quick);
                }
                control.check()?;
            }
            read_page(conn, &query, after, count, control)
        })
    }

    fn tables(&self, side: Side) -> (&Bound, &Bound) {
        let index = side.index();
        (&self.bound[index], &self.bound[1 - index])
    }
}

fn read_page(
    conn: &Connection,
    sql: &str,
    after: Option<i64>,
    field_count: usize,
    control: &Control,
) -> Result<Page> {
    let mut statement = conn.prepare(sql)?;
    let mut result = match after {
        Some(cursor) => statement.query([cursor])?,
        None => statement.query([])?,
    };
    let mut rows = Vec::with_capacity(PAGE_SIZE);
    while let Some(raw) = result.next()? {
        if rows.len() == PAGE_SIZE {
            return Ok(Page { rows, more: true });
        }
        control.check()?;
        rows.push(Row {
            rowid: raw.get(0)?,
            digest: raw.get(1)?,
            keys: (2..2 + field_count)
                .map(|column| raw.get(column))
                .collect::<duckdb::Result<_>>()?,
        });
    }
    Ok(Page { rows, more: false })
}

impl Side {
    fn index(self) -> usize {
        match self {
            Self::Left => 0,
            Self::Right => 1,
        }
    }
}

fn check_sources(sources: &[Source; 2]) -> Result<()> {
    sources[0].check()?;
    sources[1].check()
}

fn with_sources<T>(
    sources: &[Source; 2],
    control: &Control,
    run: impl FnOnce(&Connection, [&str; 2]) -> Result<T>,
) -> Result<T> {
    control.check()?;
    check_sources(sources)?;
    let temp = tempfile::tempdir()?;
    let conn = Connection::open_in_memory_with_flags(
        Config::default()
            .threads(2)?
            .max_memory("768MB")?
            .with(
                "temp_directory",
                temp.path().to_str().context("Invalid temp path")?,
            )?
            .with("max_temp_directory_size", "2GB")?
            .with("preserve_insertion_order", "false")?
            .with("autoload_known_extensions", "false")?
            .with("autoinstall_known_extensions", "false")?,
    )?;
    let running = control.install(&conn)?;
    let same_file = sources[0].resolved == sources[1].resolved;
    let db = [
        "review_left",
        if same_file {
            "review_left"
        } else {
            "review_right"
        },
    ];
    let attach = |source: &Source, alias: &str| -> Result<()> {
        let path = source
            .resolved
            .to_str()
            .context("Invalid DuckDB source path")?;
        conn.execute_batch(&format!(
            "ATTACH '{}' AS {alias} (READ_ONLY)",
            path.replace('\'', "''")
        ))?;
        Ok(())
    };
    control.check()?;
    attach(&sources[0], db[0])?;
    if !same_file {
        control.check()?;
        attach(&sources[1], db[1])?;
    }
    conn.execute_batch("SET enable_external_access = false; SET lock_configuration = true")?;
    check_sources(sources)?;
    control.check()?;
    let result = run(&conn, db);
    drop(running);
    drop(conn);
    control.check()?;
    check_sources(sources)?;
    result
}

#[cfg(test)]
#[path = "native_review_engine_tests.rs"]
mod tests;
