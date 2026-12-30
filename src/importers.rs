//! `import-zsh`, `import-bash` and `import-atuin`: take over the history
//! that was kept before smarthistory.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::Context;
use rusqlite::{Connection, params};

use crate::Config;
use crate::deletions::Deleted;

/// One command of a history file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    command: String,
    timestamp: Option<i64>,
    duration_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shell {
    Zsh,
    Bash,
}

impl Shell {
    fn name(self) -> &'static str {
        match self {
            Shell::Zsh => "zsh",
            Shell::Bash => "bash",
        }
    }

    /// Where the shell keeps its history, unless it was told otherwise.
    fn default_file(self) -> PathBuf {
        let folder = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        let home = folder("HOME").unwrap_or_default();
        match self {
            Shell::Zsh => {
                let file = folder("ZDOTDIR").unwrap_or_default().join(".zsh_history");
                if file.is_absolute() && file.exists() { file } else { home.join(".zsh_history") }
            }
            Shell::Bash => home.join(".bash_history"),
        }
    }

    fn parse(self, bytes: &[u8]) -> Vec<Entry> {
        match self {
            Shell::Zsh => parse_zsh(bytes),
            Shell::Bash => parse_bash(bytes),
        }
    }
}

/// zsh writes some bytes as 0x83 and the byte with bit 5 flipped.
fn unmetafy(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut bytes = bytes.iter();
    while let Some(&byte) = bytes.next() {
        match byte {
            0x83 => out.extend(bytes.next().map(|b| b ^ 0x20)),
            _ => out.push(byte),
        }
    }
    out
}

/// `: <start>:<seconds>;<command>` with `EXTENDED_HISTORY`, else just the
/// command. A line break inside a command follows a backslash.
fn parse_zsh(bytes: &[u8]) -> Vec<Entry> {
    let bytes = unmetafy(bytes);
    let text = String::from_utf8_lossy(&bytes);
    let mut entries = Vec::new();
    let mut lines = text.split('\n');
    while let Some(line) = lines.next() {
        let mut raw = line.to_string();
        while raw.ends_with('\\') {
            let Some(next) = lines.next() else { break };
            raw.pop();
            raw.push('\n');
            raw.push_str(next);
        }
        // A backslash at the end of the command is written with a space
        // after it, to tell it from one before a line break.
        if raw.ends_with(' ') && raw.trim_end_matches(' ').ends_with('\\') {
            raw.pop();
        }
        let (mut timestamp, mut duration_ms) = (None, None);
        let mut command = raw.as_str();
        if let Some((start, seconds, rest)) = zsh_times(&raw) {
            (timestamp, command) = (Some(start), rest);
            // 0 is also written when it isn't known (`INC_APPEND_HISTORY`).
            duration_ms = (seconds > 0).then(|| seconds.saturating_mul(1000));
        } else if raw.starts_with("\\:") {
            // Escaped, so that it isn't taken for the above.
            command = &raw[1..];
        }
        if !command.trim().is_empty() {
            entries.push(Entry { command: command.to_string(), timestamp, duration_ms });
        }
    }
    entries
}

fn zsh_times(line: &str) -> Option<(i64, i64, &str)> {
    let (start, rest) = line.strip_prefix(':')?.trim_start().split_once(':')?;
    let (seconds, command) = rest.split_once(';')?;
    Some((start.parse().ok()?, seconds.parse().ok()?, command))
}

/// One command per line. With `HISTTIMEFORMAT` a line `#<start>` is before
/// each one; if the file begins with such a line, bash takes everything up
/// to the next one as one command.
fn parse_bash(bytes: &[u8]) -> Vec<Entry> {
    let text = String::from_utf8_lossy(bytes);
    let time = |line: &str| line.strip_prefix('#').and_then(|t| t.parse::<i64>().ok()).filter(|t| *t >= 0);
    let multiline = text.lines().next().is_some_and(|line| time(line).is_some());
    let mut entries: Vec<Entry> = Vec::new();
    let mut timestamp = None;
    // Whether the next line belongs to the last entry.
    let mut open = false;
    for line in text.lines() {
        if let Some(at) = time(line) {
            timestamp = Some(at);
            open = false;
        } else if let Some(entry) = entries.last_mut().filter(|_| open) {
            entry.command.push('\n');
            entry.command.push_str(line);
        } else if !line.trim().is_empty() {
            entries.push(Entry { command: line.to_string(), timestamp, duration_ms: None });
            open = multiline;
        }
    }
    for entry in &mut entries {
        entry.command.truncate(entry.command.trim_end_matches('\n').len());
    }
    entries
}

/// Give entries without a time one that keeps the order of the file: just
/// before the next that has one, or before `end`.
fn times(entries: &[Entry], end: i64) -> Vec<i64> {
    let last_known = entries.iter().rev().find_map(|e| e.timestamp);
    let mut next = last_known.map_or(end, |at| at.saturating_add(1));
    let mut times: Vec<i64> = entries
        .iter()
        .rev()
        .map(|entry| {
            next = entry.timestamp.unwrap_or(next - 1).max(1);
            next
        })
        .collect();
    times.reverse();
    times
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Counts {
    added: usize,
    known: usize,
    left_out: usize,
}

/// Add the commands that aren't in the history yet. The files don't tell
/// where a command ran, so one that is there already would gain nothing.
/// This also makes it safe to import the same file again.
fn add(conn: &Connection, entries: &[Entry], shell: Shell, modified: i64, cfg: &Config) -> anyhow::Result<Counts> {
    let tx = conn.unchecked_transaction()?;
    let deleted = Deleted::load(&tx)?;
    let mut counts = Counts::default();
    {
        // Commands without a time are older than all that was recorded.
        let oldest: Option<i64> = tx.query_row("SELECT MIN(timestamp) FROM history", [], |r| r.get(0))?;
        let times = times(entries, modified.min(oldest.unwrap_or(modified)));
        let mut known = tx.prepare("SELECT EXISTS (SELECT 1 FROM history WHERE command = ?1)")?;
        let mut insert = tx.prepare(
            "INSERT INTO history (command, directory, session_id, exit_code, timestamp, duration_ms, changed_at)
             VALUES (?1, '', ?2, 0, ?3, ?4, ?5)",
        )?;
        let session = format!("import-{}", shell.name());
        let now = chrono::Utc::now().timestamp();
        let mut seen = HashSet::new();
        // From the end, for the last run of each command.
        for (entry, time) in entries.iter().zip(times).rev() {
            let command = entry.command.as_str();
            if !seen.insert(command) {
                continue;
            }
            // As when recording: a leading space keeps a command out.
            if command.starts_with(char::is_whitespace) || cfg.ignores(command) {
                counts.left_out += 1;
            } else if known.query_row([command], |r| r.get(0))? {
                counts.known += 1;
            } else if deleted.command(command) {
                counts.left_out += 1;
            } else {
                insert.execute(params![command, session, time, entry.duration_ms, now])?;
                counts.added += 1;
            }
        }
    }
    tx.commit()?;
    Ok(counts)
}

/// `import-zsh` and `import-bash`.
pub(crate) fn import_shell(conn: &Connection, shell: Shell, file: Option<&Path>) -> anyhow::Result<()> {
    let file = file.map_or_else(|| shell.default_file(), Path::to_path_buf);
    let bytes = std::fs::read(&file)
        .with_context(|| format!("couldn't read {} (give the path of your $HISTFILE)", file.display()))?;
    let modified = std::fs::metadata(&file)
        .and_then(|m| m.modified())
        .map_or_else(|_| chrono::Utc::now(), chrono::DateTime::from)
        .timestamp();
    let counts = add(conn, &shell.parse(&bytes), shell, modified, &Config::load())?;
    println!("Imported {} commands from {}.", counts.added, file.display());
    if counts.known > 0 {
        println!("{} were in the history already.", counts.known);
    }
    if counts.left_out > 0 {
        println!(
            "Left out {} that were deleted, start with a space or match history.ignore.",
            counts.left_out
        );
    }
    Ok(())
}

/// `import-atuin`.
pub(crate) fn import_atuin(conn: &Connection) -> anyhow::Result<()> {
    let home = std::env::var_os("HOME").context("HOME isn't set")?;
    let file = Path::new(&home).join(".local/share/atuin/history.db");
    if !file.exists() {
        anyhow::bail!("Atuin database not found at {:?}", file);
    }
    let count = add_atuin(conn, &Connection::open(file)?, &Config::load())?;
    println!("Imported {count} entries from Atuin.");
    Ok(())
}

fn add_atuin(conn: &Connection, atuin: &Connection, cfg: &Config) -> anyhow::Result<usize> {
    let tx = conn.unchecked_transaction()?;
    let deleted = Deleted::load(&tx)?;
    let mut count = 0;
    {
        // `OR IGNORE`: importing again leaves alone what is there.
        let mut insert = tx.prepare(
            "INSERT OR IGNORE INTO history
                 (command, directory, session_id, exit_code, timestamp, duration_ms, changed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        let mut known = tx.prepare("SELECT EXISTS (SELECT 1 FROM history WHERE command = ?1)")?;
        let now = chrono::Utc::now().timestamp();
        let mut stmt = atuin.prepare("SELECT command, cwd, session, exit, timestamp, duration FROM history")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let command: String = row.get(0)?;
            if cfg.ignores(&command) {
                continue;
            }
            let (directory, session): (String, String) = (row.get(1)?, row.get(2)?);
            // Both are in nanoseconds; a negative duration is unknown.
            let seconds = row.get::<_, i64>(4)? / 1_000_000_000;
            // Atuin has sessions of its own, so an entry that was recorded
            // here and deleted has another key there. Go by the command
            // then, if nothing is left of it.
            if deleted.entry(&command, &directory, &session, seconds)
                || deleted.command(&command) && !known.query_row([&command], |r| r.get(0))?
            {
                continue;
            }
            let duration_ms = row.get::<_, Option<i64>>(5)?.filter(|ns| *ns >= 0).map(|ns| ns / 1_000_000);
            count += insert.execute(params![
                command,
                directory,
                session,
                row.get::<_, i32>(3)?,
                seconds,
                duration_ms,
                now,
            ])?;
        }
    }
    tx.commit()?;
    Ok(count)
}

#[cfg(test)]
mod tests;
