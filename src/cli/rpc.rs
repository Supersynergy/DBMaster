//! `dbmaster --rpc '<json>'` - ask the running Octa something.
//!
//! Connects over the same token-guarded loopback channel the single-
//! instance file hand-over uses (`<config dir>/instance` holds port +
//! token). The reply is one JSON line on stdout; a refused or unanswered
//! request is an error on stderr.
//!
//! ```
//! dbmaster --rpc '{"method":"ping"}'
//! dbmaster --rpc '{"method":"tabs"}'
//! dbmaster --rpc '{"method":"enrich","params":{"tab":"@active","column":"url",
//!            "target":"live","extract":"status"}}'
//! ```

use super::OutputFormat;

pub fn run(line: &str, _format: OutputFormat) -> anyhow::Result<()> {
    let dir = dbmaster::ui::settings::AppSettings::config_dir()
        .ok_or_else(|| anyhow::anyhow!("no config directory to find the running DBMaster in"))?;
    let reply = dbmaster::single_instance::rpc(&dir, line)?;
    println!("{reply}");
    Ok(())
}
