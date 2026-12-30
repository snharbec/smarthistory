//! How often the history has each subcommand, option and value, so that
//! the usual ones are suggested first.
//!
//! This runs on every key, so it reads the history only through an index,
//! takes the newest commands of the one tool, and doesn't parse them with
//! the tool's spec: a word that is taken for something else now and then
//! doesn't matter to a count.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, params};

use super::{Kind, split};

/// Enough to know someone's habits, and what was typically done lately.
const NEWEST: u32 = 2000;

#[derive(Debug, Default)]
pub(super) struct Usage {
    commands: HashMap<String, u32>,
    options: HashMap<String, u32>,
    values: HashMap<String, u32>,
}

/// How a command in the history can start to be one of the tool, and the
/// words that this stands for: for the alias `gc`, `commit -v`.
pub(super) type Start = (String, Vec<String>);

impl Usage {
    /// Count what follows `path`, the subcommands typed so far, each with
    /// all its names. Without a readable history there is nothing to count.
    pub(super) fn read(history: &Path, starts: &[Start], path: &[Vec<String>], whole_flags: bool) -> Usage {
        let mut usage = Usage::default();
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let Ok(conn) = Connection::open_with_flags(history, flags) else { return usage };
        // Better the order of the spec than a list that comes late.
        let _ = conn.busy_timeout(Duration::from_millis(20));
        for (word, stands_for) in starts {
            for command in newest(&conn, word).unwrap_or_default() {
                usage.count(&command, stands_for, path, whole_flags);
            }
        }
        usage
    }

    fn count(&mut self, command: &str, stands_for: &[String], path: &[Vec<String>], whole_flags: bool) {
        let Some(typed) = split(first_command(command)) else { return };
        let typed = typed.into_iter().skip(1).map(|w| w.text).filter(|w| !w.is_empty());
        let words: Vec<String> = stands_for.iter().cloned().chain(typed).collect();
        let mut rest = words.as_slice();
        for names in path {
            let Some(at) = subcommand(rest, |word| names.iter().any(|n| n == word)) else { return };
            rest = &rest[at + 1..];
        }
        if let Some(at) = subcommand(rest, |_| true) {
            *self.commands.entry(rest[at].clone()).or_default() += 1;
        }
        // Once per command, however often it is in there.
        let mut options = HashSet::new();
        let mut values = HashSet::new();
        for word in rest.iter().take_while(|w| *w != "--") {
            if word.len() < 2 || !word.starts_with(['-', '+']) {
                values.insert(word.clone());
                continue;
            }
            match word.split_once('=') {
                Some((name, value)) => {
                    options.insert(name.to_string());
                    values.insert(value.to_string());
                }
                None => {
                    options.insert(word.clone());
                }
            }
            // `-am` is `-a` and `-m`.
            if !whole_flags && !word.starts_with("--") {
                let letters = word.chars().skip(1).take_while(|c| c.is_ascii_alphabetic());
                options.extend(letters.map(|c| format!("-{c}")));
            }
        }
        for (counts, found) in [(&mut self.options, options), (&mut self.values, values)] {
            for word in found {
                *counts.entry(word).or_default() += 1;
            }
        }
    }

    /// How often one of `names` was used.
    pub(super) fn of(&self, kind: Kind, names: &[String]) -> u32 {
        let counts = match kind {
            Kind::Command => &self.commands,
            Kind::Option => &self.options,
            Kind::Value => &self.values,
            // Those change with the folder.
            Kind::File | Kind::Folder => return 0,
        };
        names.iter().filter_map(|name| counts.get(name)).sum()
    }
}

/// The newest commands whose first word is `word`.
fn newest(conn: &Connection, word: &str) -> rusqlite::Result<Vec<String>> {
    // `!` follows the space. The index is that of `search --prefix`.
    let range = |column: &str| format!("{column} COLLATE NOCASE >= ?1 || ' ' AND {column} COLLATE NOCASE < ?1 || '!'");
    // Sorting very many matches takes longer than to walk the history from
    // its newest end until there are enough, which the `+` makes SQLite do.
    let many: bool = conn.query_row(
        &format!("SELECT COUNT(*) = ?2 FROM (SELECT 1 FROM history WHERE {} LIMIT ?2)", range("command")),
        params![word, NEWEST * 5],
        |row| row.get(0),
    )?;
    conn.prepare(&format!(
        "SELECT command FROM history WHERE {} ORDER BY timestamp DESC LIMIT ?2",
        range(if many { "+command" } else { "command" })
    ))?
    .query_map(params![word, NEWEST], |row| row.get(0))?
    .collect()
}

/// Where the subcommand is in `words`: the first word that is no option,
/// or, as that can be the value of an option, the next one.
fn subcommand(words: &[String], fits: impl Fn(&str) -> bool) -> Option<usize> {
    let mut after_option = false;
    for (at, word) in words.iter().enumerate() {
        if word.starts_with('-') {
            after_option = !word.contains('=');
        } else if fits(word) {
            return Some(at);
        } else if !std::mem::take(&mut after_option) {
            return None;
        }
    }
    None
}

/// The part of `line` before the first operator.
fn first_command(line: &str) -> &str {
    let mut quote = None;
    let mut chars = line.char_indices();
    while let Some((at, c)) = chars.next() {
        match (quote, c) {
            (None | Some('"'), '\\') => {
                chars.next();
            }
            (Some(open), _) if open == c => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, ';' | '&' | '|' | '\n' | '<' | '>' | '(' | '`') => return &line[..at],
            (None, _) => {}
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(commands: &[&str], stands_for: &[&str], path: &[&str]) -> Usage {
        let mut usage = Usage::default();
        let stands_for: Vec<String> = stands_for.iter().map(|w| w.to_string()).collect();
        let path: Vec<Vec<String>> = path.iter().map(|names| names.split(' ').map(str::to_string).collect()).collect();
        for command in commands {
            usage.count(command, &stands_for, &path, false);
        }
        usage
    }

    fn of(usage: &Usage, kind: Kind, names: &str) -> u32 {
        usage.of(kind, &names.split(' ').map(str::to_string).collect::<Vec<_>>())
    }

    #[test]
    fn counts_what_follows_the_subcommands() {
        let history = [
            "git commit -am 'x; -v' && git push --force",
            "git -C /src commit --message=x -v -v",
            "git co main",
            "git checkout -b main",
            "git log commit --all",
        ];
        let top = count(&history, &[], &[]);
        assert_eq!(of(&top, Kind::Command, "commit"), 1, "/src could be one too");
        assert_eq!(of(&top, Kind::Command, "checkout co"), 2);
        let commit = count(&history, &[], &["commit"]);
        assert_eq!(of(&commit, Kind::Option, "--message -m"), 2);
        assert_eq!((of(&commit, Kind::Option, "-v"), of(&commit, Kind::Option, "-a")), (1, 1));
        assert_eq!((of(&commit, Kind::Option, "--all"), of(&commit, Kind::Option, "--force")), (0, 0));
        let checkout = count(&history, &[], &["checkout co"]);
        assert_eq!((of(&checkout, Kind::Value, "main"), of(&checkout, Kind::File, "main")), (2, 0));
        // An alias.
        let alias = count(&["gc --all"], &["commit", "-v"], &["commit"]);
        assert_eq!((of(&alias, Kind::Option, "--all"), of(&alias, Kind::Option, "-v")), (1, 1));
    }

    #[test]
    fn ends_at_the_first_operator() {
        assert_eq!(first_command(r#"a "b;\"&" 'c|\' d\;e >f"#), r#"a "b;\"&" 'c|\' d\;e "#);
        assert_eq!(first_command("a"), "a");
    }

    #[test]
    fn needs_no_history() {
        let usage = Usage::read(Path::new("/nonexistent"), &[("git".into(), Vec::new())], &[], false);
        assert_eq!(of(&usage, Kind::Command, "commit"), 0);
    }
}
