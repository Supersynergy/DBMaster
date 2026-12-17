//! Process-lifetime cache of live database connectors, keyed by connection
//! id. Before this cache every sidebar expansion, table open and server
//! query paid a full TCP + TLS + auth handshake (`db::connect` per call),
//! which made browsing two servers in parallel feel sluggish. One connector
//! per connection id, one operation at a time per connection (the inner
//! Mutex); different connections run in parallel. Workers clone the cache
//! (cheap, `Arc`-backed); the Settings dialog clears it on Apply so edited
//! or deleted connections never reuse a stale connector.
//!
//! ponytail: one connector per connection id, so two operations on the SAME
//! connection serialise; upgrade to a small per-id pool if that ever hurts.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use dbmaster::db::{DbConnection, DbConnector};

pub(crate) type SharedConnector = Arc<Mutex<Box<dyn DbConnector>>>;

/// Identity of the actual connector which delivered a query, not a settings id.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ConnectorTag(pub(crate) u64);

#[derive(Clone)]
struct CachedConnector {
    config: DbConnection,
    shared: SharedConnector,
    tag: ConnectorTag,
}

#[derive(Default)]
struct CacheState {
    generation: u64,
    entries: HashMap<String, CachedConnector>,
}

type ConnectFn = dyn Fn(&DbConnection, Option<&str>, Option<&str>) -> anyhow::Result<Box<dyn DbConnector>>
    + Send
    + Sync;

#[derive(Clone)]
pub(crate) struct DbConnCache {
    inner: Arc<Mutex<CacheState>>,
    /// Connection factory; `db::connect` in production, injectable in tests.
    connect_fn: Arc<ConnectFn>,
}

impl Default for DbConnCache {
    fn default() -> Self {
        Self {
            inner: Arc::default(),
            connect_fn: Arc::new(dbmaster::db::connect),
        }
    }
}

impl DbConnCache {
    /// The cached connector for `conn.id`, connecting when absent. The bool
    /// says whether it came from the cache, i.e. whether a failure may just
    /// be a stale TCP connection worth one reconnect.
    pub(crate) fn get_or_connect(
        &self,
        conn: &DbConnection,
        secret: Option<&str>,
        ssh_secret: Option<&str>,
    ) -> anyhow::Result<(SharedConnector, bool)> {
        let (entry, was_cached) = self.get_tagged(conn, secret, ssh_secret)?;
        Ok((entry.shared, was_cached))
    }

    fn get_tagged(
        &self,
        conn: &DbConnection,
        secret: Option<&str>,
        ssh_secret: Option<&str>,
    ) -> anyhow::Result<(CachedConnector, bool)> {
        let generation = {
            let state = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(entry) = state
                .entries
                .get(&conn.id)
                .filter(|entry| entry.config == *conn)
            {
                return Ok((entry.clone(), true));
            }
            state.generation
        };
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let fresh = CachedConnector {
            config: conn.clone(),
            shared: Arc::new(Mutex::new((self.connect_fn)(conn, secret, ssh_secret)?)),
            tag: ConnectorTag(NEXT.fetch_add(1, Ordering::Relaxed)),
        };
        if let Ok(mut state) = self.inner.lock()
            && state.generation == generation
        {
            state.entries.insert(conn.id.clone(), fresh.clone());
        }
        Ok((fresh, false))
    }

    pub(crate) fn current_tag(&self, conn: &DbConnection) -> Option<ConnectorTag> {
        let state = self.inner.lock().ok()?;
        state
            .entries
            .get(&conn.id)
            .filter(|entry| entry.config == *conn)
            .map(|entry| entry.tag)
    }

    /// Run `f` on the (possibly cached) connector. When a CACHED connector
    /// fails, drop it, reconnect once and retry `f` once - this heals dead
    /// TCP connections (server restart, idle timeout) transparently. A
    /// failure on a freshly connected connector returns as-is.
    ///
    /// ponytail: the retry re-sends the statement; safe because a failed
    /// statement did not apply, and the write-back path is one transaction.
    pub(crate) fn with_conn<T>(
        &self,
        conn: &DbConnection,
        secret: Option<&str>,
        ssh_secret: Option<&str>,
        f: impl FnMut(&mut dyn DbConnector) -> anyhow::Result<T>,
    ) -> anyhow::Result<T> {
        self.with_tagged(conn, secret, ssh_secret, f)
            .map(|(value, _)| value)
    }

    pub(crate) fn with_tagged<T>(
        &self,
        conn: &DbConnection,
        secret: Option<&str>,
        ssh_secret: Option<&str>,
        mut f: impl FnMut(&mut dyn DbConnector) -> anyhow::Result<T>,
    ) -> anyhow::Result<(T, ConnectorTag)> {
        let (entry, was_cached) = self.get_tagged(conn, secret, ssh_secret)?;
        let res = f(lock_connector(&entry.shared).as_mut());
        match res {
            Err(_) if was_cached => {
                if let Ok(mut state) = self.inner.lock()
                    && state
                        .entries
                        .get(&conn.id)
                        .is_some_and(|cached| cached.tag == entry.tag)
                {
                    state.entries.remove(&conn.id);
                }
                let (entry, _) = self.get_tagged(conn, secret, ssh_secret)?;
                f(lock_connector(&entry.shared).as_mut()).map(|value| (value, entry.tag))
            }
            other => other.map(|value| (value, entry.tag)),
        }
    }

    /// Drop one connection's cached connector (e.g. after an error).
    pub(crate) fn invalidate(&self, conn_id: &str) {
        if let Ok(mut m) = self.inner.lock() {
            m.entries.remove(conn_id);
        }
    }

    /// Drop every cached connector (Settings apply: connections may have
    /// been edited, deleted, or had their secret changed).
    pub(crate) fn clear(&self) {
        if let Ok(mut m) = self.inner.lock() {
            m.entries.clear();
            m.generation = m.generation.wrapping_add(1);
        }
    }
}

/// Lock a shared connector, shrugging off poisoning: a panic on another
/// worker mid-operation leaves the connector suspect, but every caller
/// either retries through `with_conn` or surfaces the error anyway.
pub(crate) fn lock_connector(
    shared: &SharedConnector,
) -> std::sync::MutexGuard<'_, Box<dyn DbConnector>> {
    shared.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
#[path = "db_conn_cache_tests.rs"]
mod tests;
