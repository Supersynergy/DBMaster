//! `--mcp-log FILE`: one JSON line per tool call with the tool's name, the
//! sources it was pointed at, how long it took and whether it succeeded.
//! Never cell contents, SQL, values or full paths: a source is recorded as
//! its file name, a saved connection or a table name only.

use std::io::Write;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Map, Value, json};

static LOG: OnceLock<Mutex<std::fs::File>> = OnceLock::new();

/// Argument names that point at a source. Everything else (queries,
/// filters, values, options) stays out of the log.
const SOURCE_KEYS: &[&str] = &[
    "path",
    "paths",
    "source",
    "sources",
    "left",
    "right",
    "inputs",
    "files",
    "connection",
    "table",
    "tables",
];

/// Open (append to) the log before the server starts. Fails if the file
/// cannot be written, so a requested audit trail is never silently absent.
pub fn open(path: &Path) -> anyhow::Result<()> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| anyhow::anyhow!("--mcp-log {}: {e}", path.display()))?;
    LOG.set(Mutex::new(file))
        .map_err(|_| anyhow::anyhow!("--mcp-log was opened twice"))
}

pub fn enabled() -> bool {
    LOG.get().is_some()
}

/// The last path segment, without a query string: `s3://b/x/sales.csv?v=2`
/// and `/home/me/sales.csv` both become `sales.csv`.
fn reference(text: &str) -> String {
    let text = text.split(['?', '#']).next().unwrap_or("");
    let name = text
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("");
    name.chars().take(120).collect()
}

/// The sources a call names, as references (see [`reference`]).
pub fn sources(arguments: Option<&Map<String, Value>>) -> Vec<String> {
    let mut out = Vec::new();
    let Some(arguments) = arguments else {
        return out;
    };
    for key in SOURCE_KEYS {
        match arguments.get(*key) {
            Some(Value::String(s)) => out.push(reference(s)),
            Some(Value::Array(items)) => out.extend(
                items
                    .iter()
                    .filter_map(|v| v.as_str().or_else(|| v.get("path")?.as_str()))
                    .map(reference),
            ),
            Some(Value::Object(o)) => {
                out.extend(o.get("path").and_then(Value::as_str).map(reference))
            }
            _ => {}
        }
    }
    out.retain(|s| !s.is_empty());
    out
}

/// One log line. `outcome` is `ok`, `error` (the tool reported a failure)
/// or `rejected` (the request itself failed, e.g. an unknown tool).
pub fn line(tool: &str, sources: &[String], took: Duration, outcome: &str, unix: u64) -> String {
    json!({
        "ts": unix,
        "tool": tool,
        "sources": sources,
        "ms": took.as_millis() as u64,
        "outcome": outcome,
    })
    .to_string()
}

pub fn record(tool: &str, sources: &[String], took: Duration, outcome: &str) {
    let Some(log) = LOG.get() else { return };
    let unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let text = line(tool, sources, took, outcome, unix);
    let Ok(mut file) = log.lock() else { return };
    // stdout is the JSON-RPC channel, so a failed write is reported on stderr.
    if let Err(e) = writeln!(file, "{text}").and_then(|()| file.flush()) {
        eprintln!("dbmaster --mcp: could not write the call log: {e}");
    }
}

#[cfg(test)]
#[path = "call_log_tests.rs"]
mod tests;
