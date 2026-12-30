//! Remembers which history entries and comments were deleted, so that
//! `sync` deletes them on the other machines too, and neither a sync nor
//! an importer brings them back.
//!
//! What was deleted is often a secret, so only a hash of it is kept.
//!
//! A deletion holds for the run it deleted and older ones: it carries
//! that run's timestamp, and a command that is run again later is newer.
//! As with merging history, this never compares two machines' clocks.
//!
//! `prune` isn't remembered: how much history to keep is up to each
//! machine.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, ToSql, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

/// A deletion, as `export` writes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Deletion {
    /// [`entry_key`] or [`comment_key`].
    key: String,
    /// [`command_key`] of a history entry, `None` for a comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    command_key: Option<String>,
    /// When the deleted entry had last run, or when the comment was deleted.
    timestamp: i64,
}

pub(crate) fn ensure_schema(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS deletions (
            key TEXT PRIMARY KEY,
            command_key TEXT,
            timestamp INTEGER NOT NULL,
            changed_at INTEGER NOT NULL
        );",
    )?;
    // When a comment was last set tells whether it is older than its
    // deletion. NULL: before this column existed.
    let known = conn
        .prepare("PRAGMA table_info(command_comments)")?
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    if !known.iter().any(|name| name == "updated_at") {
        conn.execute("ALTER TABLE command_comments ADD COLUMN updated_at INTEGER", [])?;
    }
    // Triggers, so that no place that sets a comment can forget it. An
    // importer sets `updated_at` itself.
    conn.execute_batch(
        "CREATE TRIGGER IF NOT EXISTS command_comments_added
         AFTER INSERT ON command_comments WHEN NEW.updated_at IS NULL
         BEGIN
             UPDATE command_comments SET updated_at = strftime('%s', 'now') WHERE command = NEW.command;
         END;
         CREATE TRIGGER IF NOT EXISTS command_comments_changed
         AFTER UPDATE OF comment ON command_comments
         WHEN NEW.comment IS NOT OLD.comment AND NEW.updated_at IS OLD.updated_at
         BEGIN
             UPDATE command_comments SET updated_at = strftime('%s', 'now') WHERE command = NEW.command;
         END;",
    )?;
    Ok(())
}

fn hash(parts: &[&str]) -> String {
    use base64::Engine;
    let mut digest = ring::digest::Context::new(&ring::digest::SHA256);
    for part in parts {
        digest.update(&(part.len() as u64).to_le_bytes());
        digest.update(part.as_bytes());
    }
    // 128 bits are plenty to tell commands apart.
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&digest.finish().as_ref()[..16])
}

fn entry_key(command: &str, directory: &str, session_id: &str) -> String {
    hash(&["entry", command, directory, session_id])
}

fn command_key(command: &str) -> String {
    hash(&["command", command])
}

fn comment_key(command: &str) -> String {
    hash(&["comment", command])
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Returns whether it is news.
fn remember(conn: &Connection, deletion: &Deletion, now: i64) -> rusqlite::Result<bool> {
    let changed = conn
        .prepare_cached(
            "INSERT INTO deletions (key, command_key, timestamp, changed_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (key) DO UPDATE
             SET timestamp = excluded.timestamp, changed_at = excluded.changed_at
             WHERE excluded.timestamp > timestamp",
        )?
        .execute(params![deletion.key, deletion.command_key, deletion.timestamp, now])?;
    Ok(changed > 0)
}

/// Delete one entry with its output. SQLite only cascades with `PRAGMA
/// foreign_keys`, and an output that stays behind would turn up again
/// with a later command that gets the same id.
fn delete_entry(conn: &Connection, id: i64) -> rusqlite::Result<usize> {
    conn.prepare_cached("DELETE FROM history_output WHERE history_id = ?1")?.execute([id])?;
    conn.prepare_cached("DELETE FROM history WHERE id = ?1")?.execute([id])
}

/// Delete the history entries whose ids `select` returns, with their
/// output, for good. Returns how many there were.
pub(crate) fn delete_history(
    conn: &Connection,
    select: &str,
    params: &[&dyn ToSql],
) -> anyhow::Result<usize> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let entries = tx
        .prepare(&format!(
            "SELECT id, command, directory, session_id, COALESCE(timestamp, 0) \
             FROM history WHERE id IN ({select})"
        ))?
        .query_map(params, |row| {
            let command: String = row.get(1)?;
            let deletion = Deletion {
                key: entry_key(&command, &row.get::<_, String>(2)?, &row.get::<_, String>(3)?),
                command_key: Some(command_key(&command)),
                timestamp: row.get(4)?,
            };
            Ok((row.get::<_, i64>(0)?, deletion))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let now = now();
    for (id, deletion) in &entries {
        remember(&tx, deletion, now)?;
        delete_entry(&tx, *id)?;
    }
    tx.commit()?;
    Ok(entries.len())
}

/// Delete the comment of `command` for good. Returns whether it had one.
pub(crate) fn delete_comment(conn: &Connection, command: &str) -> anyhow::Result<bool> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let set: Option<Option<i64>> = tx
        .query_row("SELECT updated_at FROM command_comments WHERE command = ?1", [command], |r| r.get(0))
        .optional()?;
    let Some(set) = set else { return Ok(false) };
    let now = now();
    // It can come from a machine whose clock is ahead.
    let timestamp = now.max(set.unwrap_or(0));
    remember(&tx, &Deletion { key: comment_key(command), command_key: None, timestamp }, now)?;
    tx.execute("DELETE FROM command_comments WHERE command = ?1", [command])?;
    tx.commit()?;
    Ok(true)
}

/// What `export` writes: all deletions, or those since `changed_since`
/// that were made here or arrived here.
pub(crate) fn list(conn: &Connection, changed_since: Option<i64>) -> anyhow::Result<Vec<Deletion>> {
    let deletions = conn
        .prepare("SELECT key, command_key, timestamp FROM deletions WHERE changed_at >= ?1 ORDER BY changed_at")?
        .query_map([changed_since.unwrap_or(i64::MIN)], |row| {
            Ok(Deletion { key: row.get(0)?, command_key: row.get(1)?, timestamp: row.get(2)? })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(deletions)
}

/// Delete here what was deleted elsewhere. Returns the number of history
/// entries. Runs inside the caller's transaction.
pub(crate) fn apply(conn: &Connection, deletions: &[Deletion]) -> anyhow::Result<usize> {
    let now = now();
    let mut entries = HashMap::new();
    let mut comments = HashMap::new();
    for deletion in deletions {
        if remember(conn, deletion, now)? {
            let kind = if deletion.command_key.is_some() { &mut entries } else { &mut comments };
            kind.insert(deletion.key.as_str(), deletion.timestamp);
        }
    }
    let mut deleted = 0;
    if !entries.is_empty() {
        let ids = conn
            .prepare("SELECT id, command, directory, session_id, COALESCE(timestamp, 0) FROM history")?
            .query_map([], |row| {
                let text = |i| row.get_ref(i).and_then(|v| Ok(v.as_str()?));
                let timestamp: i64 = row.get(4)?;
                let until = entries.get(entry_key(text(1)?, text(2)?, text(3)?).as_str());
                Ok(until.is_some_and(|until| timestamp <= *until).then_some(row.get::<_, i64>(0)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        for id in ids.into_iter().flatten() {
            deleted += delete_entry(conn, id)?;
        }
    }
    if !comments.is_empty() {
        let commands = conn
            .prepare("SELECT command, COALESCE(updated_at, 0) FROM command_comments")?
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        for (command, set) in commands {
            if comments.get(comment_key(&command).as_str()).is_some_and(|until| set <= *until) {
                conn.execute("DELETE FROM command_comments WHERE command = ?1", [command])?;
            }
        }
    }
    Ok(deleted)
}

/// The remembered deletions, to check what is about to be imported.
#[derive(Default)]
pub(crate) struct Deleted {
    until: HashMap<String, i64>,
    commands: HashSet<String>,
}

impl Deleted {
    pub(crate) fn load(conn: &Connection) -> anyhow::Result<Deleted> {
        let mut deleted = Deleted::default();
        for deletion in list(conn, None)? {
            deleted.until.insert(deletion.key, deletion.timestamp);
            deleted.commands.extend(deletion.command_key);
        }
        Ok(deleted)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.until.is_empty()
    }

    pub(crate) fn entry(&self, command: &str, directory: &str, session_id: &str, timestamp: i64) -> bool {
        !self.is_empty()
            && self.until.get(&entry_key(command, directory, session_id)).is_some_and(|until| timestamp <= *until)
    }

    pub(crate) fn comment(&self, command: &str, updated_at: Option<i64>) -> bool {
        !self.is_empty()
            && self.until.get(&comment_key(command)).is_some_and(|until| updated_at.unwrap_or(0) <= *until)
    }

    /// Whether an entry of `command` was deleted, in any directory and
    /// session. For the history of another tool, which has its own.
    pub(crate) fn command(&self, command: &str) -> bool {
        !self.commands.is_empty() && self.commands.contains(&command_key(command))
    }
}

/// `import --restore-deleted`: let an entry or a comment come back.
pub(crate) fn forget_entry(conn: &Connection, command: &str, directory: &str, session_id: &str) -> anyhow::Result<()> {
    forget(conn, &entry_key(command, directory, session_id))
}

pub(crate) fn forget_comment(conn: &Connection, command: &str) -> anyhow::Result<()> {
    forget(conn, &comment_key(command))
}

fn forget(conn: &Connection, key: &str) -> anyhow::Result<()> {
    conn.prepare_cached("DELETE FROM deletions WHERE key = ?1")?.execute([key])?;
    Ok(())
}

#[cfg(test)]
mod tests;
