//! Schema and table names in a catalogue, without reading any data rows.
//! Shared by the library SQL builder and the native sidebar.
use super::DbEngine;

pub(super) fn sql(engine: DbEngine, catalog: Option<&str>) -> Option<String> {
    let q = |s: &str| engine.quote_ident(s);
    let (sch, tbl) = (q("octa_schema"), q("octa_table"));
    Some(match engine {
        DbEngine::Postgres | DbEngine::YugabyteDb => format!(
            "SELECT table_schema AS {sch}, table_name AS {tbl} FROM information_schema.tables \
             WHERE table_schema NOT IN ('pg_catalog', 'information_schema')"
        ),
        DbEngine::DuckDb => format!(
            "SELECT table_schema AS {sch}, table_name AS {tbl} FROM information_schema.tables \
             WHERE table_catalog = current_database() AND table_schema NOT IN ('pg_catalog', 'information_schema')"
        ),
        DbEngine::CockroachDb => format!(
            "SELECT table_schema AS {sch}, table_name AS {tbl} FROM information_schema.tables \
             WHERE table_schema NOT IN \
             ('pg_catalog', 'information_schema', 'crdb_internal', 'pg_extension')"
        ),
        DbEngine::Hana => format!(
            "SELECT SCHEMA_NAME AS {sch}, TABLE_NAME AS {tbl} FROM SYS.TABLES \
             WHERE IS_SYSTEM_TABLE = 'FALSE' \
             UNION ALL SELECT SCHEMA_NAME, VIEW_NAME FROM SYS.VIEWS"
        ),
        DbEngine::Sqlite => format!(
            "SELECT 'main' AS {sch}, name AS {tbl} FROM sqlite_master \
             WHERE type IN ('table', 'view') AND name NOT GLOB 'sqlite_*'"
        ),
        DbEngine::Redshift => format!(
            "SELECT schema_name AS {sch}, table_name AS {tbl} FROM svv_redshift_tables \
             WHERE schema_name NOT IN ('pg_catalog', 'information_schema')"
        ),
        DbEngine::MySql => format!(
            "SELECT table_schema AS {sch}, table_name AS {tbl} FROM information_schema.tables \
             WHERE table_schema NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys')"
        ),
        DbEngine::Mssql => format!(
            "SELECT s.name AS {sch}, t.name AS {tbl} FROM sys.tables t \
             JOIN sys.schemas s ON s.schema_id = t.schema_id"
        ),
        DbEngine::Oracle => format!(
            "SELECT o.owner AS {sch}, o.object_name AS {tbl} FROM all_objects o \
             JOIN all_users u ON u.username = o.owner \
             WHERE u.oracle_maintained = 'N' AND o.object_type IN ('TABLE', 'VIEW')"
        ),
        DbEngine::ClickHouse => {
            format!("SELECT database AS {sch}, name AS {tbl} FROM system.tables")
        }
        DbEngine::Exasol => {
            format!("SELECT TABLE_SCHEMA AS {sch}, TABLE_NAME AS {tbl} FROM EXA_ALL_TABLES")
        }
        // The catalog warehouses keep one information_schema per catalog.
        DbEngine::Trino | DbEngine::Databricks | DbEngine::Snowflake => {
            let info = match catalog {
                Some(c) => format!("{}.information_schema.tables", q(c)),
                None => "information_schema.tables".to_string(),
            };
            format!(
                "SELECT table_schema AS {sch}, table_name AS {tbl} FROM {info} \
                 WHERE LOWER(table_schema) <> 'information_schema'"
            )
        }
        DbEngine::Athena | DbEngine::BigQuery | DbEngine::Cassandra | DbEngine::MongoDb | DbEngine::Elasticsearch | DbEngine::OpenSearch | DbEngine::DynamoDb | DbEngine::CosmosDb | DbEngine::Firestore => return None,
    })
}
