//! `smarthistory sync HOST`: exchange command history with another
//! machine over ssh.
//!
//! A sync is a pull followed by a push, each an `export` piped into an
//! `import` (one side over ssh). Merging is idempotent (see
//! `import_history_rows`), so overlapping or repeated syncs are safe;
//! what this module adds is remembering, per peer, where the last
//! exchange in each direction stopped, so the next one sends only what
//! changed since.
//!
//! Each of those positions is a time on the clock of the machine that
//! made the export (`HistoryExport::exported_at`) and is only ever
//! compared with that machine's own timestamps, so clock skew between
//! the two machines doesn't matter.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Context;
use rusqlite::{Connection, OptionalExtension, params};

use crate::{ExportOptions, HistoryExport, apply_import, build_export, parse_time_bound};

/// Seconds a stored position is moved back before it's used, so a row
/// whose write committed just after the last export started isn't
/// skipped. Re-sending a few rows costs nothing: the merge is
/// idempotent.
const OVERLAP_SECS: i64 = 10;

/// Replaces `ssh` as the program `sync` runs (split on whitespace), e.g.
/// `ssh -o BatchMode=yes` for unattended runs.
const SSH_ENV: &str = "SMARTHISTORY_SSH";

pub(crate) struct SyncOptions {
    /// `--since`, already validated: an age or epoch seconds.
    pub since: Option<String>,
    pub push: bool,
    pub pull: bool,
    pub with_output: bool,
    pub remote_command: String,
}

/// One row per machine synced with, keyed by the HOST argument.
pub(crate) fn ensure_sync_peers_table(conn: &Connection) -> anyhow::Result<()> {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS sync_peers (
            peer TEXT PRIMARY KEY,
            peer_host TEXT,
            pulled_until INTEGER,
            pushed_until INTEGER
        )",
        [],
    )?;
    Ok(())
}

/// What's stored about one peer.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct PeerState {
    /// The peer's own host label, as its exports report it. Rows with
    /// this host aren't pushed back to it.
    peer_host: Option<String>,
    /// `exported_at` of the last pull, on the peer's clock.
    pulled_until: Option<i64>,
    /// `exported_at` of the last push, on this machine's clock.
    pushed_until: Option<i64>,
}

fn load_peer(conn: &Connection, peer: &str) -> anyhow::Result<PeerState> {
    Ok(conn
        .query_row(
            "SELECT peer_host, pulled_until, pushed_until FROM sync_peers WHERE peer = ?1",
            [peer],
            |r| {
                Ok(PeerState {
                    peer_host: r.get(0)?,
                    pulled_until: r.get(1)?,
                    pushed_until: r.get(2)?,
                })
            },
        )
        .optional()?
        .unwrap_or_default())
}

fn save_pulled(
    conn: &Connection,
    peer: &str,
    until: i64,
    peer_host: Option<&str>,
) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO sync_peers (peer, peer_host, pulled_until) VALUES (?1, ?2, ?3) \
         ON CONFLICT (peer) DO UPDATE SET \
             peer_host = COALESCE(excluded.peer_host, peer_host), \
             pulled_until = excluded.pulled_until",
        params![peer, peer_host, until],
    )?;
    Ok(())
}

fn save_pushed(conn: &Connection, peer: &str, until: i64) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO sync_peers (peer, pushed_until) VALUES (?1, ?2) \
         ON CONFLICT (peer) DO UPDATE SET pushed_until = excluded.pushed_until",
        params![peer, until],
    )?;
    Ok(())
}

/// Where an export should start: `--since` when given, otherwise just
/// before the stored position, otherwise everything (`None`).
fn start_from(since: Option<&str>, position: Option<i64>) -> Option<String> {
    match since {
        Some(s) => Some(s.to_string()),
        None => position.map(|t| (t - OVERLAP_SECS).to_string()),
    }
}

/// The program and leading arguments to run instead of plain `ssh`.
fn ssh_program() -> Vec<String> {
    let custom: Vec<String> = std::env::var(SSH_ENV)
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_string)
        .collect();
    if custom.is_empty() {
        vec!["ssh".to_string()]
    } else {
        custom
    }
}

/// Run `remote` (a shell command line) on `host` and return its stdout.
/// `input`, if any, is written to its stdin.
fn run_remote(host: &str, remote: &str, input: Option<&[u8]>) -> anyhow::Result<Vec<u8>> {
    let program = ssh_program();
    let mut child = Command::new(&program[0])
        .args(&program[1..])
        .arg(host)
        .arg(remote)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("couldn't run {}", program[0]))?;
    // Write stdin from a thread: the remote side may fill its stdout or
    // stderr pipe before it has read all of its input.
    let writer = match (input, child.stdin.take()) {
        (Some(bytes), Some(mut stdin)) => {
            let bytes = bytes.to_vec();
            Some(std::thread::spawn(move || stdin.write_all(&bytes)))
        }
        _ => None,
    };
    let output = child.wait_with_output()?;
    let write_result = writer.map(|w| w.join());
    if !output.status.success() {
        anyhow::bail!(
            "`{remote}` on {host} failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    if let Some(result) = write_result {
        result
            .map_err(|_| anyhow::anyhow!("writing to {host} panicked"))?
            .with_context(|| format!("couldn't send the export to {host}"))?;
    }
    Ok(output.stdout)
}

pub(crate) fn sync(conn: &Connection, host: &str, opts: &SyncOptions) -> anyhow::Result<()> {
    let local_host = crate::util::local_host_label();
    let mut state = load_peer(conn, host)?;
    let quote = crate::util::shell_quote;

    if opts.pull {
        let mut remote = format!("{} export - --history-only", opts.remote_command);
        if !opts.with_output {
            remote.push_str(" --no-output");
        }
        if let Some(start) = start_from(opts.since.as_deref(), state.pulled_until) {
            remote.push_str(&format!(" --changed-since {}", quote(&start)));
        }
        if !local_host.is_empty() {
            // This machine's own commands are already here.
            remote.push_str(&format!(" --exclude-host {}", quote(&local_host)));
        }
        let reply = run_remote(host, &remote, None)?;
        let export: HistoryExport = serde_json::from_slice(&reply).with_context(|| {
            format!("{host} didn't answer with a smarthistory export (is it up to date there?)")
        })?;
        let stats = apply_import(conn, &export, &local_host)?;
        match export.exported_at {
            Some(at) => {
                save_pulled(conn, host, at, export.exported_by.as_deref())?;
                if export.exported_by.is_some() {
                    state.peer_host = export.exported_by.clone();
                }
            }
            None => eprintln!(
                "warning: {host}'s smarthistory doesn't report when it exported, so the next \
                 sync will fetch the same entries again; update it there"
            ),
        }
        eprintln!(
            "Pulled from {host}: {} new, {} updated",
            stats.imported, stats.updated
        );
    }

    if opts.push {
        let changed_since = match start_from(opts.since.as_deref(), state.pushed_until) {
            Some(start) => Some(parse_time_bound(&start).map_err(anyhow::Error::msg)?),
            None => None,
        };
        let export = build_export(
            conn,
            &ExportOptions {
                changed_since,
                // Its own commands, which it already has.
                exclude_host: state.peer_host.clone(),
                history_only: true,
                no_output: !opts.with_output,
                ..Default::default()
            },
            &local_host,
        )?;
        let json = serde_json::to_vec(&export)?;
        let remote = format!("{} import -", opts.remote_command);
        run_remote(host, &remote, Some(&json))?;
        if let Some(at) = export.exported_at {
            save_pushed(conn, host, at)?;
        }
        eprintln!("Pushed to {host}: {} entries", export.history.len());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
