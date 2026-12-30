//! `smarthistory complete`: what can come next on a command line,
//! according to the tool's completion spec ([`crate::specs`]).
//!
//! The zsh dropdown calls this on every key, so it must stay fast: it
//! reads one spec, and prints one line per suggestion (see [`print`]).
//! What takes longer is left for a second call, see [`values`].

mod usage;
pub(crate) mod values;

use crate::specs::{Arg, Choice, Command, OneOrMany, Opt, Catalog, Value, names};
use std::cmp::Reverse;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
pub(crate) use values::{Context, Live};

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
    File,
    Folder,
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
    /// How much of the typed word stays in front of the name, in bytes:
    /// `src/` when completing a file in `src`.
    base: usize,
    /// Only insert it, even though nothing has to follow.
    hold: bool,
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
    fn new(mut command: Command, file: &mut Catalog, outer: &Values) -> Level {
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
    /// The names of each subcommand so far.
    path: Vec<Vec<String>>,
    /// Arguments of the innermost command so far.
    arguments: usize,
    /// The options given so far.
    given: HashSet<String>,
    /// After `--`: no more options.
    only_arguments: bool,
    /// The arguments still due for the last option.
    due: Vec<Arg>,
    due_values: Values,
    /// The option they are for.
    due_name: String,
}

/// The word being completed and what is around it.
struct Typing<'a> {
    tool: &'a str,
    /// The command so far, ending with `typed`.
    words: Vec<String>,
    typed: &'a str,
    context: &'a Context,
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

    fn read(words: &[Word], file: &mut Catalog, context: &Context) -> Option<Position> {
        let tool = words.first()?.text.rsplit('/').next()?;
        let none = Values::default();
        let spec = file.command(tool)?;
        let mut here = Position {
            levels: vec![Level::new(spec, file, &none)],
            path: Vec::new(),
            arguments: 0,
            given: HashSet::new(),
            only_arguments: false,
            due: Vec::new(),
            due_values: none,
            due_name: String::new(),
        };
        for word in &words[1..words.len() - 1] {
            match here.expansion(&word.text, tool, context) {
                Some(expansion) => {
                    for part in split(&expansion).unwrap_or_default().iter().filter(|w| !w.text.is_empty()) {
                        here.step(&part.text, file);
                    }
                }
                None => here.step(&word.text, file),
            }
        }
        Some(here)
    }

    /// What `word` stands for if it is one of the tool's own aliases.
    fn expansion(&self, word: &str, tool: &str, context: &Context) -> Option<String> {
        let command = &self.innermost().command;
        let first = self.levels.len() == 1 && self.arguments == 0 && self.due.is_empty() && !word.starts_with('-');
        let aliases = command.aliases.as_ref().filter(|_| first && command.commands.find(word).is_none())?;
        let rows = values::rows(tool, aliases, &[tool.to_string(), String::new()], context);
        // `!` runs a shell command, which has nothing to do with the tool.
        rows.into_iter().find(|r| r.name == word && !r.expands.starts_with('!')).map(|r| r.expands)
    }

    fn step(&mut self, word: &str, file: &mut Catalog) {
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
                && let Some((key, command)) = self.innermost().command.commands.find(word)
            {
                let names = names(key).map(str::to_string).collect();
                let level = Level::new(command.clone(), file, &self.innermost().values);
                self.path.push(names);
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
                here.due_name = name.to_string();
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

/// The kind of path an argument is, going by its name.
fn path_kind(name: &str) -> Option<&'static str> {
    let name = name.trim_start_matches('-').to_ascii_lowercase();
    let name = name.strip_suffix('s').unwrap_or(&name);
    let is = |word: &&str| {
        name.strip_suffix(*word).is_some_and(|before| !before.ends_with(|c: char| c.is_ascii_alphabetic()))
    };
    if ["file", "path", "pathspec", "filename", "filepath"].iter().any(is) {
        Some("files")
    } else if ["dir", "directory", "folder"].iter().any(is) || name.ends_with("directorie") {
        Some("folders")
    } else {
        None
    }
}

/// The suggestions for one argument. `owner` is the option it is for.
fn argument_rows(arg: &Arg, owner: &str, values: &Values, typing: &Typing) -> Vec<Row> {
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
            base: 0,
            hold: false,
            suffix: String::new(),
            priority: priority.unwrap_or(DEFAULT_PRIORITY),
            danger: false,
        }
    };
    let mut rows: Vec<Row> = arg.choices.iter().map(choice).collect();
    let mut sources: Vec<&str> =
        arg.values.as_ref().map(OneOrMany::as_slice).unwrap_or_default().iter().map(String::as_str).collect();
    if arg.values.is_none() && arg.choices.is_empty() {
        sources.extend(path_kind(arg.name.as_deref().unwrap_or(owner)));
    }
    // The specs leave these to the program that reads them.
    if typing.tool == "make" && arg.name.as_deref() == Some("target") {
        sources.push("engine:make-targets");
    }
    for name in sources {
        if name == "files" || name == "folders" || name.starts_with("files:") {
            rows.extend(path_rows(name, typing));
        } else if let Some(engine) = name.strip_prefix("engine:") {
            rows.extend(values::engine_rows(engine, &typing.words, typing.context).into_iter().map(|found| {
                // The point of these is that the shell expands them.
                let insert = (engine == "variable-references").then(|| found.name.clone());
                Row { insert, ..value_row(found, Kind::Value) }
            }));
        } else if let Some(value) = values.get(name) {
            let mut found: Vec<Row> = value.choices.iter().map(choice).collect();
            let kind = match value.kind.as_deref() {
                Some("file") => Kind::File,
                Some("folder") => Kind::Folder,
                _ => Kind::Value,
            };
            let priority = value.priority.unwrap_or(DEFAULT_PRIORITY);
            found.extend(
                values::rows(typing.tool, value, &typing.words, typing.context)
                    .into_iter()
                    .map(|found| Row { priority, ..value_row(found, kind) }),
            );
            // `--features a,b`: complete the part after the last comma.
            if let Some(separator) = &value.split {
                let base = typing.typed.rfind(separator.as_str()).map_or(0, |at| at + separator.len());
                let taken: Vec<&str> = typing.typed[..base].split(separator.as_str()).collect();
                found.retain(|row| !taken.contains(&row.names[0].as_str()));
                found.iter_mut().for_each(|row| row.base = base);
            }
            rows.extend(found);
        }
    }
    if arg.many {
        // Naming the same file or branch twice makes no sense.
        let earlier = &typing.words[1..typing.words.len() - 1];
        rows.retain(|row| row.base > 0 || !earlier.contains(&row.names[0]) || !arg.choices.is_empty());
    }
    rows
}

fn value_row(found: values::Found, kind: Kind) -> Row {
    Row {
        kind,
        names: vec![found.name],
        show: Some(found.show).filter(|show| !show.is_empty()),
        about: found.about,
        insert: None,
        base: 0,
        hold: false,
        suffix: String::new(),
        priority: DEFAULT_PRIORITY,
        danger: false,
    }
}

/// `source` is `files`, `folders` or `files:` with a pattern, which can
/// have a prefix such as `file://`.
fn path_rows(source: &str, typing: &Typing) -> Vec<Row> {
    let pattern = source.strip_prefix("files:");
    let (scheme, pattern) = match pattern.and_then(|p| p.split_once("://")) {
        Some((scheme, pattern)) => (format!("{scheme}://"), Some(pattern)),
        None => (String::new(), pattern),
    };
    let Some(path) = typing.typed.strip_prefix(scheme.as_str()) else {
        return vec![Row { hold: true, ..value_row(values::Found { name: scheme, ..Default::default() }, Kind::Value) }];
    };
    let folder = path.rfind('/').map_or(0, |at| at + 1);
    values::paths(path, source == "folders", pattern.filter(|p| !p.is_empty()), typing.context)
        .into_iter()
        .map(|mut found| {
            found.name.drain(..folder);
            let kind = if found.name.ends_with('/') { Kind::Folder } else { Kind::File };
            // A folder is only on the way to a file.
            Row {
                base: scheme.len() + folder,
                hold: kind == Kind::Folder && source != "folders",
                ..value_row(found, kind)
            }
        })
        .collect()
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
            base: 0,
            hold: false,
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
            base: 0,
            hold: false,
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
pub(crate) fn complete(
    line: &str,
    alias: Option<&str>,
    file: &mut Catalog,
    limit: usize,
    context: &Context,
) -> (String, Vec<Suggestion>) {
    let mut found = suggest(line, alias, file, limit, context);
    if context.live == Live::Run {
        // The second round is for what follows an alias of the tool: only
        // then is it known which values are needed.
        for _ in 0..2 {
            if !values::run_pending(context) {
                break;
            }
            found = suggest(line, alias, file, limit, context);
        }
    }
    found
}

/// The widget turns `\n` in a line into a line break, so a line that has
/// it for another reason would come out as a different command.
fn is_garbled(line: &str) -> bool {
    line.contains(['\n', '\r', '\t']) || line.contains("\\n") || line.contains("\\r")
}

fn suggest(
    line: &str,
    alias: Option<&str>,
    file: &mut Catalog,
    limit: usize,
    context: &Context,
) -> (String, Vec<Suggestion>) {
    let nothing = || (String::new(), Vec::new());
    if is_garbled(line) {
        return nothing();
    }
    let Some(mut words) = split(line) else { return nothing() };
    let at = command_at(&words);
    words.drain(..at);
    if words.len() < 2 {
        return nothing();
    }
    let mut starts: Vec<usage::Start> = Vec::new();
    if let Some((name, text)) = alias.and_then(|a| a.split_once('='))
        && words[0].text == name
        && let Some(mut expansion) = split(text)
    {
        if expansion.last().is_some_and(|w| w.text.is_empty()) {
            expansion.pop();
        }
        if !expansion.is_empty() {
            let typed = words.len() - 1;
            words.splice(..1, expansion);
            // The alias can stand for a wrapper: `_` for `sudo`.
            words.drain(..command_at(&words));
            if words.len() < 2 {
                return nothing();
            }
            if let Some(end) = words.len().checked_sub(typed).filter(|end| *end > 0) {
                starts.push((name.to_string(), words[1..end].iter().map(|w| w.text.clone()).collect()));
            }
        }
    }
    let Some(here) = Position::read(&words, file, context) else { return nothing() };
    let Some(last) = words.last() else { return nothing() };

    let tool = words[0].text.rsplit('/').next().unwrap_or_default();
    let typing = |typed| {
        let mut words: Vec<String> = words.iter().map(|w| w.text.clone()).collect();
        words.pop();
        words[0] = tool.to_string();
        words.push(String::from(typed));
        Typing { tool, words, typed, context }
    };
    let mut typed = last.text.as_str();
    // What is already there of the word and stays: `--color=`.
    let mut kept = "";
    let mut rows = Vec::new();
    let is_option = typed.starts_with('-') && !here.only_arguments;
    if let Some(due) = here.due.first() {
        rows = argument_rows(due, &here.due_name, &here.due_values, &typing(typed));
        if is_option && due.optional {
            rows.extend(option_rows(&here));
        }
    } else if let Some((name, value)) = typed.split_once('=').filter(|_| is_option) {
        if let Some((_, option, values)) = here.option(name) {
            rows = option.args.first().map(|arg| argument_rows(arg, name, values, &typing(value))).unwrap_or_default();
        }
        kept = &typed[..=name.len()];
        typed = value;
    } else {
        let level = here.innermost();
        if here.arguments == 0 && !here.only_arguments {
            // Some tools have commands that look like options.
            rows = command_rows(&level.command);
            if let Some(aliases) = level.command.aliases.as_ref().filter(|_| here.levels.len() == 1) {
                rows.extend(values::rows(tool, aliases, &typing(typed).words, context).into_iter().map(|mut found| {
                    found.about = format!("Alias for {}", found.expands);
                    value_row(found, Kind::Command)
                }));
            }
        }
        if let Some(arg) = argument_at(&level.command.args, here.arguments) {
            rows.extend(argument_rows(arg, "", &level.values, &typing(typed)));
        }
        if (typed.is_empty() || is_option) && !here.only_arguments {
            rows.extend(option_rows(&here));
        }
    }

    let usage = match &context.history {
        Some(history) if !rows.is_empty() => {
            starts.push((tool.to_string(), Vec::new()));
            starts.dedup_by(|a, b| a.0 == b.0);
            usage::Usage::read(history, &starts, &here.path, here.innermost().command.whole_flags)
        }
        _ => usage::Usage::default(),
    };

    let before = &line[..last.start];
    // Text the shell expands can be replaced, but not kept: that would
    // need its original quoting.
    let expands = line[last.start..].contains(['$', '`']);
    let mut matched_from = None;
    let mut found: Vec<(u8, Reverse<u32>, u8, Suggestion)> = Vec::new();
    let mut seen = HashSet::new();
    for row in rows {
        if expands && (row.base > 0 || !kept.is_empty()) {
            continue;
        }
        let (stays, typed) = typed.split_at(row.base);
        let best = row.names.iter().filter_map(|n| rank(n, typed).map(|r| (r, n))).min_by_key(|(r, _)| *r);
        let Some((rank, name)) = best else { continue };
        let insert = match &row.insert {
            Some(insert) => insert.trim_end().to_string(),
            // A command like `compose up` is two words.
            None if row.kind == Kind::Command => name.clone(),
            None => escape(name),
        };
        let line_after = format!("{before}{}{}{insert}{}", escape(kept), escape(stays), row.suffix);
        // Nothing left to add, or not what would be run.
        if line_after == line || is_garbled(&line_after) || !seen.insert(line_after.clone()) {
            continue;
        }
        matched_from.get_or_insert(row.base);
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
            Reverse(usage.of(row.kind, &row.names)),
            100 - row.priority.min(100),
            Suggestion {
                kind: row.kind,
                label,
                about: clean(&row.about),
                line: line_after,
                hold: row.hold || row.danger || !row.suffix.is_empty(),
                danger: row.danger,
            },
        ));
    }
    // Stable, so equals stay in the order of the spec.
    found.sort_by_key(|(rank, used, priority, _)| (*rank, *used, *priority));
    let typed = typed[matched_from.unwrap_or(0)..].to_string();
    (typed, found.into_iter().take(limit).map(|(.., s)| s).collect())
}

/// The first line has the typed part and, after a tab, `1` if a call with
/// [`Live::Run`] would find more, else `0`. Then one line per suggestion,
/// tab-separated: kind, flag, label, description, resulting line. The flag
/// is `!` (dangerous), `+` (needs more), `/` (a folder) or `.`.
pub(crate) fn print(line: &str, alias: Option<&str>, limit: usize, live: Live, learn: bool) {
    use std::fmt::Write;
    // No specs, no suggestions: the dropdown then shows history only.
    let mut file = Catalog::open(&crate::specs::path(), crate::specs::personal_dir());
    let socket = crate::shell_server::socket_path();
    // Private to the user, or not used at all.
    let private = crate::shell_server::prepare_socket_dir(&socket).is_ok();
    let context = Context {
        live: if private { live } else { Live::Off },
        cwd: std::env::current_dir().unwrap_or_default(),
        home: std::env::var_os("HOME").unwrap_or_default().into(),
        cache: socket.with_file_name("complete"),
        history: learn.then(crate::get_db_path),
        pending: RefCell::default(),
    };
    let (typed, suggestions) = complete(line, alias, &mut file, limit, &context);
    let pending = !context.pending.borrow().is_empty();
    if suggestions.is_empty() && !pending {
        return;
    }
    let mut out = format!("{}\t{}\n", typed.replace(['\t', '\n'], " "), u8::from(pending));
    for s in suggestions {
        let kind = match s.kind {
            Kind::Command => "command",
            Kind::Option => "option",
            Kind::Value => "value",
            Kind::File => "file",
            Kind::Folder => "folder",
        };
        let flag = match s.kind {
            _ if s.danger => "!",
            _ if s.hold => "+",
            Kind::Folder => "/",
            _ => ".",
        };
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
    const EDIT: &str = r#"{"name":"edit","args":[{"name":"FILE","many":true}],
        "options":{"--dir":{"args":[{}]},"--with":{"args":[{"values":"parts"}]},
                   "--say":{"args":[{"values":"said"}]}},
        "aliases":{"run":["edit","aliases"],"line":"{name}={expands}"},
        "values":{"parts":{"split":",","choices":["a","b","c"]},
                  "said":{"run":["git","--exec-path"],"cache":"1m","about":"Path"}}}"#;

    struct Specs(std::path::PathBuf);
    impl Specs {
        fn new(name: &str) -> Specs {
            let path = std::env::temp_dir().join(format!("sh-complete-{}-{name}", std::process::id()));
            let entries =
                [("git", "git", GIT), ("git/checkout", "git/checkout", CHECKOUT), ("paint", "paint", PAINT), ("edit", "edit", EDIT)];
            std::fs::write(&path, crate::specs::tests::pack(1, &entries)).unwrap();
            Specs(path)
        }
        fn all(&self, line: &str, alias: Option<&str>) -> Vec<Suggestion> {
            self.run(line, alias, &self.context(Live::Off))
        }
        fn context(&self, live: Live) -> Context {
            let folder = self.0.with_extension("d");
            std::fs::create_dir_all(folder.join("src/deep dir")).unwrap();
            std::fs::write(folder.join("src/main.rs"), "").unwrap();
            std::fs::write(folder.join("notes.txt"), "").unwrap();
            let cache = folder.with_extension("cache");
            Context { live, cwd: folder.clone(), home: folder, cache, history: None, pending: RefCell::default() }
        }
        fn run(&self, line: &str, alias: Option<&str>, context: &Context) -> Vec<Suggestion> {
            complete(line, alias, &mut Catalog::open(&self.0, self.0.with_extension("own")), 100, context).1
        }
        fn lines(&self, line: &str) -> Vec<String> {
            self.all(line, None).into_iter().map(|s| s.line).collect()
        }
    }
    impl Drop for Specs {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_dir_all(self.0.with_extension("d"));
            let _ = std::fs::remove_dir_all(self.0.with_extension("cache"));
            let _ = std::fs::remove_dir_all(self.0.with_extension("own"));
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
        // An alias of a wrapper is followed by the command.
        assert_eq!(lines("_ git sta", "_=sudo "), ["_ git stash"]);
        assert_eq!(lines("_ A=1 git sta", "_=sudo"), ["_ A=1 git stash"]);
        assert_eq!(lines("sg sta", "sg=sudo A=1 git"), ["sg stash"]);
        assert!(lines("_ gi", "_=sudo ").is_empty(), "still typing the command");
    }

    #[test]
    fn suggests_paths() {
        let specs = Specs::new("paths");
        assert_eq!(specs.lines("edit "), ["edit notes.txt", "edit src/", "edit --dir ", "edit --with ", "edit --say "]);
        let all = specs.all("edit src/", None);
        assert_eq!((all[0].kind, all[0].label.as_str(), all[0].line.as_str()), (Kind::Folder, "deep dir/", r"edit src/deep\ dir/"));
        assert!(all[0].hold, "a folder is no file");
        assert_eq!(specs.lines("edit notes.txt n"), Vec::<String>::new(), "given already");
        assert_eq!(specs.lines("edit --dir s"), ["edit --dir src/"], "a folder, by the option's name");
        assert!(!specs.all("edit --dir s", None)[0].hold);
        assert_eq!(specs.lines("edit ~/n"), ["edit ~/notes.txt"]);
        assert!(specs.lines("edit $HOME/n").is_empty());
        assert_eq!(specs.lines("edit --with a,"), ["edit --with a,b", "edit --with a,c"]);
        assert_eq!(path_kind("PATHSPEC"), Some("files"));
        assert_eq!(path_kind("profile"), None);
    }

    #[test]
    fn marks_what_needs_a_second_call() {
        let specs = Specs::new("live");
        let context = specs.context(Live::Cached);
        assert!(specs.run("edit --say ", None, &context).is_empty());
        assert_eq!(context.pending.borrow().len(), 1);
        let found = specs.run("edit --say ", None, &specs.context(Live::Run));
        assert_eq!((found.len(), found[0].about.as_str()), (1, "Path"));
        let context = specs.context(Live::Cached);
        assert_eq!(specs.run("edit --say ", None, &context), found);
        assert!(context.pending.borrow().is_empty());
    }

    #[test]
    fn leaves_lines_alone_that_the_widget_would_garble() {
        let specs = Specs::new("garble");
        assert!(specs.lines("echo 'a\\nb'; git c").is_empty());
        let folder = specs.context(Live::Off).cwd;
        for name in [r"x\name", r"x\rest", "x\nline", "x\ttab", r"x\other"] {
            std::fs::write(folder.join(name), "").unwrap();
        }
        assert_eq!(specs.lines("edit x"), [r"edit x\\other"]);
    }

    #[test]
    fn puts_first_what_is_used_most() {
        let specs = Specs::new("usage");
        let mut context = specs.context(Live::Off);
        let history = specs.0.with_extension("db");
        let _ = std::fs::remove_file(&history);
        let conn = rusqlite::Connection::open(&history).unwrap();
        crate::init_schema(&conn).unwrap();
        for (command, at) in ["git clean", "git clean -n", "git co HEAD -f", "gc --cleanup=strip", "gitk x"].iter().zip(1i64..) {
            conn.execute("INSERT INTO history (command, directory, session_id, timestamp) VALUES (?1, '', '', ?2)", (command, at)).unwrap();
        }
        context.history = Some(history.clone());
        let lines = |line: &str, alias: Option<&str>| {
            specs.run(line, alias, &context).into_iter().map(|s| s.line).collect::<Vec<_>>()
        };
        assert_eq!(lines("git c", None), ["git clean", "git checkout ", "git commit", "git clone "]);
        assert_eq!(lines("git commit --", None)[0], "git commit --message ", "gc isn't known to be git");
        assert_eq!(lines("gc --", Some("gc=git commit"))[0], "gc --cleanup=");
        assert_eq!(lines("gc --cleanup=", Some("gc=git commit"))[0], "gc --cleanup=strip");
        assert_eq!(lines("git co -", None)[0], "git co --force", "typed as -f, and as co");
        assert_eq!(lines("git co", None)[..2], ["git co ", "git commit"]);
        let _ = std::fs::remove_file(&history);
    }

    #[test]
    fn personal_specs_come_first() {
        let specs = Specs::new("personal");
        let own = |tool: &str, file: &str, json: &str| {
            let folder = specs.0.with_extension("own").join(tool);
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join(file), json).unwrap();
        };
        own("mine", "generated.json", r#"{"name":"mine","commands":{"go":{"args":[{"name":"WHERE"}]}}}"#);
        own("mine", "edits.json", r#"{"values":{"w":{"choices":["here","there"]}},"edit":{"go":{"args":[{"values":["w"]}]}}}"#);
        assert_eq!(specs.lines("mine "), ["mine go "]);
        assert_eq!(specs.lines("mine go t"), ["mine go there"]);

        own("paint", "generated.json", r#"{"name":"paint","commands":{"wall":{}}}"#);
        assert_eq!(specs.lines("paint "), ["paint wall"], "instead of the published one");
        assert!(specs.lines("git ch").contains(&"git checkout ".to_string()), "others stay");

        // What can't be used leaves the published one.
        own("paint", "edits.json", "{");
        assert!(specs.lines("paint ").contains(&"paint b".to_string()));
        std::fs::remove_file(specs.0.with_extension("own").join("paint/edits.json")).unwrap();
        let other = if cfg!(target_os = "macos") { "linux" } else { "macos" };
        own("paint", "source.json", &format!(r#"{{"os":"{other}"}}"#));
        assert!(specs.lines("paint ").contains(&"paint b".to_string()));

        // They work without the published ones.
        std::fs::remove_file(&specs.0).unwrap();
        assert_eq!(specs.lines("mine "), ["mine go "]);
        assert!(specs.lines("git ch").is_empty());
    }
}
