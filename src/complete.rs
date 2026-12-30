//! `smarthistory complete`: what can come next on a command line,
//! according to the tool's completion spec ([`crate::specs`]).
//!
//! The zsh dropdown calls this on every key, so it must stay fast: it
//! reads one spec, and prints one line per suggestion (see [`print`]).

use crate::specs::{Arg, Choice, Command, OneOrMany, Opt, SpecFile, Value, names};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Commands that run the command after them.
const WRAPPERS: &[&str] = &["sudo", "doas", "command", "nohup", "time", "exec", "builtin", "noglob"];
const DEFAULT_PRIORITY: u8 = 50;
const RARE_PRIORITY: u8 = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Word {
    /// Without quotes and backslashes.
    pub text: String,
    /// Byte offset in the line.
    pub start: usize,
}

/// The words of the last simple command on `line`. The last one is the
/// word being typed, empty after a space. `None` where no argument can be
/// completed: in a comment, or as the target of a redirection.
pub(crate) fn split(line: &str) -> Option<Vec<Word>> {
    let mut words: Vec<Word> = Vec::new();
    let mut word: Option<Word> = None;
    let mut redirected = false;
    let mut chars = line.char_indices().peekable();
    let end_word = |word: &mut Option<Word>, words: &mut Vec<Word>, redirected: &mut bool| {
        if let Some(word) = word.take() {
            // The target of a redirection is no argument.
            if !std::mem::take(redirected) {
                words.push(word);
            }
        }
    };
    while let Some((at, c)) = chars.next() {
        let start = |word: &mut Option<Word>| {
            word.get_or_insert_with(|| Word { text: String::new(), start: at });
        };
        match c {
            '\\' => {
                start(&mut word);
                if let Some((_, next)) = chars.next() {
                    word.as_mut()?.text.push(next);
                }
            }
            '\'' | '"' => {
                start(&mut word);
                while let Some((_, inner)) = chars.next() {
                    if inner == c {
                        break;
                    }
                    let escaped = c == '"'
                        && inner == '\\'
                        && chars.peek().is_some_and(|(_, n)| matches!(n, '"' | '\\' | '$' | '`'));
                    let inner = if escaped { chars.next()?.1 } else { inner };
                    word.as_mut()?.text.push(inner);
                }
            }
            ' ' | '\t' => end_word(&mut word, &mut words, &mut redirected),
            '#' if word.is_none() => return None,
            '>' | '<' => {
                // `2>file`: the number belongs to the redirection.
                if word.as_ref().is_some_and(|w| w.text.bytes().all(|b| b.is_ascii_digit())) {
                    word = None;
                }
                end_word(&mut word, &mut words, &mut redirected);
                while chars.next_if(|(_, n)| matches!(n, '>' | '<' | '&' | '|')).is_some() {}
                redirected = true;
            }
            ';' | '&' | '|' | '\n' | '(' | '`' => {
                word = None;
                words.clear();
                redirected = false;
            }
            _ => {
                start(&mut word);
                word.as_mut()?.text.push(c);
            }
        }
    }
    if redirected {
        return None;
    }
    words.push(word.unwrap_or(Word { text: String::new(), start: line.len() }));
    Some(words)
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// Where the command itself starts: after `sudo`, `FOO=bar` and the like.
fn command_at(words: &[Word]) -> usize {
    let skipped = |w: &&Word| is_assignment(&w.text) || WRAPPERS.contains(&w.text.as_str());
    words[..words.len() - 1].iter().take_while(skipped).count()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Command,
    Option,
    Value,
}

/// A suggestion before it is matched against the typed word.
#[derive(Debug, Clone)]
struct Row {
    kind: Kind,
    /// Any of these can be typed; the matching one is inserted.
    names: Vec<String>,
    show: Option<String>,
    about: String,
    /// Inserted in place of the name.
    insert: Option<String>,
    /// Follows the name (`=`, or a space if a value has to come next).
    suffix: String,
    priority: u8,
    danger: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Suggestion {
    pub kind: Kind,
    pub label: String,
    pub about: String,
    /// The whole line with this suggestion taken.
    pub line: String,
    /// Not to be run right away: it is dangerous or needs a value.
    pub hold: bool,
    pub danger: bool,
}

type Values = Rc<HashMap<String, Value>>;

/// A command on the way from the tool to the word being typed.
struct Level {
    command: Command,
    /// The values that the names in `command` refer to.
    values: Values,
}

impl Level {
    /// `command` with what its `like` refers to filled in.
    fn new(mut command: Command, file: &mut SpecFile, outer: &Values) -> Level {
        let mut values = std::mem::take(&mut command.values);
        // Bounded, in case two specs refer to each other.
        for _ in 0..4 {
            let Some(mut like) = command.like.take().and_then(|name| file.command(&name)) else { break };
            command.commands.0.append(&mut like.commands.0);
            command.options.0.append(&mut like.options.0);
            if command.args.is_empty() {
                command.args = like.args;
            }
            command.whole_flags |= like.whole_flags;
            command.like = like.like;
            for (name, value) in like.values {
                values.entry(name).or_insert(value);
            }
        }
        for (name, value) in outer.iter() {
            values.entry(name.clone()).or_insert_with(|| value.clone());
        }
        Level { command, values: Rc::new(values) }
    }
}

/// What the words before the one being typed amount to.
struct Position {
    levels: Vec<Level>,
    /// Arguments of the innermost command so far.
    arguments: usize,
    /// The options given so far.
    given: HashSet<String>,
    /// After `--`: no more options.
    only_arguments: bool,
    /// The arguments still due for the last option.
    due: Vec<Arg>,
    due_values: Values,
}

impl Position {
    fn innermost(&self) -> &Level {
        self.levels.last().expect("starts with the tool itself")
    }

    /// The options that can be used here: the command's own, and those
    /// inherited from the ones around it.
    fn options(&self) -> impl Iterator<Item = (&str, &Opt, &Values)> {
        let last = self.levels.len() - 1;
        self.levels.iter().enumerate().rev().flat_map(move |(i, level)| {
            level.command.options.0.iter().filter(move |(_, o)| i == last || o.inherited).map(|(key, o)| (key.as_str(), o, &level.values))
        })
    }

    fn option(&self, name: &str) -> Option<(&str, &Opt, &Values)> {
        self.options().find(|(key, ..)| names(key).any(|n| n == name))
    }

    fn read(words: &[Word], file: &mut SpecFile) -> Option<Position> {
        let tool = words.first()?.text.rsplit('/').next()?;
        let none = Values::default();
        let spec = file.command(tool)?;
        let mut here = Position {
            levels: vec![Level::new(spec, file, &none)],
            arguments: 0,
            given: HashSet::new(),
            only_arguments: false,
            due: Vec::new(),
            due_values: none,
        };
        for word in &words[1..words.len() - 1] {
            here.step(&word.text, file);
        }
        Some(here)
    }

    fn step(&mut self, word: &str, file: &mut SpecFile) {
        if let Some(due) = self.due.first() {
            let (optional, many) = (due.optional, due.many);
            if !((optional || many) && word.starts_with('-')) {
                if !many {
                    self.due.remove(0);
                }
                return;
            }
            self.due.clear();
        }
        if !self.only_arguments {
            if self.arguments == 0
                && let Some((_, command)) = self.innermost().command.commands.find(word)
            {
                let level = Level::new(command.clone(), file, &self.innermost().values);
                self.levels.push(level);
                return;
            }
            if word == "--" {
                self.only_arguments = true;
                return;
            }
            if word.len() > 1 && word.starts_with(['-', '+']) && self.flag(word) {
                return;
            }
        }
        self.arguments += 1;
    }

    /// Take `word` as an option, or several short ones in one word.
    /// Returns whether it is one.
    fn flag(&mut self, word: &str) -> bool {
        let take = |here: &mut Position, name: &str, has_value: bool| {
            let Some((key, option, values)) = here.option(name) else { return false };
            let given: Vec<String> = names(key).map(str::to_string).collect();
            let separate = !option.equals && option.separator.is_none();
            let (due, values) = (option.args.clone(), values.clone());
            here.given.extend(given);
            if !has_value && separate {
                here.due = due;
                here.due_values = values;
            }
            true
        };
        if take(self, word, false) {
            return true;
        }
        if let Some((name, _)) = word.split_once('=')
            && take(self, name, true)
        {
            return true;
        }
        if word.starts_with('-') && !word.starts_with("--") && !self.innermost().command.whole_flags {
            let letters: Vec<char> = word.chars().skip(1).collect();
            for (i, letter) in letters.iter().enumerate() {
                let name = format!("-{letter}");
                let last = i + 1 == letters.len();
                let takes_value = self.option(&name).is_some_and(|(_, o, _)| !o.args.is_empty());
                take(self, &name, !last);
                // `-n5`: the rest of the word is the value.
                if takes_value {
                    break;
                }
            }
        }
        // An option the spec doesn't know is still no argument.
        word.starts_with('-')
    }
}

/// The suggestions for one argument.
fn argument_rows(arg: &Arg, values: &Values) -> Vec<Row> {
    let choice = |choice: &Choice| {
        let (name, about, show, insert, priority) = match choice {
            Choice::Name(name) => (name, None, None, None, None),
            Choice::Full { name, about, show, insert, priority } => {
                (name, about.clone(), show.clone(), insert.clone(), *priority)
            }
        };
        Row {
            kind: Kind::Value,
            names: vec![name.clone()],
            show,
            about: about.unwrap_or_default(),
            insert,
            suffix: String::new(),
            priority: priority.unwrap_or(DEFAULT_PRIORITY),
            danger: false,
        }
    };
    let mut rows: Vec<Row> = arg.choices.iter().map(choice).collect();
    for name in arg.values.as_ref().map(OneOrMany::as_slice).unwrap_or_default() {
        if let Some(value) = values.get(name) {
            rows.extend(value.choices.iter().map(choice));
        }
    }
    rows
}

fn argument_at(args: &[Arg], index: usize) -> Option<&Arg> {
    args.get(index).or_else(|| args.last().filter(|arg| arg.many))
}

fn command_rows(command: &Command) -> Vec<Row> {
    let visible = command.commands.0.iter().filter(|(_, c)| !c.hidden && c.until.is_none());
    visible
        .map(|(key, c)| Row {
            kind: Kind::Command,
            names: names(key).map(str::to_string).collect(),
            show: c.show.clone(),
            about: c.about.clone().unwrap_or_default(),
            insert: c.insert.clone(),
            suffix: if c.args.first().is_some_and(|a| !a.optional) { " " } else { "" }.to_string(),
            priority: c.priority.unwrap_or(if c.rare { RARE_PRIORITY } else { DEFAULT_PRIORITY }),
            danger: c.danger,
        })
        .collect()
}

fn option_rows(here: &Position) -> Vec<Row> {
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    let known: HashSet<&str> = here.options().flat_map(|(key, ..)| names(key)).collect();
    for (key, o, _) in here.options() {
        let all: Vec<String> = names(key).map(str::to_string).collect();
        // The inner command's own option hides an inherited one.
        if o.hidden || o.until.is_some() || all.iter().any(|n| seen.contains(n)) {
            continue;
        }
        seen.extend(all.iter().cloned());
        if !o.repeat && all.iter().any(|n| here.given.contains(n)) {
            continue;
        }
        let value_needed = o.args.first().is_some_and(|a| !a.optional);
        // `--no-verify` next to `--verify`: seldom wanted, often undocumented.
        let opposite = key.strip_prefix("--no-").map(|n| format!("--{n}")).filter(|n| known.contains(n.as_str()));
        let usual = if o.rare || opposite.is_some() { RARE_PRIORITY } else { DEFAULT_PRIORITY };
        let about = o.about.clone().or_else(|| opposite.map(|n| format!("Opposite of {n}")));
        let separator = o.separator.clone().unwrap_or_else(|| if o.equals { "=" } else { " " }.to_string());
        rows.push(Row {
            kind: Kind::Option,
            names: all,
            show: o.show.clone(),
            about: about.unwrap_or_default(),
            insert: o.insert.clone(),
            suffix: if value_needed { separator } else { String::new() },
            priority: o.priority.unwrap_or(usual),
            danger: o.danger,
        });
    }
    rows
}

/// Quote what the shell would take apart. A leading `~/` keeps its meaning.
pub(crate) fn escape(text: &str) -> String {
    let (home, rest) = if text.starts_with("~/") { text.split_at(2) } else { ("", text) };
    let mut out = home.to_string();
    for (i, c) in rest.chars().enumerate() {
        let special = " \t'\"\\$`!*?[](){}<>|&;".contains(c) || (i == 0 && home.is_empty() && "#~=".contains(c));
        if special {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// How well `name` matches what was typed; lower is better.
fn rank(name: &str, typed: &str) -> Option<u8> {
    if name.starts_with(typed) {
        return Some(0);
    }
    let (name, typed) = (name.to_lowercase(), typed.to_lowercase());
    if name.starts_with(&typed) {
        Some(1)
    } else if typed.chars().count() > 1 && name.contains(&typed) {
        Some(2)
    } else {
        None
    }
}

/// What can come next on `line`. Also returns the part of the last word
/// the suggestions were matched against.
pub(crate) fn complete(line: &str, alias: Option<&str>, file: &mut SpecFile, limit: usize) -> (String, Vec<Suggestion>) {
    let nothing = || (String::new(), Vec::new());
    // The widget turns `\n` in a suggestion into a line break.
    if line.contains(['\n', '\r']) || line.contains("\\n") || line.contains("\\r") {
        return nothing();
    }
    let Some(mut words) = split(line) else { return nothing() };
    let at = command_at(&words);
    words.drain(..at);
    if words.len() < 2 {
        return nothing();
    }
    if let Some((name, text)) = alias.and_then(|a| a.split_once('='))
        && words[0].text == name
        && let Some(mut expansion) = split(text)
    {
        if expansion.last().is_some_and(|w| w.text.is_empty()) {
            expansion.pop();
        }
        if !expansion.is_empty() {
            expansion.drain(..command_at(&expansion));
            words.splice(..1, expansion);
        }
    }
    let Some(here) = Position::read(&words, file) else { return nothing() };
    let Some(last) = words.last() else { return nothing() };

    let mut typed = last.text.as_str();
    // What is already there of the word and stays: `--color=`.
    let mut kept = "";
    let mut rows = Vec::new();
    let is_option = typed.starts_with('-') && !here.only_arguments;
    if let Some(due) = here.due.first() {
        rows = argument_rows(due, &here.due_values);
        if is_option && due.optional {
            rows.extend(option_rows(&here));
        }
    } else if let Some((name, value)) = typed.split_once('=').filter(|_| is_option) {
        if let Some((_, option, values)) = here.option(name) {
            rows = option.args.first().map(|arg| argument_rows(arg, values)).unwrap_or_default();
        }
        kept = &typed[..=name.len()];
        typed = value;
    } else {
        let level = here.innermost();
        if here.arguments == 0 && !here.only_arguments {
            // Some tools have commands that look like options.
            rows = command_rows(&level.command);
        }
        if let Some(arg) = argument_at(&level.command.args, here.arguments) {
            rows.extend(argument_rows(arg, &level.values));
        }
        if (typed.is_empty() || is_option) && !here.only_arguments {
            rows.extend(option_rows(&here));
        }
    }

    let before = &line[..last.start];
    let mut found: Vec<(u8, u8, Suggestion)> = Vec::new();
    let mut seen = HashSet::new();
    for row in rows {
        let best = row.names.iter().filter_map(|n| rank(n, typed).map(|r| (r, n))).min_by_key(|(r, _)| *r);
        let Some((rank, name)) = best else { continue };
        let insert = match &row.insert {
            Some(insert) => insert.trim_end().to_string(),
            // A command like `compose up` is two words.
            None if row.kind == Kind::Command => name.clone(),
            None => escape(name),
        };
        let line_after = format!("{before}{}{insert}{}", escape(kept), row.suffix);
        // Nothing left to add.
        if line_after == line || !seen.insert(line_after.clone()) {
            continue;
        }
        let clean = |text: &str| text.replace(|c: char| c.is_control(), " ");
        let label = match &row.show {
            Some(show) => clean(show),
            None => {
                let others = row.names.iter().filter(|n| *n != name);
                clean(&std::iter::once(name).chain(others).cloned().collect::<Vec<_>>().join(", "))
            }
        };
        found.push((
            rank,
            100 - row.priority.min(100),
            Suggestion {
                kind: row.kind,
                label,
                about: clean(&row.about),
                line: line_after,
                hold: row.danger || !row.suffix.is_empty(),
                danger: row.danger,
            },
        ));
    }
    // Stable, so equals stay in the order of the spec.
    found.sort_by_key(|(rank, priority, _)| (*rank, *priority));
    let typed = typed.to_string();
    (typed, found.into_iter().take(limit).map(|(.., s)| s).collect())
}

/// One line with the typed part, then one per suggestion, tab-separated:
/// kind, `!` (dangerous) or `+` (needs a value) or `.`, label,
/// description, resulting line.
pub(crate) fn print(line: &str, alias: Option<&str>, limit: usize) {
    use std::fmt::Write;
    // No specs, no suggestions: the dropdown then shows history only.
    let Ok(mut file) = SpecFile::open(&crate::specs::path()) else { return };
    let (typed, suggestions) = complete(line, alias, &mut file, limit);
    if suggestions.is_empty() {
        return;
    }
    let mut out = format!("{}\n", typed.replace(['\t', '\n'], " "));
    for s in suggestions {
        let kind = match s.kind {
            Kind::Command => "command",
            Kind::Option => "option",
            Kind::Value => "value",
        };
        let flag = if s.danger { "!" } else if s.hold { "+" } else { "." };
        if s.line.contains(['\t', '\n']) {
            continue;
        }
        let _ = writeln!(out, "{kind}\t{flag}\t{}\t{}\t{}", s.label, s.about, s.line);
    }
    print!("{out}");
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIT: &str = r#"{"name":"git",
        "options":{"-C":{"args":[{"name":"path"}],"about":"Run in this directory"},
                   "--no-pager":{"about":"No pager"},
                   "--verbose, -v":{"inherited":true,"repeat":true}},
        "commands":{
          "commit":{"about":"Record changes","options":{
              "--message, -m":{"about":"Message","args":[{"name":"message"}]},
              "--all, -a":{"about":"Everything"},
              "--cleanup":{"equals":true,"args":[{"choices":["strip","verbatim"]}]},
              "--old":{"until":"1.0"}, "--secret":{"hidden":true}}},
          "checkout, co":{"like":"git/checkout","about":"Switch branches","args":[{"values":"refs"}]},
          "clean":{"danger":true,"rare":true},
          "clone":{"args":[{"name":"repository"}]},
          "push":{"options":{"--no-verify":{},"--verify":{"about":"Run the hooks"}}},
          "stash":{"commands":{"pop":{},"push":{}}}},
        "values":{"refs":{"choices":["HEAD","FETCH_HEAD"]}}}"#;
    const CHECKOUT: &str = r#"{"name":"git","options":{
        "--force, -f":{"about":"Throw away changes","danger":true},
        "--track, -t":{"args":[{"optional":true,"choices":["direct","inherit"]}]}}}"#;
    const PAINT: &str = r#"{"name":"paint","wholeFlags":true,
        "args":[{"choices":["a file","b"]},{"many":true,"choices":["x","y"]}],
        "options":{"-size":{"args":[{"choices":["big"]}]}}}"#;

    struct Specs(std::path::PathBuf);
    impl Specs {
        fn new(name: &str) -> Specs {
            let path = std::env::temp_dir().join(format!("sh-complete-{}-{name}", std::process::id()));
            let entries =
                [("git", "git", GIT), ("git/checkout", "git/checkout", CHECKOUT), ("paint", "paint", PAINT)];
            std::fs::write(&path, crate::specs::tests::pack(1, &entries)).unwrap();
            Specs(path)
        }
        fn all(&self, line: &str, alias: Option<&str>) -> Vec<Suggestion> {
            complete(line, alias, &mut SpecFile::open(&self.0).unwrap(), 100).1
        }
        fn lines(&self, line: &str) -> Vec<String> {
            self.all(line, None).into_iter().map(|s| s.line).collect()
        }
    }
    impl Drop for Specs {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn texts(line: &str) -> Option<Vec<String>> {
        Some(split(line)?.into_iter().map(|w| w.text).collect())
    }

    #[test]
    fn splits_the_last_command() {
        let split_is = |line: &str, want: &[&str]| assert_eq!(texts(line).unwrap(), want, "{line}");
        split_is("git che", &["git", "che"]);
        split_is("git ", &["git", ""]);
        split_is("cd x && git co", &["git", "co"]);
        split_is("a | b; (git st", &["git", "st"]);
        split_is(r#"git commit -m "a \"b\" ; c" -"#, &["git", "commit", "-m", "a \"b\" ; c", "-"]);
        split_is(r"ls a\ b 'c d", &["ls", "a b", "c d"]);
        split_is("make 2>&1 >log all", &["make", "all"]);
        assert_eq!(texts("make > lo"), None);
        assert_eq!(texts("make > "), None);
        assert_eq!(texts("git # comm"), None);
        assert_eq!(split("é && git c").unwrap()[1].start, "é && git ".len());
    }

    #[test]
    fn suggests_commands_then_options() {
        let specs = Specs::new("commands");
        assert_eq!(specs.lines("git c"), ["git commit", "git checkout ", "git clone ", "git clean"]);
        assert_eq!(specs.lines("git co")[..2], ["git commit", "git co "]);
        let all = specs.all("git ", None);
        assert_eq!((all[0].kind, all[0].label.as_str(), all[0].about.as_str()), (Kind::Command, "commit", "Record changes"));
        assert!(all.iter().any(|s| s.kind == Kind::Option && s.label == "-C"));
        assert_eq!(specs.lines("git stash p"), ["git stash pop", "git stash push"]);
        assert_eq!(specs.lines("cd /x && sudo A=1 git sta"), ["cd /x && sudo A=1 git stash"]);
        // Unknown tools, and the tool's own name.
        assert!(specs.lines("gti c").is_empty());
        assert!(specs.lines("git").is_empty());
    }

    #[test]
    fn suggests_options_that_still_fit() {
        let specs = Specs::new("options");
        assert_eq!(
            specs.lines("git commit --"),
            ["git commit --message ", "git commit --all", "git commit --cleanup=", "git commit --verbose"]
        );
        assert_eq!(specs.lines("git commit -a --a"), Vec::<String>::new(), "given already, under another name");
        assert!(specs.lines("git commit -v --v").contains(&"git commit -v --verbose".to_string()), "repeatable");
        assert_eq!(specs.lines("git commit --m"), ["git commit --message "]);
        assert!(!specs.lines("git commit --").iter().any(|l| l.contains("--no-pager")), "not inherited");
        assert_eq!(specs.all("git commit -m", None)[0].label, "-m, --message");
        assert!(specs.lines("git commit -- -").is_empty(), "no options after --");
        let push = specs.all("git push --", None);
        let labels: Vec<_> = push.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(labels[0], "--verify", "{labels:?}");
        let no = push.iter().find(|s| s.label == "--no-verify").unwrap();
        assert_eq!((no.about.as_str(), labels.last()), ("Opposite of --verify", Some(&"--no-verify")), "{labels:?}");
    }

    #[test]
    fn suggests_values() {
        let specs = Specs::new("values");
        assert_eq!(specs.lines("git commit --cleanup=v"), ["git commit --cleanup=verbatim"]);
        assert_eq!(specs.lines("git commit -am"), Vec::<String>::new());
        assert!(specs.lines("git commit -am ").is_empty(), "a message is due");
        assert!(specs.lines("git commit -am x -").contains(&"git commit -am x --cleanup=".to_string()));
        assert_eq!(specs.lines("git -C /tmp sta"), ["git -C /tmp stash"]);
        // From the outer spec's values, for a command that is in its own entry.
        assert_eq!(specs.lines("git checkout H"), ["git checkout HEAD"]);
        assert_eq!(specs.lines("git co -t in"), ["git co -t inherit"]);
        assert_eq!(specs.lines("paint a"), [r"paint a\ file"]);
        assert_eq!(specs.lines("paint b x y y"), Vec::<String>::new());
        assert_eq!(specs.lines("paint b x x ").first().unwrap(), "paint b x x x");
        assert_eq!(specs.lines("paint -size b"), ["paint -size big"]);
    }

    #[test]
    fn holds_back_what_must_not_run_yet() {
        let specs = Specs::new("hold");
        let one = |line: &str| specs.all(line, None).remove(0);
        assert!(one("git clea").danger && one("git clea").hold);
        assert!(one("git clo").hold && !one("git clo").danger);
        assert!(!one("git stas").hold);
        assert!(one("git checkout --f").danger);
    }

    #[test]
    fn follows_an_alias() {
        let specs = Specs::new("alias");
        let lines = |line: &str, alias: &str| {
            specs.all(line, Some(alias)).into_iter().map(|s| s.line).collect::<Vec<_>>()
        };
        assert_eq!(lines("g sta", "g=git"), ["g sta".to_string() + "sh"]);
        assert_eq!(lines("gc --al", "gc=git commit -v"), ["gc --all"]);
        assert_eq!(lines("g sta", "other=git"), Vec::<String>::new());
    }

    #[test]
    fn leaves_lines_alone_that_the_widget_would_garble() {
        let specs = Specs::new("garble");
        assert!(specs.lines("echo 'a\\nb'; git c").is_empty());
    }
}
