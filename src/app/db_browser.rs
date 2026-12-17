//! Sidebar live-database browser: list schemas/tables of saved DB connections
//! and open a table into a read-only tab, all on background workers so the
//! egui update thread never blocks on the network. Mirrors
//! [`super::cloud_browser`]: shared `Arc<Mutex<_>>` state the workers write
//! and the panel reads each frame, plus a per-frame drain of finished loads
//! (`drain_db_pending_open`). Secrets resolve *inside* the worker because the
//! IAM/AD auth modes shell out to the aws/az CLIs, which blocks.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use eframe::egui;

use dbmaster::db::{self, DbConnection, DbEngine};

#[path = "../db/catalogue_inventory.rs"]
mod catalogue_inventory;

#[path = "db_catalog_search.rs"]
mod catalog_search;
use dbmaster::ui::settings::db_secrets::{get_db_secret, get_ssh_secret};
use dbmaster::ui::tree_filter::{self, SearchSlot, TreeSearch};

use super::cloud_browser::SignInState;
use super::file_io::open_order::Open;
use super::state::{DbOrigin, OctaApp};

/// (connection id, path) key into the listings cache. The path is a
/// [`PATH_SEP`]-joined list of the node's parts below the connection root:
/// `""` is the root, `"cat"` a catalog's schemas, `"cat\x1fsch"` a schema's
/// tables. Two-level engines never have a catalog part.
pub(crate) type ConnSchema = (String, String);

/// Separator between path parts in a node key's second element. The unit
/// separator cannot occur in a real identifier.
const PATH_SEP: char = '\u{1f}';

/// Split a node path into its parts (`""` -> empty).
pub(crate) fn split_path(path: &str) -> Vec<&str> {
    if path.is_empty() {
        Vec::new()
    } else {
        path.split(PATH_SEP).collect()
    }
}

/// Join path parts into a node key's second element.
pub(crate) fn join_path(parts: &[&str]) -> String {
    parts.join(&PATH_SEP.to_string())
}

/// Tag every loaded row `0..n` and snapshot it as the write-back baseline:
/// the diff-based write-back pairs `rows[i]` with `row_tags[i]`. A writable
/// tab gets it when it opens, when a sort or filter re-queries it, and after
/// a save.
pub(crate) fn baseline_db_meta(
    table: &mut dbmaster::data::DataTable,
    table_name: &str,
    schema: &str,
) {
    let original: std::collections::HashMap<i64, Vec<dbmaster::data::CellValue>> = table
        .rows
        .iter()
        .enumerate()
        .map(|(i, r)| (i as i64, r.clone()))
        .collect();
    table.db_meta = Some(dbmaster::data::DbRowMeta {
        table_name: table_name.to_string(),
        schema: Some(schema.to_string()),
        row_tags: (0..table.rows.len()).map(|i| Some(i as i64)).collect(),
        original,
        original_columns: table.columns.iter().map(|c| c.name.clone()).collect(),
    });
}

/// Cached state of one expanded node's listing.
#[derive(Clone)]
pub(crate) enum DbListState {
    Loading,
    /// The connection root of a `has_catalogs` engine: its catalogs.
    Catalogs(Vec<String>),
    /// The connection root (two-level engine) or one catalog: its schemas.
    Schemas(Vec<String>),
    /// One schema: its tables (and views).
    Tables(Vec<String>),
    Error(String),
    /// The listing failed because no token could be had, and a browser
    /// sign-in would give one: the error, shown beside a Sign in button.
    NeedsSignIn(String),
}

/// Turns a listing node that is still `Loading` when its worker ends into an
/// error, so a panicking worker cannot leave the node spinning for the rest of
/// the session. A no-op on the normal path, where the result is already in.
struct ListingGuard {
    listings: Arc<Mutex<HashMap<ConnSchema, DbListState>>>,
    key: ConnSchema,
}

impl Drop for ListingGuard {
    fn drop(&mut self) {
        if let Ok(mut m) = self.listings.lock()
            && matches!(m.get(&self.key), Some(DbListState::Loading))
        {
            m.insert(
                self.key.clone(),
                DbListState::Error(dbmaster::i18n::t("gui.listing_unfinished")),
            );
        }
    }
}

/// A finished table load waiting to be opened on the main thread (workers
/// must not touch tabs/egui), or a load that failed.
pub(crate) enum DbOpenResult {
    Ready {
        connector_tag: super::db_conn_cache::ConnectorTag,
        /// Boxed: a `DataTable` inline would dwarf the `Failed` variant.
        table: Box<dbmaster::data::DataTable>,
        label: String,
        conn_id: String,
        /// Catalog for three-level engines, else None.
        catalog: Option<String>,
        schema: String,
        table_name: String,
        /// Primary-key column names (ordinal order); empty = none found.
        identity: Option<dbmaster::db::write_back::RowIdentity>,
        /// The documents the rows came from (MongoDB), shown in the JSON view.
        documents: Option<serde_json::Value>,
        open: Open,
    },
    /// A finished table-metadata load ("Show metadata..."): opened as a plain
    /// read-only detached tab (no db_origin, no PK, not editable).
    MetadataReady {
        table: Box<dbmaster::data::DataTable>,
        label: String,
        open: Open,
    },
    Failed(String),
}

#[path = "db_catalog_match.rs"]
pub(super) mod catalog_match;

/// One table a deep search found.
#[derive(Debug, Clone)]
pub(crate) struct DbHit {
    pub(crate) conn_id: String,
    pub(crate) conn_name: String,
    pub(crate) catalog: Option<String>,
    pub(crate) schema: String,
    pub(crate) table: String,
}

fn sort_catalogue_hits(hits: &mut [DbHit], query: &str, terms: &[catalog_match::Term]) {
    hits.sort_by_cached_key(|hit| {
        let table = hit.table.to_lowercase();
        (
            catalog_match::rank(
                terms,
                [
                    &hit.conn_name,
                    hit.catalog.as_deref().unwrap_or(""),
                    &hit.schema,
                    &hit.table,
                ],
                query,
            ),
            hit.conn_name.to_lowercase(),
            hit.catalog.as_ref().map(|s| s.to_lowercase()),
            hit.schema.to_lowercase(),
            table,
            hit.conn_id.clone(),
            hit.catalog.clone(),
            hit.schema.clone(),
            hit.table.clone(),
        )
    });
}

/// How many schemas one deep search lists tables for before it stops. A
/// warehouse can hold thousands, and each is a round trip.
const SEARCH_MAX_SCHEMAS: usize = 500;

/// Database search keeps its source notice beside the shared hit list, under
/// the same lock and run token. The Cloud sidebar does not use this state.
#[derive(Default)]
pub(crate) struct DbSearchSlot {
    slot: SearchSlot<DbHit>,
    warning: Option<String>,
}

impl DbSearchSlot {
    pub(crate) fn state(&self) -> &TreeSearch<DbHit> {
        &self.slot.state
    }

    pub(crate) fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }

    fn start(&mut self, query: &str) -> Arc<AtomicBool> {
        self.warning = None;
        self.slot.start(query)
    }

    fn finish(
        &mut self,
        run: &Arc<AtomicBool>,
        hits: Vec<DbHit>,
        stopped_at: Option<usize>,
        incomplete: Vec<usize>,
    ) {
        // SearchSlot raises the old flag on both cancellation and replacement.
        // Check it under the lock before writing either half of the result.
        if run.load(Ordering::Relaxed) {
            return;
        }
        let warning = (!incomplete.is_empty()).then(|| {
            format!(
                "{}: {}",
                dbmaster::i18n::t("search.scan_failed"),
                incomplete
                    .iter()
                    .map(|n| format!("#{n}"))
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        });
        let (state, warning) = match warning {
            Some(mut message) if hits.is_empty() => {
                if let Some(n) = stopped_at {
                    message.push('\n');
                    message.push_str(
                        &dbmaster::i18n::t("treesearch.truncated").replace("{n}", &n.to_string()),
                    );
                }
                (TreeSearch::Failed(message), None)
            }
            warning => (TreeSearch::Done { hits, stopped_at }, warning),
        };
        self.slot.finish(run, state);
        self.warning = warning;
    }

    pub(crate) fn cancel(&mut self) {
        self.warning = None;
        self.slot.cancel();
    }

    pub(crate) fn forget_unless(&mut self, query: &str) {
        if self.slot.query != query {
            self.cancel();
        }
    }
}

pub(crate) struct DbBrowserState {
    /// Whether the sidebar's Databases section is shown.
    pub(crate) visible: bool,
    /// Cached per-node listings, written by list workers.
    pub(crate) listings: Arc<Mutex<HashMap<ConnSchema, DbListState>>>,
    /// Which nodes the user has expanded (connection roots + schemas).
    pub(crate) expanded: HashSet<ConnSchema>,
    /// Finished/failed table loads, drained on the main thread per frame.
    pub(crate) pending_open: Arc<Mutex<Vec<DbOpenResult>>>,
    /// The search box's text.
    pub(crate) search_query: String,
    /// The deep search, written by its worker.
    pub(crate) search: Arc<Mutex<DbSearchSlot>>,
    /// Browser sign-ins started from the sidebar, by connection id.
    pub(crate) sign_in: Arc<Mutex<HashMap<String, SignInState>>>,
}

impl Default for DbBrowserState {
    fn default() -> Self {
        Self {
            visible: false,
            listings: Arc::new(Mutex::new(HashMap::new())),
            expanded: HashSet::new(),
            pending_open: Arc::new(Mutex::new(Vec::new())),
            search_query: String::new(),
            search: Arc::new(Mutex::new(DbSearchSlot::default())),
            sign_in: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

/// Whether a listing that failed on `conn` failed for want of a token that a
/// browser sign-in would give: no valid cached sign-in, and for Azure AD /
/// GCP IAM the vendor CLI has no token either. Asked only after a failure,
/// since it runs the token command once more.
fn needs_browser_signin(conn: &DbConnection, secret: Option<&str>) -> bool {
    use dbmaster::db::auth::{
        PasswordResolution, browser_signin_offered, cached_browser_token,
        resolve_password_with_cache,
    };
    browser_signin_offered(conn)
        && matches!(
            resolve_password_with_cache(
                conn,
                secret,
                cached_browser_token(&conn.id).as_ref(),
                true
            ),
            Ok(PasswordResolution::NeedsBrowserSignin)
        )
}

impl OctaApp {
    pub(crate) fn toggle_db_browser(&mut self) {
        self.db_browser.visible = !self.db_browser.visible;
    }

    pub(crate) fn find_db_conn(&self, conn_id: &str) -> Option<DbConnection> {
        self.settings
            .db_connections
            .iter()
            .find(|c| c.id == conn_id)
            .cloned()
    }

    /// Expand (and lazily list) or collapse a database node.
    pub(crate) fn toggle_db_node(&mut self, ctx: &egui::Context, conn_id: String, schema: String) {
        let key = (conn_id.clone(), schema.clone());
        if self.db_browser.expanded.contains(&key) {
            self.db_browser.expanded.remove(&key);
            return;
        }
        self.db_browser.expanded.insert(key.clone());
        let cached = self
            .db_browser
            .listings
            .lock()
            .map(|m| m.contains_key(&key))
            .unwrap_or(false);
        if !cached {
            self.start_db_list(ctx, conn_id, schema);
        }
    }

    /// Drop a connection's cached listings, collapse its schemas, and re-list
    /// its root (Refresh button).
    pub(crate) fn refresh_db_conn(&mut self, ctx: &egui::Context, conn_id: String) {
        if let Ok(mut m) = self.db_browser.listings.lock() {
            m.retain(|(c, _), _| c != &conn_id);
        }
        self.db_browser
            .expanded
            .retain(|(c, s)| c != &conn_id || s.is_empty());
        self.db_browser
            .expanded
            .insert((conn_id.clone(), String::new()));
        self.start_db_list(ctx, conn_id, String::new());
    }

    /// Populate a node's listing if nobody has yet, without touching the
    /// sidebar's expansion state. The SQL panel's attach menu uses this to get
    /// a connection's catalogs off the same cache and the same worker the
    /// sidebar uses, rather than blocking the interface thread on the network.
    pub(crate) fn ensure_db_listing(
        &mut self,
        ctx: &egui::Context,
        conn_id: String,
        schema: String,
    ) {
        let key = (conn_id.clone(), schema.clone());
        let cached = self
            .db_browser
            .listings
            .lock()
            .map(|m| m.contains_key(&key))
            .unwrap_or(false);
        if !cached {
            self.start_db_list(ctx, conn_id, schema);
        }
    }

    fn start_db_list(&mut self, ctx: &egui::Context, conn_id: String, schema: String) {
        let Some(conn) = self.find_db_conn(&conn_id) else {
            return;
        };
        let settings = self.settings.clone();
        let key = (conn_id, schema.clone());
        let listings = self.db_browser.listings.clone();
        if let Ok(mut m) = listings.lock() {
            m.insert(key.clone(), DbListState::Loading);
        }
        let ctx = ctx.clone();
        let cache = self.db_conn_cache.clone();
        std::thread::spawn(move || {
            // A panicking worker would leave this node on `Loading` forever:
            // the expand path only starts a worker when the key is absent, so
            // collapsing and re-expanding never retries.
            let _guard = ListingGuard {
                listings: listings.clone(),
                key: key.clone(),
            };
            let secret = get_db_secret(&conn.id, &settings);
            let ssh_secret = get_ssh_secret(&conn.id, &settings);
            let result = cache.with_conn(&conn, secret.as_deref(), ssh_secret.as_deref(), |c| {
                let parts = split_path(&schema);
                let state = if conn.engine.has_catalogs() {
                    match parts.as_slice() {
                        [] => DbListState::Catalogs(c.list_catalogs()?),
                        [cat] => DbListState::Schemas(c.list_schemas(Some(cat))?),
                        [cat, sch] => DbListState::Tables(c.list_tables(Some(cat), sch)?),
                        _ => DbListState::Error(dbmaster::i18n::t("gui.bad_tree_depth")),
                    }
                } else {
                    match parts.as_slice() {
                        [] => DbListState::Schemas(c.list_schemas(None)?),
                        [sch] => DbListState::Tables(c.list_tables(None, sch)?),
                        _ => DbListState::Error(dbmaster::i18n::t("gui.bad_tree_depth")),
                    }
                };
                Ok(state)
            });
            let state = result.unwrap_or_else(|e| {
                let msg = format!("{e:#}");
                if needs_browser_signin(&conn, secret.as_deref()) {
                    DbListState::NeedsSignIn(msg)
                } else {
                    DbListState::Error(msg)
                }
            });
            if let Ok(mut m) = listings.lock() {
                m.insert(key, state);
            }
            ctx.request_repaint();
        });
    }

    /// Sign a connection in through the browser from the sidebar, on a
    /// worker; `drain_db_sign_ins` lists it again once that worked.
    pub(crate) fn db_sign_in(&mut self, ctx: &egui::Context, conn_id: String) {
        let Some(conn) = self.find_db_conn(&conn_id) else {
            return;
        };
        let client_secret = get_db_secret(&conn.id, &self.settings);
        let status = self.db_browser.sign_in.clone();
        if let Ok(mut m) = status.lock() {
            m.insert(conn_id.clone(), SignInState::InProgress);
        }
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let state = match db::auth::browser_signin(&conn, client_secret.as_deref()) {
                Ok(()) => SignInState::Done,
                Err(e) => SignInState::Failed(e),
            };
            if let Ok(mut m) = status.lock() {
                m.insert(conn_id, state);
            }
            ctx.request_repaint();
        });
    }

    /// Once per frame: list every connection whose sidebar sign-in just
    /// worked again, on a fresh connection.
    pub(crate) fn drain_db_sign_ins(&mut self, ctx: &egui::Context) {
        let done: Vec<String> = {
            let Ok(mut m) = self.db_browser.sign_in.lock() else {
                return;
            };
            let done: Vec<String> = m
                .iter()
                .filter(|(_, s)| matches!(s, SignInState::Done))
                .map(|(k, _)| k.clone())
                .collect();
            for k in &done {
                m.remove(k);
            }
            done
        };
        for conn_id in done {
            self.db_conn_cache.invalidate(&conn_id);
            self.refresh_db_conn(ctx, conn_id);
        }
    }

    /// Search catalogue paths under the expanded connections, on a worker. Only expanded
    /// connections: listing one means connecting to it, and a connection the
    /// user has not opened may well ask for a sign-in.
    pub(crate) fn start_db_search(&mut self, ctx: &egui::Context) {
        let query = self.db_browser.search_query.clone();
        let Some(needle) = tree_filter::needle(&query) else {
            return;
        };
        let conns: Vec<_> = self
            .settings
            .db_connections
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                self.db_browser
                    .expanded
                    .contains(&(c.id.clone(), String::new()))
                    // Not drawn, so not searched either.
                    && !self.settings.hidden_in_sidebar.contains(&super::sidebar_hidden::key(
                        super::sidebar_hidden::Kind::Db,
                        &c.id,
                    ))
            })
            .map(|(i, conn)| (i + 1, conn.clone()))
            .collect();
        let slot = self.db_browser.search.clone();
        let Ok(mut s) = slot.lock() else {
            return;
        };
        let stop = s.start(&query);
        if conns.is_empty() {
            s.slot.state = TreeSearch::Failed(dbmaster::i18n::t("treesearch.need_expand"));
            return;
        }
        drop(s);
        let settings = self.settings.clone();
        let cache = self.db_conn_cache.clone();
        let ctx = ctx.clone();
        let task = self
            .long_tasks
            .start(dbmaster::i18n::t("notify.task_db_search"));
        std::thread::spawn(move || {
            let _task = task;
            let mut hits = Vec::new();
            let mut incomplete = Vec::new();
            let mut schemas_seen = 0usize;
            let mut stopped_at = None;
            let terms = catalog_match::Term::parse(&needle);
            for (number, conn) in &conns {
                if stopped_at.is_some() || stop.load(Ordering::Relaxed) {
                    break;
                }
                let (secret, ssh_secret) = if conn.engine.is_file() {
                    (None, None)
                } else {
                    (
                        get_db_secret(&conn.id, &settings),
                        get_ssh_secret(&conn.id, &settings),
                    )
                };
                let walked = cache.with_conn(conn, secret.as_deref(), ssh_secret.as_deref(), |c| {
                    catalog_search::scan(c, conn, &terms, &stop, SEARCH_MAX_SCHEMAS - schemas_seen)
                });
                match walked {
                    Ok(scan) => {
                        hits.extend(scan.hits);
                        if scan.incomplete {
                            incomplete.push(*number);
                        }
                        schemas_seen += scan.schemas;
                        if scan.capped {
                            stopped_at = Some(schemas_seen);
                        }
                    }
                    // Even a configured display name may contain a DSN or local path.
                    Err(_) => incomplete.push(*number),
                }
            }
            sort_catalogue_hits(&mut hits, &needle, &terms);
            if let Ok(mut s) = slot.lock() {
                s.finish(&stop, hits, stopped_at, incomplete);
            }
            ctx.request_repaint();
        });
    }

    /// Claim the database-load slot for a read that is about to start, and
    /// hand the worker the three things it needs: a flag to raise on the way
    /// out, the slot to publish its cancel closure into, and the flag Cancel
    /// sets. Replacing an in-flight job is deliberate - the status bar has one
    /// spinner, so it names the most recent read.
    pub(crate) fn begin_db_load(
        &mut self,
        hint: String,
    ) -> (
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        super::sql_panel::SharedCancel,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        let job = super::state::DbLoadJob::new(hint);
        let handles = (
            job.finished.clone(),
            job.cancel.clone(),
            job.cancelled.clone(),
        );
        self.db_load_job = Some(job);
        handles
    }

    /// The database job the status bar's spinner and Cancel speak for: a
    /// table read first, else a running analysis on the server (a pushdown
    /// result tab, then a value-frequency count, then a key analysis in its
    /// dialog). Each lives in its own slot, so a sidebar open or a page
    /// scroll during a long analysis never takes the analysis' Cancel away.
    ///
    /// A table read that cannot cancel yet yields to the analysis: on the
    /// same connection it is waiting for the analysis to release the shared
    /// connector, so the analysis is what Cancel has to stop.
    pub(crate) fn busy_db_job(&self) -> Option<&super::state::DbLoadJob> {
        let analysis = self.pushdown_job.as_ref().map(|j| &j.load);
        // A value-frequency count still running on any tab's dialog.
        let vf_count = || {
            self.tabs
                .iter()
                .filter_map(|t| t.vf_server.as_ref().map(|v| &v.load))
                .find(|l| !l.finished.load(std::sync::atomic::Ordering::Relaxed))
        };
        // A key analysis still running in its dialog.
        let dialog_task = || {
            self.dialog_tasks()
                .into_iter()
                .find(|l| !l.finished.load(std::sync::atomic::Ordering::Relaxed))
        };
        self.db_load_job
            .as_ref()
            .filter(|j| j.can_cancel())
            .or(analysis)
            .or_else(vf_count)
            .or_else(dialog_task)
            .or(self.db_load_job.as_ref())
    }

    /// Stop the database read in flight. Best effort on the server (the
    /// vendor cancel may arrive after the statement finished), but the local
    /// wait always ends, which is what the user actually asked for.
    pub(crate) fn cancel_db_load(&mut self) {
        let Some(job) = self.busy_db_job() else {
            return;
        };
        job.cancel_now();
    }

    /// Retire the load slot once its worker has exited. Called once per frame
    /// from the update loop.
    pub(crate) fn drain_db_load_job(&mut self) {
        if self
            .db_load_job
            .as_ref()
            .is_some_and(|j| j.finished.load(std::sync::atomic::Ordering::Relaxed))
        {
            self.db_load_job = None;
        }
    }

    /// Load a table's first page on a worker and queue it for opening as a
    /// tab. The page is `db_page_rows`, not the streaming initial-load cap:
    /// that cap sizes a local file read, and the same number over a database
    /// connection is megabytes of JSON (Databricks refuses a result over
    /// 25 MiB outright). Further pages arrive from `central_panel`'s
    /// scroll-to-load-more path, the same way a large file's do.
    pub(crate) fn open_db_table(
        &mut self,
        ctx: &egui::Context,
        conn_id: String,
        catalog: Option<String>,
        schema: String,
        table_name: String,
    ) {
        let Some(conn) = self.find_db_conn(&conn_id) else {
            return;
        };
        let label = format!("{table_name} @ {}", conn.name);
        let settings = self.settings.clone();
        let pending = self.db_browser.pending_open.clone();
        let ctx = ctx.clone();
        self.status_message = Some((
            format!("{} {label}", dbmaster::i18n::t("db.loading")),
            std::time::Instant::now(),
        ));
        let cache = self.db_conn_cache.clone();
        let (finished, cancel_slot, cancelled) =
            self.begin_db_load(format!("{} {label}", dbmaster::i18n::t("db.loading")));
        let open = self.begin_open(&super::refresh::db_source(
            &conn_id,
            catalog.as_deref(),
            &schema,
            &table_name,
        ));
        std::thread::spawn(move || {
            let _finished = crate::app::flag_guard::FlagOnDrop::new(finished, true);
            let result = (|| -> anyhow::Result<(
                dbmaster::data::DataTable,
                Option<dbmaster::db::write_back::RowIdentity>,
                Option<serde_json::Value>,
                super::db_conn_cache::ConnectorTag,
            )> {
                let secret = get_db_secret(&conn.id, &settings);
                let ssh_secret = get_ssh_secret(&conn.id, &settings);
                let page_rows = settings.db_page_size();
                let sql = db::select_sample_sql(
                    conn.engine,
                    catalog.as_deref(),
                    &schema,
                    &table_name,
                    page_rows,
                );
                let ((mut table, identity, documents), connector_tag) = cache.with_tagged(&conn, secret.as_deref(), ssh_secret.as_deref(), |c| {
                    // `with_conn` retries a cached connector once to heal a
                    // dead socket. After a Cancel that retry would silently
                    // re-run the statement the user just stopped, so refuse
                    // the second attempt outright.
                    if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
                        anyhow::bail!("{}", dbmaster::i18n::t("db.load_cancelled"));
                    }
                    if let Ok(mut slot) = cancel_slot.lock() {
                        *slot = c.cancel_handle();
                    }
                    let (table, documents) = c.query_with_documents(&sql)?;
                    // Best effort: without one the tab opens read-only.
                    let pk_cols = db::row_key(c, catalog.as_deref(), &schema, &table_name);
                    // A key when the server guarantees one. Failing that,
                    // and only on engines whose plain UPDATE edits one row,
                    // fall back to matching every column of the baseline row -
                    // safe because `apply_write_back` then refuses any
                    // statement that did not touch exactly one row.
                    let identity = if !pk_cols.is_empty() {
                        Some(dbmaster::db::write_back::RowIdentity::Key(pk_cols))
                    } else if conn.engine.supports_row_update() && !table.columns.is_empty() {
                        Some(dbmaster::db::write_back::RowIdentity::FullRow(
                            table.columns.iter().map(|c| c.name.clone()).collect(),
                        ))
                    } else {
                        None
                    };
                    Ok((table, identity, documents))
                })?;
                // A page that came back exactly full may have more behind
                // it. `total_rows` is read only as a "more may exist" flag
                // (the status bar prints the loaded count with a `+`), so an
                // exact server-side count is neither needed nor worth a
                // second query.
                if table.rows.len() >= page_rows {
                    table.total_rows = Some(table.rows.len());
                }
                // A writable tab needs row identity for the diff-based
                // write-back: tag every loaded row and snapshot it as the
                // baseline (same shape as the SQLite/DuckDB file readers).
                if conn.allow_writes && identity.is_some() {
                    baseline_db_meta(&mut table, &table_name, &schema);
                }
                Ok((table, identity, documents, connector_tag))
            })();
            let item = match result {
                Ok((table, identity, documents, connector_tag)) => DbOpenResult::Ready {
                    connector_tag,
                    table: Box::new(table),
                    label,
                    conn_id,
                    catalog,
                    schema,
                    table_name,
                    identity,
                    documents,
                    open,
                },
                Err(e) => DbOpenResult::Failed(format!(
                    "{} {label}: {e:#}",
                    dbmaster::i18n::t("db.open_failed")
                )),
            };
            if let Ok(mut p) = pending.lock() {
                p.push(item);
            }
            ctx.request_repaint();
        });
    }

    /// Load a table's metadata (columns + table details) on a worker and queue
    /// it for opening as a plain read-only tab. Mirrors `open_db_table` but runs
    /// the engine's `table_metadata_sql` and carries no row identity.
    pub(crate) fn open_db_metadata(
        &mut self,
        ctx: &egui::Context,
        conn_id: String,
        catalog: Option<String>,
        schema: String,
        table_name: String,
    ) {
        let Some(conn) = self.find_db_conn(&conn_id) else {
            return;
        };
        let label = format!(
            "{table_name} {} @ {}",
            dbmaster::i18n::t("db.metadata_label"),
            conn.name
        );
        let settings = self.settings.clone();
        let pending = self.db_browser.pending_open.clone();
        let ctx = ctx.clone();
        self.status_message = Some((
            format!("{} {label}", dbmaster::i18n::t("db.loading")),
            std::time::Instant::now(),
        ));
        let cache = self.db_conn_cache.clone();
        let task = self
            .long_tasks
            .start(dbmaster::i18n::t("notify.task_db_metadata"));
        let open = self.begin_open("");
        std::thread::spawn(move || {
            let _task = task;
            let secret = get_db_secret(&conn.id, &settings);
            let ssh_secret = get_ssh_secret(&conn.id, &settings);
            let result = cache.with_conn(&conn, secret.as_deref(), ssh_secret.as_deref(), |c| {
                c.describe_table(catalog.as_deref(), &schema, &table_name)
            });
            let item = match result {
                Ok(table) => DbOpenResult::MetadataReady {
                    table: Box::new(table),
                    label,
                    open,
                },
                Err(e) => DbOpenResult::Failed(format!(
                    "{} {label}: {e:#}",
                    dbmaster::i18n::t("db.open_failed")
                )),
            };
            if let Ok(mut p) = pending.lock() {
                p.push(item);
            }
            ctx.request_repaint();
        });
    }

    /// Open any table loads that finished since last frame. Runs on the main
    /// thread (touches tabs/egui); called from the update loop.
    pub(crate) fn drain_db_pending_open(&mut self) {
        let drained: Vec<DbOpenResult> = {
            let Ok(mut p) = self.db_browser.pending_open.lock() else {
                return;
            };
            if p.is_empty() {
                return;
            }
            std::mem::take(&mut *p)
        };
        for item in drained {
            match &item {
                DbOpenResult::Ready { open, .. } | DbOpenResult::MetadataReady { open, .. } => {
                    self.place_open(*open, |app| app.place_db_result(item))
                }
                DbOpenResult::Failed(_) => self.place_db_result(item),
            }
        }
    }

    fn place_db_result(&mut self, item: DbOpenResult) {
        match item {
            DbOpenResult::Ready {
                table,
                label,
                conn_id,
                catalog,
                schema,
                table_name,
                identity,
                documents,
                connector_tag,
                open: _,
            } => {
                let mut new_tab = super::state::TabState::new(self.settings.default_search_mode);
                new_tab.table = *table;
                let engine = self.find_db_conn(&conn_id).map(|c| c.engine);
                new_tab.variant_columns = new_tab
                    .table
                    .columns
                    .iter()
                    .filter(|c| dbmaster::data::is_variant_type(&c.data_type))
                    .map(|c| c.name.clone())
                    .collect();
                new_tab.custom_tab_label = Some(label);
                // Queries on this tab go to the server by default, in its
                // own language, except where it has none: Firestore's tab
                // is queried locally, as the table it shows.
                new_tab.sql_target = engine
                    .is_none_or(|e| e.query_language().is_some())
                    .then(|| conn_id.clone());
                // Documents open in the JSON view, as a `.json` file does;
                // View switches to the table.
                if let Some(docs) = documents {
                    new_tab.show_documents(docs);
                }
                let origin = DbOrigin {
                    conn_id,
                    catalog,
                    schema,
                    table: table_name,
                    identity,
                };
                // Note explaining the tab's editability: writable by a
                // key -> none; writable only by matching whole rows ->
                // say so, because that has a ceiling the user has to know
                // about; connection read-only or no way to address a row
                // -> why it stays locked.
                //
                // A status message, not the tab's banner. It reports what
                // just happened when a tab opened, which is what every
                // other such report in the app is, so it gets that look,
                // that dismiss button, that hover pause and the one
                // lifetime in Settings > Appearance rather than a second
                // style that sits there until clicked.
                let writable = self.db_origin_writable(&origin);
                let full_row = matches!(
                    origin.identity,
                    Some(dbmaster::db::write_back::RowIdentity::FullRow(_))
                );
                let conn_allows = self
                    .settings
                    .db_connections
                    .iter()
                    .any(|c| c.id == origin.conn_id && c.allow_writes);
                let note = if writable && full_row {
                    Some(dbmaster::i18n::t("db.tab_full_row_note"))
                } else if writable {
                    None
                } else if engine.is_some_and(|e| !e.edits_rows()) {
                    Some(
                        dbmaster::i18n::t("db.tab_engine_readonly_note")
                            .replace("{engine}", engine.map_or("", |e| e.label())),
                    )
                } else if conn_allows {
                    Some(dbmaster::i18n::t("db.tab_no_pk_note"))
                } else {
                    Some(dbmaster::i18n::t("db.tab_readonly_note"))
                };
                if let Some(note) = note {
                    self.status_message = Some((note, std::time::Instant::now()));
                }
                if self.take_reload_slot(&super::refresh::db_source(
                    &origin.conn_id,
                    origin.catalog.as_deref(),
                    &origin.schema,
                    &origin.table,
                )) == super::refresh::ReloadSlot::Dropped
                {
                    return;
                }
                // Recent databases. The name is resolved now because a
                // menu entry rendered from a deleted connection should
                // still say where it used to point.
                let conn_name = self
                    .find_db_conn(&origin.conn_id)
                    .map(|c| c.name)
                    .unwrap_or_else(|| origin.conn_id.clone());
                self.add_recent_db(dbmaster::recent::RecentDbEntry {
                    conn_id: origin.conn_id.clone(),
                    conn_name,
                    catalog: origin.catalog.clone(),
                    schema: origin.schema.clone(),
                    table: origin.table.clone(),
                });
                new_tab.db_origin = Some(origin);
                new_tab.db_connector_tag = Some(connector_tag);

                let here = new_tab.db_origin.as_ref().map(|o| {
                    dbmaster::data::multi_search::HitOrigin::Db {
                        conn_id: o.conn_id.clone(),
                        catalog: o.catalog.clone(),
                        schema: o.schema.clone(),
                        table: o.table.clone(),
                    }
                });
                if let Some((_, find)) = self
                    .pending_db_search
                    .take_if(|(wanted, _)| Some(&*wanted) == here.as_ref())
                {
                    new_tab.search_text = find.text;
                    new_tab.search_mode = find.mode;
                    new_tab.filter_dirty = true;
                }
                // Arm the scroll-to-load-more path, the same four fields
                // the file open sets (`file_io::mod`). `total_rows` is
                // what the worker set above, so a table that fitted in one
                // page leaves this off.
                if new_tab.table.total_rows.is_some()
                    && !engine.is_some_and(|e| e.stores_documents())
                {
                    new_tab.bg_can_load_more = true;
                    new_tab.bg_row_buffer = None;
                    new_tab
                        .bg_loading_done
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    new_tab
                        .bg_file_exhausted
                        .store(false, std::sync::atomic::Ordering::Relaxed);
                }
                self.open_db_result_tab(new_tab);
            }
            DbOpenResult::MetadataReady { table, label, .. } => {
                let mut new_tab = super::state::TabState::new(self.settings.default_search_mode);
                new_tab.table = *table;
                new_tab.custom_tab_label = Some(label);
                self.open_db_result_tab(new_tab);
            }
            DbOpenResult::Failed(msg) => {
                self.fail_reload("db:");
                self.status_message = Some((msg, std::time::Instant::now()));
            }
        }
    }

    /// Place a finished DB result tab: reuse the active tab when it is
    /// completely blank (the tab Octa starts with), else push a new one.
    fn open_db_result_tab(&mut self, new_tab: super::state::TabState) {
        self.push_result_tab(new_tab);
    }
}

#[cfg(test)]
#[path = "db_browser_tests.rs"]
mod tests;
