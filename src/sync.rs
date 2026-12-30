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
//!
//! With `sync.interval`, recording a command also starts a sync in the
//! background when one is due ([`start_if_due`]). That needs no service,
//! and a machine nobody works on has nothing to send.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Context;
use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    Config, ExportOptions, HistoryExport, apply_import, build_export, parse_time_bound,
    parse_time_bound_at,
};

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
    // When a sync was last tried and last worked, and why it failed.
    let known = conn
        .prepare("PRAGMA table_info(sync_peers)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    for column in ["tried_at INTEGER", "synced_at INTEGER", "error TEXT"] {
        let name = column.split(' ').next().unwrap_or_default();
        if !known.iter().any(|k| k == name) {
            conn.execute(&format!("ALTER TABLE sync_peers ADD COLUMN {column}"), [])?;
        }
    }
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

/// Whether a run may store its export time as the new position. Always
/// without `--since`, and the first time; otherwise only when `--since`
/// reached back at least to the stored position, since a narrower
/// window would make later syncs skip what lies between the two.
/// `exporter_now` is the export time, on the clock that `--since` was
/// measured on.
fn may_store_position(since: Option<&str>, stored: Option<i64>, exporter_now: i64) -> bool {
    match (since, stored) {
        (Some(since), Some(stored)) => {
            parse_time_bound_at(since, exporter_now).is_ok_and(|start| start <= stored)
        }
        _ => true,
    }
}

/// The error for two machines that export under the same host label:
/// each would take the other's commands for its own and skip them.
fn same_host_error(host: &str, label: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "{host} reports the same host name as this machine ({label}), so neither could tell \
         the other's commands from its own; set SMARTHISTORY_HOST to a different name on one \
         of them"
    )
}

/// What an automatic sync runs: nobody can answer a question, and it must
/// not hang when the other machine is off or the network goes away.
const UNATTENDED_SSH: &str = "ssh -o BatchMode=yes -o ConnectTimeout=10 -o ServerAliveInterval=15";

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
    // ssh would read it as an option.
    if host.is_empty() || host.starts_with('-') {
        anyhow::bail!("not a host name: {host:?}");
    }
    let local_host = crate::util::local_host_label();
    let mut state = load_peer(conn, host)?;
    if !local_host.is_empty() && state.peer_host.as_deref() == Some(local_host.as_str()) {
        return Err(same_host_error(host, &local_host));
    }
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
        let mut export: HistoryExport = serde_json::from_slice(&reply).with_context(|| {
            format!("{host} didn't answer with a smarthistory export (is it up to date there?)")
        })?;
        if let Some(peer) = export.exported_by.as_deref()
            && !local_host.is_empty()
            && crate::util::host_label(peer) == local_host
        {
            return Err(same_host_error(host, &local_host));
        }
        export.drop_ignored(&crate::Config::load());
        // Keep this machine's comments: without a modified time there's
        // no telling which side's text is newer.
        let stats = apply_import(conn, &export, &local_host, true)?;
        if export.exported_by.is_some() {
            state.peer_host = export.exported_by.clone();
        }
        match export.exported_at {
            Some(at) => {
                if may_store_position(opts.since.as_deref(), state.pulled_until, at) {
                    save_pulled(conn, host, at, export.exported_by.as_deref())?;
                }
            }
            None => eprintln!(
                "warning: {host}'s smarthistory doesn't report when it exported, so the next \
                 sync will fetch the same entries again; update it there"
            ),
        }
        eprintln!(
            "Pulled from {host}: {} new, {} updated, {} deleted",
            stats.imported, stats.updated, stats.deleted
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
        let remote = format!("{} import - --keep-comments", opts.remote_command);
        run_remote(host, &remote, Some(&json))?;
        if let Some(at) = export.exported_at
            && may_store_position(opts.since.as_deref(), state.pushed_until, at)
        {
            save_pushed(conn, host, at)?;
        }
        eprintln!("Pushed to {host}: {} entries, {} deletions", export.history.len(), export.deleted.len());
    }
    Ok(())
}

/// [`sync`], keeping the result for [`print_status`].
pub(crate) fn sync_and_note(conn: &Connection, host: &str, opts: &SyncOptions) -> anyhow::Result<()> {
    let started = chrono::Utc::now().timestamp();
    // Now, so that no automatic sync starts meanwhile.
    note(conn, host, "tried_at", &started)?;
    let result = sync(conn, host, opts);
    match &result {
        Ok(()) => {
            note(conn, host, "synced_at", &started)?;
            note(conn, host, "error", &None::<String>)?;
        }
        Err(e) => {
            note(conn, host, "error", &format!("{e:#}"))?;
        }
    }
    result
}

fn note(conn: &Connection, host: &str, column: &str, value: &dyn rusqlite::ToSql) -> rusqlite::Result<usize> {
    conn.execute(
        &format!(
            "INSERT INTO sync_peers (peer, {column}) VALUES (?1, ?2) \
             ON CONFLICT (peer) DO UPDATE SET {column} = excluded.{column}"
        ),
        params![host, value],
    )
}

/// `sync` without a host. One that can't be reached doesn't keep the
/// others from being synced.
pub(crate) fn sync_all(conn: &Connection, hosts: &[String], opts: &SyncOptions) -> anyhow::Result<()> {
    if hosts.is_empty() {
        anyhow::bail!("which machine? Give its name, or set sync.hosts in the config");
    }
    let mut failed = Vec::new();
    for host in hosts {
        if let Err(e) = sync_and_note(conn, host, opts) {
            eprintln!("Error: {host}: {e:#}");
            failed.push(host.as_str());
        }
    }
    if !failed.is_empty() {
        anyhow::bail!("couldn't sync with {}", failed.join(", "));
    }
    Ok(())
}

/// The configured machines whose last sync, or last try, is at least
/// `sync.interval` ago.
fn due(conn: &Connection, cfg: &Config, now: i64) -> anyhow::Result<Vec<String>> {
    let mut due = Vec::new();
    if cfg.sync_interval == 0 {
        return Ok(due);
    }
    let interval = i64::try_from(cfg.sync_interval.saturating_mul(60)).unwrap_or(i64::MAX);
    for host in &cfg.sync_hosts {
        let tried: Option<i64> = conn
            .query_row("SELECT tried_at FROM sync_peers WHERE peer = ?1", [host], |r| r.get(0))
            .optional()?
            .flatten();
        // One in the future is from before the clock was corrected.
        if tried.is_none_or(|at| at > now || now - at >= interval) {
            due.push(host.clone());
        }
    }
    Ok(due)
}

/// Called after a command was recorded: start `sync --auto` in the
/// background if it is time. The prompt doesn't wait for it, and nothing
/// that goes wrong is shown there; `sync --status` tells.
pub(crate) fn start_if_due(conn: &Connection, cfg: &Config) {
    if due(conn, cfg, chrono::Utc::now().timestamp()).is_ok_and(|hosts| !hosts.is_empty()) {
        let _ = spawn_detached();
    }
}

fn spawn_detached() -> anyhow::Result<()> {
    // Linux names a program that was replaced since it was started, such
    // as the shell server's, `<path> (deleted)`.
    let exe = std::env::current_exe().ok().filter(|exe| exe.exists());
    let mut cmd = Command::new(exe.unwrap_or_else(|| "smarthistory".into()));
    cmd.args(["sync", "--auto"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `setsid` is async-signal-safe and only affects the
        // freshly forked child.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }
    cmd.spawn()?;
    Ok(())
}

/// `sync --auto`: sync with the machines that are due, unless another
/// process is already at it.
pub(crate) fn sync_due(conn: &Connection, cfg: &Config, opts: &SyncOptions) -> anyhow::Result<()> {
    let lock = std::fs::File::create(crate::get_db_path().with_file_name("sync.lock"))?;
    if lock.try_lock().is_err() {
        return Ok(());
    }
    if std::env::var_os(SSH_ENV).is_none_or(|v| v.is_empty()) {
        // SAFETY: nothing else runs in this process yet.
        unsafe { std::env::set_var(SSH_ENV, UNATTENDED_SSH) };
    }
    for host in due(conn, cfg, chrono::Utc::now().timestamp())? {
        // The error is kept for `sync --status`.
        let _ = sync_and_note(conn, &host, opts);
    }
    Ok(())
}

/// `sync --status`, for one machine or for all that are configured or
/// were synced with before.
pub(crate) fn print_status(conn: &Connection, host: Option<&str>, cfg: &Config) -> anyhow::Result<()> {
    let mut hosts: Vec<String> = match host {
        Some(host) => vec![host.to_string()],
        None => cfg.sync_hosts.clone(),
    };
    if host.is_none() {
        let known = conn
            .prepare("SELECT peer FROM sync_peers ORDER BY peer")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        hosts.extend(known.into_iter().filter(|peer| !cfg.sync_hosts.contains(peer)));
    }
    if hosts.is_empty() {
        println!("Never synced, and no machines in sync.hosts.");
        return Ok(());
    }
    match cfg.sync_interval {
        0 => println!("Automatic sync: off"),
        minutes => println!("Automatic sync: every {minutes} min while you work"),
    }
    for host in hosts {
        type State = (Option<i64>, Option<i64>, Option<i64>, Option<String>);
        let state: Option<State> = conn
            .query_row(
                "SELECT synced_at, MAX(COALESCE(pulled_until, 0), COALESCE(pushed_until, 0)), tried_at, error \
                 FROM sync_peers WHERE peer = ?1",
                [&host],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let (synced, position, tried, error) = state.unwrap_or_default();
        // The position is all there is from before `synced_at` existed.
        let last = match synced.or(position.filter(|at| *at > 0)) {
            Some(at) => format!("last synced {} ({} ago)", crate::util::format_time(at), crate::util::format_diff(at)),
            None => "not synced yet".to_string(),
        };
        println!("{host}: {last}");
        if let (Some(error), Some(tried)) = (error, tried) {
            println!("  failed {} ago: {error}", crate::util::format_diff(tried));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
