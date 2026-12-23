//! Typed, read-only aggregates. The only SQL fragments from the caller are
//! verified view predicates built by the existing DuckDB filter translator.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::SystemTime,
};

use anyhow::{Context, Result, ensure};
use duckdb::Connection;
use dbmaster::{data::CellValue, formats::TableInfo, sql::quote_ident};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Table {
    Exact { schema: String, name: String },
    PagedLabel(String),
}

impl Table {
    pub(super) fn label(&self) -> String {
        match self {
            Self::Exact { schema, name } => {
                format!("{}.{}", quote_ident(schema), quote_ident(name))
            }
            Self::PagedLabel(label) => label.clone(),
        }
    }

    fn matches(&self, schema: &str, name: &str) -> bool {
        match self {
            Self::Exact { schema: s, name: n } => s == schema && n == name,
            Self::PagedLabel(label) => {
                let info = TableInfo {
                    schema: Some(schema.into()),
                    name: name.into(),
                    columns: Vec::new(),
                    row_count: None,
                };
                info.qualified_name() == *label
                    || format!("{}.{}", quote_ident(schema), quote_ident(name)) == *label
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Stamp {
    modified: SystemTime,
    length: u64,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

impl Stamp {
    fn new(path: &Path) -> std::io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        let metadata = fs::metadata(path)?;
        if !metadata.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "not a regular file",
            ));
        }
        Ok(Self {
            modified: metadata.modified()?,
            length: metadata.len(),
            #[cfg(unix)]
            identity: (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            ),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Source {
    pub(super) path: PathBuf,
    pub(super) table: Table,
    resolved: PathBuf,
    stamp: Stamp,
    wal: Option<Stamp>,
}

fn wal_stamp(path: &Path) -> std::io::Result<Option<Stamp>> {
    let mut name: OsString = path.as_os_str().into();
    name.push(".wal");
    match Stamp::new(Path::new(&name)) {
        Ok(stamp) => Ok(Some(stamp)),
        Err(fail) if fail.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(fail) => Err(fail),
    }
}

impl Source {
    pub(super) fn bind(
        path: &Path,
        table: Table,
        expected: Option<(SystemTime, u64)>,
    ) -> Result<Self> {
        let resolved = path.canonicalize()?;
        let stamp = Stamp::new(&resolved)?;
        ensure!(
            expected == Some((stamp.modified, stamp.length)),
            "{}",
            dbmaster::i18n::t("duckdb_formula.source_changed"),
        );
        let wal = wal_stamp(&resolved)?;
        // A tab's initial stamp does not include the WAL. Never bind its
        // display proof to a newer, uncheckpointed database snapshot.
        ensure!(
            wal.as_ref().is_none_or(|entry| entry.length == 0),
            "{}",
            dbmaster::i18n::t("duckdb_formula.source_changed"),
        );
        Ok(Self {
            path: path.into(),
            table,
            resolved,
            stamp,
            wal,
        })
    }

    pub(super) fn check(&self) -> Result<()> {
        ensure!(
            self.path.canonicalize().ok().as_ref() == Some(&self.resolved)
                && Stamp::new(&self.resolved).ok().as_ref() == Some(&self.stamp)
                && wal_stamp(&self.resolved).ok().as_ref() == Some(&self.wal),
            "{}",
            dbmaster::i18n::t("duckdb_formula.source_changed"),
        );
        Ok(())
    }
}

#[derive(Default, Debug, Clone, Copy, Eq, PartialEq)]
pub(super) enum Function {
    #[default]
    Rows,
    Count,
    Distinct,
    Sum,
    Average,
    Min,
    Max,
}

impl Function {
    pub(super) const ALL: [Self; 7] = [
        Self::Rows,
        Self::Count,
        Self::Distinct,
        Self::Sum,
        Self::Average,
        Self::Min,
        Self::Max,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Rows => "COUNT(*)",
            Self::Count => "COUNT",
            Self::Distinct => "COUNT(DISTINCT)",
            Self::Sum => "SUM",
            Self::Average => "AVG",
            Self::Min => "MIN",
            Self::Max => "MAX",
        }
    }

    pub(super) fn needs_column(self) -> bool {
        self != Self::Rows
    }

    pub(super) fn expression(self, column: Option<&str>) -> Option<String> {
        match self {
            Self::Rows => Some(self.label().into()),
            Self::Distinct => Some(format!("COUNT(DISTINCT {})", quote_ident(column?))),
            other => Some(format!("{}({})", other.label(), quote_ident(column?))),
        }
    }

    pub(super) fn display_type_allowed(self, ty: &str) -> bool {
        let numeric = matches!(ty, "Int64" | "UInt64" | "Float64") || ty.starts_with("Decimal");
        match self {
            Self::Rows | Self::Count | Self::Distinct => true,
            Self::Sum | Self::Average => numeric,
            Self::Min | Self::Max => numeric || ty == "Date32",
        }
    }

    fn native_type_allowed(self, ty: &str) -> bool {
        let numeric = integer(ty) || float(ty) || ty.starts_with("DECIMAL(");
        match self {
            Self::Rows | Self::Count | Self::Distinct => true,
            Self::Sum | Self::Average => numeric,
            Self::Min | Self::Max => numeric || ty == "DATE",
        }
    }
}

fn integer(ty: &str) -> bool {
    matches!(
        ty,
        "TINYINT"
            | "SMALLINT"
            | "INTEGER"
            | "BIGINT"
            | "HUGEINT"
            | "UTINYINT"
            | "USMALLINT"
            | "UINTEGER"
            | "UBIGINT"
            | "UHUGEINT"
    )
}

fn float(ty: &str) -> bool {
    matches!(ty, "FLOAT" | "DOUBLE")
}

#[derive(Debug)]
pub(super) struct Aggregate {
    pub(super) rows: i64,
    pub(super) value: CellValue,
    pub(super) cell_type: String,
    pub(super) native_type: String,
}

fn cell(ty: &str, value: Option<String>) -> (CellValue, String) {
    if let Some(decimal) = dbmaster::data::decimal::from_duckdb_type(ty) {
        return (value.map_or(CellValue::Null, CellValue::String), decimal);
    }
    let kind = if integer(ty) {
        if let Some(n) = value.as_deref().and_then(|v| v.parse::<i64>().ok()) {
            return (CellValue::Int(n), "Int64".into());
        }
        "Int64"
    } else if float(ty) {
        if let Some(n) = value
            .as_deref()
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite())
        {
            return (CellValue::Float(n), "Float64".into());
        }
        "Float64"
    } else if ty == "DATE" {
        if let Some(v) = value
            .as_ref()
            .filter(|v| chrono::NaiveDate::parse_from_str(v, "%Y-%m-%d").is_ok())
        {
            return (CellValue::Date(v.clone()), "Date32".into());
        }
        "Date32"
    } else {
        "Utf8"
    };
    // A wide integer, special date or nonfinite float must not narrow or
    // saturate at the adapter. Keep the exact SQL spelling and native type.
    value.map_or((CellValue::Null, kind.into()), |v| {
        (CellValue::String(v), "Utf8".into())
    })
}

fn check_cancel(stop: &AtomicBool) -> Result<()> {
    ensure!(
        !stop.load(Ordering::Acquire),
        "{}",
        dbmaster::i18n::t("db.load_cancelled")
    );
    Ok(())
}

pub(super) const DISTINCT_BUDGET_MB: u32 = 512;
const DISTINCT_BUCKETS: i64 = 8;

fn memory_error(error: &duckdb::Error) -> bool {
    matches!(error, duckdb::Error::DuckDBFailure(_, Some(message))
        if message.starts_with("Out of Memory Error:"))
}

pub(super) fn allows_distinct_partitions(
    conn: &Connection,
    schema: &str,
    table: &str,
    ty: &str,
) -> bool {
    // DuckDB's hash uses raw values; a collation could compare different
    // raw strings as equal. Generated columns could vary between scans.
    // The catalogue does not expose that proof at column level.
    (ty == "VARCHAR" || integer(ty))
        && conn
            .query_row(
                "SELECT current_setting('default_collation') = ''
                AND NOT regexp_matches(lower(sql),
                    '(^|[^a-z0-9_])collate([^a-z0-9_]|$)|(^|[^a-z0-9_])generated[[:space:]]+always[[:space:]]+as([^a-z0-9_]|$)')
             FROM duckdb_tables()
             WHERE database_name = 'octa_formula_src' AND schema_name = ? AND table_name = ?",
                [schema, table],
                |row| row.get::<_, bool>(0),
            )
            .unwrap_or(false)
}

fn count_distinct_in_partitions(
    conn: &Connection,
    source: &Source,
    relation: &str,
    column: &str,
    predicate: Option<&str>,
    stop: &AtomicBool,
) -> Result<(i64, Option<String>, String)> {
    let tx = conn.unchecked_transaction()?;
    let column = quote_ident(column);
    let additional = predicate
        .filter(|p| !p.is_empty())
        .map_or_else(String::new, |p| format!("({p}) AND "));
    // Every equal non-null value belongs to the same bucket; collisions
    // within a bucket still use SQL DISTINCT. NULL rows count once in
    // bucket zero, but are never included in the distinct count.
    let mut statement = tx.prepare(&format!(
        "SELECT count(*), count(DISTINCT {column}) FROM {relation}
         WHERE {additional} CASE WHEN {column} IS NULL THEN 0
                            ELSE (hash({column}) & {}) END = ?",
        DISTINCT_BUCKETS - 1
    ))?;
    let (mut rows, mut distinct) = (0_i64, 0_i64);
    for bucket in 0..DISTINCT_BUCKETS {
        check_cancel(stop)?;
        source.check()?;
        let (scanned, values): (i64, i64) =
            statement.query_row([bucket], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows = rows
            .checked_add(scanned)
            .context("DuckDB row count overflow")?;
        distinct = distinct
            .checked_add(values)
            .context("DuckDB distinct count overflow")?;
    }
    drop(statement);
    tx.commit()?;
    Ok((rows, Some(distinct.to_string()), "BIGINT".into()))
}

pub(super) fn execute(
    source: &Source,
    function: Function,
    column: Option<&str>,
    view_predicate: Option<&str>,
    stop: &AtomicBool,
    interrupt: impl FnOnce(std::sync::Arc<duckdb::InterruptHandle>),
) -> Result<Aggregate> {
    execute_with_budget(
        source,
        function,
        column,
        view_predicate,
        stop,
        interrupt,
        DISTINCT_BUDGET_MB,
    )
    .map(|(report, _)| report)
}

pub(super) fn execute_with_budget(
    source: &Source,
    function: Function,
    column: Option<&str>,
    view_predicate: Option<&str>,
    stop: &AtomicBool,
    interrupt: impl FnOnce(std::sync::Arc<duckdb::InterruptHandle>),
    distinct_budget_mb: u32,
) -> Result<(Aggregate, bool)> {
    check_cancel(stop)?;
    source.check()?;
    // Private workspace settings, no cached application connection and no
    // ambient writable attachment. All table identifiers come from the
    // attached catalogue, not from text typed into the dialog.
    let conn = Connection::open_in_memory()?;
    interrupt(conn.interrupt_handle());
    check_cancel(stop)?;
    let path = source
        .resolved
        .to_str()
        .context("Unsupported DuckDB file path")?;
    if function == Function::Distinct {
        // Unlike the other aggregates, exact distinct counting may keep
        // a per-value hash table. Bound it and prohibit on-disk spill.
        conn.execute_batch(&format!(
            "SET memory_limit = '{distinct_budget_mb}MB'; SET temp_directory = '';"
        ))?;
    }
    conn.execute_batch(&format!(
        "ATTACH '{}' AS octa_formula_src (READ_ONLY);
         SET enable_external_access = false;
         SET threads = 2;
         SET lock_configuration = true;",
        path.replace('\'', "''"),
    ))?;
    let mut catalogue = conn.prepare(
        "SELECT table_schema, table_name FROM information_schema.tables
         WHERE table_catalog = 'octa_formula_src' AND table_type = 'BASE TABLE'
         AND table_schema NOT IN ('information_schema', 'pg_catalog', 'temp')",
    )?;
    let mut rows = catalogue.query([])?;
    let mut target = None;
    while let Some(row) = rows.next()? {
        let schema: String = row.get(0)?;
        let name: String = row.get(1)?;
        if source.table.matches(&schema, &name) {
            ensure!(target.is_none(), "Ambiguous DuckDB table");
            target = Some((schema, name));
        }
    }
    drop(rows);
    drop(catalogue);
    let (schema, table) = target.context("DuckDB base table no longer exists")?;
    let relation = format!(
        "octa_formula_src.{}.{}",
        quote_ident(&schema),
        quote_ident(&table)
    );
    let native_column_type = if function.needs_column() {
        let column = column.context("Missing aggregate column")?;
        let ty: String = conn
            .query_row(
                "SELECT data_type FROM information_schema.columns
             WHERE table_catalog = 'octa_formula_src'
                 AND table_schema = ? AND table_name = ? AND column_name = ?",
                [schema.as_str(), table.as_str(), column],
                |row| row.get(0),
            )
            .context("Reading the selected column's DuckDB type")?;
        ensure!(
            function.native_type_allowed(&ty),
            "{}",
            dbmaster::i18n::t("duckdb_formula.column_required")
        );
        Some(ty)
    } else {
        None
    };
    let expression = function
        .expression(column)
        .context("Missing aggregate column")?;
    let condition = view_predicate
        .filter(|f| !f.is_empty())
        .map_or_else(String::new, |f| format!(" WHERE ({f})"));
    check_cancel(stop)?;
    let aggregate = conn.query_row(
        &format!(
            "SELECT n, CAST(answer AS VARCHAR), typeof(answer)
             FROM (SELECT count(*) AS n, {expression} AS answer FROM {relation}{condition})"
        ),
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    );
    let ((rows, raw, native_type), partitioned) = match aggregate {
        Err(error)
            if function == Function::Distinct
                && memory_error(&error)
                && native_column_type
                    .as_deref()
                    .is_some_and(|ty| allows_distinct_partitions(&conn, &schema, &table, ty)) =>
        {
            check_cancel(stop)?;
            source.check()?;
            (
                count_distinct_in_partitions(
                    &conn,
                    source,
                    &relation,
                    column.context("Missing aggregate column")?,
                    view_predicate,
                    stop,
                )?,
                true,
            )
        }
        result => (result?, false),
    };
    check_cancel(stop)?;
    source.check()?;
    let (value, cell_type) = cell(&native_type, raw);
    Ok((
        Aggregate {
            rows,
            value,
            cell_type,
            native_type,
        },
        partitioned,
    ))
}
