//! The values of an argument that depend on where you are: branches,
//! scripts, files, hosts. A spec describes how to get them
//! ([`crate::specs::Value`]); a few (`engine:...`) are built in here.
//!
//! Files are read right away. Commands are slower, so their output is
//! cached and the functions here only look there, noting in
//! [`Context::pending`] what would have to run. [`run_pending`] does that,
//! all at the same time. The dropdown asks for it in the background.

use crate::specs::{OneOrMany, Value, names};
use serde_json::Value as Json;
use std::cell::RefCell;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

const MAX_READ: u64 = 1_000_000;
const MAX_ENTRIES: usize = 5000;
const TIME_LIMIT: Duration = Duration::from_millis(1500);
/// How long output counts as current if the spec doesn't say.
const DEFAULT_AGE: Duration = Duration::from_secs(5);
/// How much longer output is still shown while newer isn't there: it is on
/// its way, or the command failed.
const STALE_AGE: Duration = Duration::from_secs(600);
/// A command that failed isn't run again for this long.
const RETRY_AFTER: Duration = Duration::from_secs(5);
/// Besides the tool itself, what a spec may run.
const PROGRAMS: &[&str] = &["git", "kubectl", "docker", "conda", "rustc", "npm", "tmux"];
/// Never run, even as the tool itself: their arguments can be code.
const INTERPRETERS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "dash", "ksh", "python", "python3", "node", "bun", "deno", "ruby", "perl", "php",
    "lua", "env", "xargs", "sudo", "doas", "eval", "exec", "osascript",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Live {
    /// Don't run anything.
    Off,
    /// Only use output from before.
    Cached,
    /// Run commands whose output isn't current, see [`run_pending`].
    Run,
}

/// What the values may depend on.
pub(crate) struct Context {
    pub live: Live,
    pub cwd: PathBuf,
    pub home: PathBuf,
    /// Where the output of commands is cached.
    pub cache: PathBuf,
    /// The database to learn from, `None` for the order of the spec.
    pub history: Option<PathBuf>,
    /// The commands whose output isn't current, and how long it would be.
    pub pending: RefCell<Vec<(Vec<String>, Duration)>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Found {
    pub name: String,
    pub show: String,
    pub about: String,
    /// For the aliases of a tool: what the alias stands for.
    pub expands: String,
}

fn found(name: impl Into<String>, about: &str) -> Found {
    Found { name: name.into(), about: about.to_string(), ..Found::default() }
}

/// The rows of a value. `words` is the command so far; the last one is
/// being typed.
pub(crate) fn rows(tool: &str, value: &Value, words: &[String], context: &Context) -> Vec<Found> {
    let earlier = &words[..words.len().saturating_sub(1)];
    let is_given = |option: &String| !given(earlier, &names(option).collect::<Vec<_>>()).is_empty();
    if value.when.as_ref().is_some_and(|o| !is_given(o)) || value.unless.as_ref().is_some_and(is_given) {
        return Vec::new();
    }
    let text = if let Some(file) = &value.read {
        nearest(file, context, read_text)
    } else if let Some(folder) = &value.list {
        nearest(folder, context, |path| entries_in(path, value.deep))
    } else if let Some(argv) = &value.run {
        let program = argv.first().map(String::as_str).unwrap_or_default();
        if INTERPRETERS.contains(&program) || !(program == tool || PROGRAMS.contains(&program)) {
            return Vec::new();
        }
        fill_command(argv, words).and_then(|argv| output(&argv, value.max_age(), context))
    } else {
        None
    };
    text.map(|text| parse(value, &text)).unwrap_or_default()
}

/// The built-in values. Unknown ones, from newer specs, have no rows.
pub(crate) fn engine_rows(name: &str, words: &[String], context: &Context) -> Vec<Found> {
    let typed = words.last().map(String::as_str).unwrap_or_default();
    let run = |argv: &[&str]| {
        output(&argv.iter().map(|s| s.to_string()).collect::<Vec<_>>(), DEFAULT_AGE, context).unwrap_or_default()
    };
    match name {
        "ssh-hosts" => {
            let read = |file: &str| read_text(&context.home.join(file)).unwrap_or_default();
            let user = typed.rfind('@').map_or("", |at| &typed[..=at]);
            ssh_hosts(&read(".ssh/config"), &read(".ssh/known_hosts"))
                .into_iter()
                .map(|host| found(format!("{user}{host}"), "SSH host"))
                .collect()
        }
        "processes" => run(&["ps", "-axo", "pid=,comm="])
            .lines()
            .filter_map(|line| {
                let (pid, path) = line.trim().split_once(char::is_whitespace)?;
                let program = path.trim().rsplit('/').next()?;
                Some(Found { show: format!("{pid} ({program})"), ..found(pid, path.trim()) })
            })
            .collect(),
        "process-names" => run(&["ps", "-axo", "comm="])
            .lines()
            .filter_map(|line| line.trim().rsplit('/').next())
            .filter(|name| !name.is_empty() && !name.starts_with(['(', '[', '-']))
            .map(|name| found(name, "Running process"))
            .collect(),
        "users" => accounts("passwd", "User", &run),
        "groups" => accounts("group", "Group", &run),
        "owners" => match typed.split_once(':') {
            None => accounts("passwd", "User", &run),
            Some((user, _)) => accounts("group", "Group", &run)
                .into_iter()
                .map(|group| Found { name: format!("{user}:{}", group.name), ..group })
                .collect(),
        },
        "signals" => [
            "HUP", "INT", "QUIT", "KILL", "TERM", "STOP", "CONT", "TSTP", "USR1", "USR2", "ALRM", "PIPE", "CHLD",
            "ABRT", "SEGV", "WINCH",
        ]
        .iter()
        .map(|name| found(*name, "Signal"))
        .collect(),
        "commands" => {
            let mut all = HashSet::new();
            for dir in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
                if let Some(entries) = dir.is_absolute().then(|| std::fs::read_dir(&dir).ok()).flatten() {
                    all.extend(entries.flatten().filter_map(|e| e.file_name().into_string().ok()));
                }
            }
            let mut all: Vec<_> = all.into_iter().filter(|name| !name.starts_with('.')).collect();
            all.sort();
            all.into_iter().map(|name| found(name, "Command")).collect()
        }
        "variables" | "variable-references" => {
            let mark = if name == "variables" { "" } else { "$" };
            let mut all: Vec<_> = std::env::vars_os().filter_map(|(name, _)| name.into_string().ok()).collect();
            all.sort();
            all.into_iter().map(|name| found(format!("{mark}{name}"), "Environment variable")).collect()
        }
        "directory-paths" if cfg!(target_os = "macos") => {
            let folder = typed.rfind('/').map_or("/", |at| &typed[..=at]);
            let source = words.get(1).filter(|w| !w.starts_with('-')).map_or(".", String::as_str);
            run(&["dscl", source, "-list", folder])
                .lines()
                .map(|line| found(format!("{folder}{}", line.trim()), "Directory record"))
                .collect()
        }
        "git-changes" => {
            let mut argv = vec!["git".to_string()];
            argv.extend(given(&words[..words.len().saturating_sub(1)], &["-C="]));
            argv.extend(["-c", "core.quotePath=false", "status", "--short"].map(str::to_string));
            git_changes(&output(&argv, Duration::from_secs(2), context).unwrap_or_default())
        }
        "make-targets" => ["GNUmakefile", "makefile", "Makefile"]
            .iter()
            .find_map(|file| read_text(&context.cwd.join(file)))
            .map(|text| make_targets(&text))
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn accounts(database: &str, about: &str, run: &dyn Fn(&[&str]) -> String) -> Vec<Found> {
    // macOS has no `getent`; its system accounts are in the file.
    let text = if cfg!(target_os = "macos") {
        std::fs::read_to_string(Path::new("/etc").join(database)).unwrap_or_default()
    } else {
        run(&["getent", database])
    };
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split(':');
            let name = fields.next().filter(|n| !n.is_empty() && !n.starts_with(['_', '#']))?;
            Some(found(name, &format!("{about} {}", fields.nth(1).unwrap_or_default())))
        })
        .collect()
}

fn ssh_hosts(config: &str, known: &str) -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    for line in config.lines() {
        let line = line.trim();
        if line.get(..4).is_some_and(|k| k.eq_ignore_ascii_case("host")) && line[4..].starts_with([' ', '\t', '=']) {
            hosts.extend(line[4..].split([' ', '\t', '=']).filter(|h| !h.is_empty()).map(str::to_string));
        }
    }
    for line in known.lines() {
        let mut fields = line.split_whitespace().skip_while(|f| f.starts_with('@'));
        // Hashed names can't be read back.
        let Some(field) = fields.next().filter(|f| !f.starts_with(['#', '|'])) else { continue };
        // `[host]:port`
        let bare = |name: &str| match name.strip_prefix('[').and_then(|n| n.split_once(']')) {
            Some((host, _)) => host.to_string(),
            None => name.to_string(),
        };
        hosts.extend(field.split(',').map(bare));
    }
    let mut seen = HashSet::new();
    hosts.retain(|h| !h.contains(['*', '?', '!']) && seen.insert(h.clone()));
    hosts
}

fn git_changes(status: &str) -> Vec<Found> {
    status
        .lines()
        .filter_map(|line| {
            let (state, name) = (line.get(..2)?, line.get(3..)?);
            let name = name.rsplit(" -> ").next()?.trim_matches('"');
            let staged = state.ends_with(' ') && !state.starts_with([' ', '?']);
            Some(found(name, if staged { "Staged file" } else { "Changed file" }))
        })
        .collect()
}

/// The targets a makefile names itself. Doesn't run `make`, which would
/// evaluate the file.
fn make_targets(text: &str) -> Vec<Found> {
    let mut seen = HashSet::new();
    text.lines()
        .filter(|line| !line.starts_with(['\t', ' ', '#', '.']))
        .filter_map(|line| {
            let (targets, rest) = line.split_once(':')?;
            // `A := b` and `A ::= b` are variables.
            let is_rule = !rest.starts_with('=') && !rest.starts_with(":=") && !targets.contains(['=', '$', '%', '"']);
            // `target: ... ## description` is a common convention.
            let about = rest.split_once("## ").map_or("Target", |(_, about)| about.trim());
            is_rule.then_some((targets, about))
        })
        .flat_map(|(targets, about)| targets.split_whitespace().map(move |t| found(t, about)))
        .filter(|target| seen.insert(target.name.clone()))
        .collect()
}

/// Files and folders for the typed path, with their folder in front.
/// `folders` leaves out the files, `pattern` those that don't match.
pub(crate) fn paths(typed: &str, folders: bool, pattern: Option<&str>, context: &Context) -> Vec<Found> {
    let folder = typed.rfind('/').map_or("", |at| &typed[..=at]);
    let dir = match folder.strip_prefix("~/") {
        Some(rest) => context.home.join(rest),
        None => context.cwd.join(folder),
    };
    let hidden = typed[folder.len()..].starts_with('.');
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut all: Vec<Found> = entries
        .flatten()
        .take(MAX_ENTRIES)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if name.starts_with('.') != hidden {
                return None;
            }
            // Follows symbolic links, so that one to a folder is a folder.
            let is_dir = match entry.file_type().ok()? {
                kind if kind.is_symlink() => entry.path().is_dir(),
                kind => kind.is_dir(),
            };
            if !is_dir && (folders || pattern.is_some_and(|p| !matches_pattern(&name, p))) {
                return None;
            }
            Some(found(format!("{folder}{name}{}", if is_dir { "/" } else { "" }), ""))
        })
        .collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all
}

/// `*` stands for any text.
fn matches_pattern(name: &str, pattern: &str) -> bool {
    let mut parts = pattern.split('*');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = name.strip_prefix(first) else { return false };
    let mut parts: Vec<&str> = parts.collect();
    let Some(last) = parts.pop() else { return rest.is_empty() };
    for part in parts {
        let Some(at) = rest.find(part) else { return false };
        rest = &rest[at + part.len()..];
    }
    rest.ends_with(last)
}

/// Those of `names` that were given in `words`, with their values.
/// A name ending in `=` takes one: `-C=` stands for `-C dir`.
fn given(words: &[String], names: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for (i, word) in words.iter().enumerate().skip(1) {
        for name in names {
            let option = name.trim_end_matches('=');
            let takes_value = option != *name;
            if word == option {
                out.extend(words[i..].iter().take(if takes_value { 2 } else { 1 }).cloned());
            } else if takes_value && option.starts_with("--") && word.starts_with(name) {
                out.push(word.clone());
            }
        }
    }
    out
}

/// Fill in the placeholders of a spec's command: `{typed}`,
/// `{before:SEP}`, `{previous}`, `{given:-a,-b=}` and
/// `{after COMMAND:-a,-b=}`. `None` if there is nothing to ask for yet.
fn fill_command(template: &[String], words: &[String]) -> Option<Vec<String>> {
    let typed = words.last().map(String::as_str).unwrap_or_default();
    let earlier = &words[..words.len().saturating_sub(1)];
    // What was typed must not turn into an option of the command.
    let plain = |text: &str| (!text.is_empty() && !text.starts_with('-')).then(|| text.to_string());
    let mut out = Vec::new();
    for word in template {
        let Some(inner) = word.strip_prefix('{').and_then(|w| w.strip_suffix('}')) else {
            out.push(word.clone());
            continue;
        };
        let (kind, detail) = inner.split_once(':').unwrap_or((inner, ""));
        let options: Vec<&str> = names(detail).collect();
        match kind {
            "typed" => out.push(plain(typed)?),
            "before" => out.push(plain(&typed[..typed.find(detail).unwrap_or(0)])?),
            "previous" => out.push(plain(earlier.last()?)?),
            "given" => out.extend(given(earlier, &options)),
            _ => match kind.strip_prefix("after ") {
                // Only the options directly after that word.
                Some(command) => {
                    if let Some(at) = earlier.iter().position(|w| w == command) {
                        let mut end = at + 1;
                        while earlier.get(end).is_some_and(|w| w.starts_with('-')) {
                            let takes_value = options.iter().any(|o| o.strip_suffix('=') == Some(&earlier[end]));
                            end += if takes_value { 2 } else { 1 };
                        }
                        out.extend(given(&earlier[at..end.min(earlier.len())], &options));
                    }
                }
                None => out.push(word.clone()),
            },
        }
    }
    Some(out)
}

/// Look for `name` here and in the folders above, or in the home folder.
fn nearest(name: &str, context: &Context, get: impl Fn(&Path) -> Option<String>) -> Option<String> {
    match name.strip_prefix("~/") {
        Some(rest) => get(&context.home.join(rest)),
        None => context.cwd.ancestors().find_map(|dir| get(&dir.join(name))),
    }
}

fn read_text(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    if let Some(start) = name.strip_suffix('*') {
        let mut files: Vec<PathBuf> = std::fs::read_dir(path.parent()?)
            .ok()?
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(start))
            .map(|e| e.path())
            .collect();
        files.sort();
        return Some(files.iter().filter_map(|f| read_text(f)).collect::<Vec<_>>().join("\n"));
    }
    // A pipe with that name would block.
    if !path.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(MAX_READ).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    Some(text.trim_start_matches('\u{feff}').to_string())
}

fn entries_in(root: &Path, deep: bool) -> Option<String> {
    let mut out = Vec::new();
    let mut waiting = std::collections::VecDeque::from([String::new()]);
    while let Some(folder) = waiting.pop_front() {
        let Ok(entries) = std::fs::read_dir(root.join(&folder)) else {
            if folder.is_empty() {
                return None;
            }
            continue;
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else { continue };
            if name.starts_with('.') || (deep && name == "node_modules") {
                continue;
            }
            let path = format!("{folder}{name}");
            if entry.path().is_dir() {
                let below = entry.file_type().is_ok_and(|t| t.is_dir()) && path.matches('/').count() < 5;
                if deep && below {
                    waiting.push_back(format!("{path}/"));
                }
                out.push(format!("{path}/"));
            } else {
                out.push(path);
            }
        }
        if out.len() >= MAX_ENTRIES {
            break;
        }
    }
    out.sort();
    Some(out.join("\n"))
}

impl Value {
    fn max_age(&self) -> Duration {
        let parsed = self.cache.as_deref().and_then(|text| {
            let unit = match text.chars().last()? {
                's' => 1,
                'm' => 60,
                'h' => 3600,
                'd' => 86400,
                _ => return None,
            };
            Some(Duration::from_secs(text[..text.len() - 1].parse::<u64>().ok()? * unit))
        });
        parsed.unwrap_or(DEFAULT_AGE)
    }
}

/// Run everything in [`Context::pending`] and empty it. `false` if there
/// was nothing to do.
pub(crate) fn run_pending(context: &Context) -> bool {
    let pending = context.pending.take();
    let (cwd, cache) = (&context.cwd, &context.cache);
    std::thread::scope(|scope| {
        for (argv, max_age) in &pending {
            scope.spawn(move || refresh(argv, *max_age, cwd, cache));
        }
    });
    !pending.is_empty()
}

/// Where the output of a command is cached.
fn cache_file(argv: &[String], cwd: &Path, cache: &Path) -> PathBuf {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (argv, cwd).hash(&mut hasher);
    // Which cluster, account or repository a tool talks to.
    for name in ["PATH", "HOME", "KUBECONFIG", "AWS_PROFILE", "DOCKER_HOST", "DOCKER_CONTEXT", "GIT_DIR"] {
        std::env::var_os(name).hash(&mut hasher);
    }
    cache.join(format!("{:016x}", hasher.finish()))
}

fn read_cached(file: &Path, limit: Duration) -> Option<String> {
    let age = SystemTime::now().duration_since(file.metadata().ok()?.modified().ok()?).unwrap_or_default();
    if age > limit { None } else { std::fs::read_to_string(file).ok() }
}

/// The output of a command from the cache, even if it isn't current.
fn output(argv: &[String], max_age: Duration, context: &Context) -> Option<String> {
    if context.live == Live::Off {
        return None;
    }
    let file = cache_file(argv, &context.cwd, &context.cache);
    read_cached(&file, max_age).or_else(|| {
        let mut pending = context.pending.borrow_mut();
        if !failed_recently(&file) && !pending.iter().any(|(other, _)| other == argv) {
            pending.push((argv.to_vec(), max_age));
        }
        read_cached(&file, max_age.saturating_add(STALE_AGE))
    })
}

/// Next to the output of a command: exists if it failed the last time.
fn failure_file(file: &Path) -> PathBuf {
    file.with_extension("failed")
}

fn failed_recently(file: &Path) -> bool {
    read_cached(&failure_file(file), RETRY_AFTER).is_some()
}

/// Run a command and cache its output. If it fails, the output from before
/// stays, and the command isn't run on every key.
fn refresh(argv: &[String], max_age: Duration, cwd: &Path, cache: &Path) {
    let file = cache_file(argv, cwd, cache);
    if std::fs::DirBuilder::new().recursive(true).mode(0o700).create(cache).is_err() {
        return;
    }
    // One run at a time: every key asks again while a slow one is running.
    let lock = file.with_extension("run");
    let started = Instant::now();
    while std::fs::OpenOptions::new().write(true).create_new(true).open(&lock).is_err() {
        let abandoned = lock
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().unwrap_or_default() > TIME_LIMIT * 2);
        if abandoned {
            let _ = std::fs::remove_file(&lock);
        } else if started.elapsed() > TIME_LIMIT {
            return;
        } else {
            std::thread::sleep(Duration::from_millis(20));
        }
        if read_cached(&file, max_age).is_some() || failed_recently(&file) {
            return;
        }
    }
    let Some(text) = run(argv, cwd) else {
        let _ = std::fs::write(failure_file(&file), "");
        let _ = std::fs::remove_file(&lock);
        return;
    };
    let _ = std::fs::remove_file(failure_file(&file));
    let temporary = file.with_extension(std::process::id().to_string());
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .and_then(|mut f| std::io::Write::write_all(&mut f, text.as_bytes()))
        .and_then(|()| std::fs::rename(&temporary, &file));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    let _ = std::fs::remove_file(&lock);
    clean_up(cache);
}

/// Drop output nobody will read anymore, now and then.
fn clean_up(cache: &Path) {
    let marker = cache.join("cleaned");
    let recent = |path: &Path, limit| {
        path.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().unwrap_or_default() < limit)
    };
    if recent(&marker, Duration::from_secs(3600)) {
        return;
    }
    let _ = std::fs::write(&marker, "");
    for entry in std::fs::read_dir(cache).into_iter().flatten().flatten() {
        if !recent(&entry.path(), Duration::from_secs(86400)) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Run a command, without a shell or a terminal, for at most
/// [`TIME_LIMIT`]. Its output if it succeeded.
fn run(argv: &[String], cwd: &Path) -> Option<String> {
    let mut child = Command::new(argv.first()?)
        .args(&argv[1..])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env("NO_COLOR", "1")
        .env("TERM", "dumb")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        // A repository can name a program to run for `git status`. Typing
        // in it must not start that.
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.fsmonitor")
        .env("GIT_CONFIG_VALUE_0", "false")
        // Its own group, to stop what it started along with it.
        .process_group(0)
        .spawn()
        .ok()?;
    let deadline = Instant::now() + TIME_LIMIT;
    let mut pipe = child.stdout.take()?;
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = pipe.by_ref().take(MAX_READ * 4).read_to_end(&mut bytes);
        let _ = sender.send(bytes);
    });
    let bytes = receiver.recv_timeout(TIME_LIMIT).ok();
    // The end of the output isn't the end of the command.
    while bytes.is_some() {
        match child.try_wait() {
            Ok(Some(status)) => return bytes.filter(|_| status.success()).map(|b| String::from_utf8_lossy(&b).into_owned()),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(2)),
            _ => break,
        }
    }
    // SAFETY: signals the process group created for the child, which
    // hasn't been waited for, so its id can't belong to another.
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.wait();
    None
}

fn field<'a>(item: &'a Json, path: &str) -> Option<&'a Json> {
    path.split('.').try_fold(item, |value, key| value.get(key))
}

fn text_of(value: Option<&Json>) -> String {
    match value {
        Some(Json::String(text)) => text.split(['\r', '\n']).map(str::trim).collect::<Vec<_>>().join(" ").trim().into(),
        Some(Json::Number(number)) => number.to_string(),
        Some(Json::Array(items)) => {
            items.iter().map(|i| text_of(Some(i))).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", ")
        }
        _ => String::new(),
    }
}

/// `"{name} ({kind})"` with the fields of `item`, or just a field's name.
fn fill(template: Option<&str>, item: &Json) -> String {
    let Some(template) = template else { return String::new() };
    if !template.contains('{') {
        return text_of(field(item, template));
    }
    let mut out = String::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('{') {
        out.push_str(before);
        let Some((path, after)) = after.split_once('}') else { break };
        out.push_str(&text_of(field(item, path)));
        rest = after;
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// The items at a path such as `packages[].targets[]`. The entries of an
/// object become `{"key":...,"value":...}`.
fn select(data: &Json, path: Option<&str>) -> Vec<Json> {
    let mut items = vec![data.clone()];
    for part in path.filter(|p| *p != ".").into_iter().flat_map(|p| p.split('.')) {
        let key = part.trim_end_matches("[]");
        items = items.iter().filter_map(|i| i.get(key).cloned()).collect();
        if key != part {
            items = items.into_iter().filter_map(|i| if let Json::Array(a) = i { Some(a) } else { None }).flatten().collect();
        }
    }
    if path.is_some_and(|p| p.ends_with("[]")) {
        return items;
    }
    items
        .into_iter()
        .flat_map(|item| match item {
            Json::Array(items) => items,
            Json::Null => Vec::new(),
            Json::Object(entries) if path.is_some() => {
                entries.into_iter().map(|(key, value)| serde_json::json!({"key": key, "value": value})).collect()
            }
            item => vec![item],
        })
        .collect()
}

/// Take a line apart by a template such as `{name}\t{about} (`. A space in
/// it stands for any number of them, `{}` for something to ignore.
fn match_line(template: &str, line: &str) -> Option<Json> {
    // Where `literal` starts and ends in `text`.
    fn find(text: &str, literal: &str) -> Option<(usize, usize)> {
        let starts = text.char_indices().map(|(i, _)| i);
        starts.into_iter().find_map(|at| Some((at, at + matched(&text[at..], literal)?)))
    }
    fn matched(text: &str, literal: &str) -> Option<usize> {
        let mut rest = text;
        let mut chars = literal.chars().peekable();
        while let Some(c) = chars.next() {
            if c == ' ' {
                while chars.next_if_eq(&' ').is_some() {}
                let trimmed = rest.trim_start();
                if trimmed.len() == rest.len() {
                    return None;
                }
                rest = trimmed;
            } else {
                rest = rest.strip_prefix(c)?;
            }
        }
        Some(text.len() - rest.len())
    }
    let mut item = serde_json::Map::new();
    let (start, mut template) = template.split_once('{')?;
    let mut rest = &line[matched(line, start)?..];
    loop {
        let (name, after) = template.split_once('}')?;
        let (literal, next) = after.split_once('{').map_or((after, None), |(l, n)| (l, Some(n)));
        let (end, resume) = if literal.is_empty() { (rest.len(), rest.len()) } else { find(rest, literal)? };
        if !name.is_empty() {
            item.insert(name.to_string(), Json::String(rest[..end].to_string()));
        }
        rest = &rest[resume..];
        match next {
            Some(next) => template = next,
            None => return Some(Json::Object(item)),
        }
    }
}

fn parse(value: &Value, text: &str) -> Vec<Found> {
    let row = |name: String, show: String, about: String, expands: String| {
        let about = if about.is_empty() { value.about.clone().unwrap_or_default() } else { about };
        (!name.is_empty()).then_some(Found { name, show, about, expands })
    };
    let each = value.each.as_ref();
    let filled = |item: &Json| {
        let each = each?;
        row(fill(Some(&each.name), item), fill(each.show.as_deref(), item), fill(each.about.as_deref(), item), String::new())
    };
    let lines = value.line.as_ref().map(OneOrMany::as_slice).unwrap_or_default();
    if each.is_some() && lines.is_empty() {
        // One document, or one per line.
        let data = serde_json::from_str(text)
            .unwrap_or_else(|_| Json::Array(text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()));
        let paths: Vec<Option<&str>> = match &value.from {
            Some(from) => from.as_slice().iter().map(|p| Some(p.as_str())).collect(),
            None => vec![None],
        };
        let wanted = |item: &Json| {
            value.only.iter().all(|(path, wanted)| match field(item, path) {
                Some(Json::Array(items)) => items.iter().any(|i| i.as_str() == Some(wanted)),
                other => other.and_then(Json::as_str) == Some(wanted),
            })
        };
        return paths
            .into_iter()
            .flat_map(|path| select(&data, path))
            .map(|item| if item.is_object() { item } else { serde_json::json!({"value": item}) })
            .filter(wanted)
            .filter_map(|item| filled(&item))
            .collect();
    }
    text.lines()
        .skip(value.skip)
        .flat_map(|line| match &value.between {
            Some(between) => line.split(between.as_str()).collect(),
            None => vec![line],
        })
        .map(str::trim)
        .filter(|line| !line.is_empty() && line.len() <= 2000 && !value.omit.iter().any(|o| line.starts_with(o)))
        .filter_map(|line| {
            if lines.is_empty() {
                return row(line.to_string(), String::new(), String::new(), String::new());
            }
            let item = lines.iter().find_map(|template| match_line(template, line))?;
            if each.is_some() {
                return filled(&item);
            }
            let get = |name: &str| text_of(item.get(name));
            row(get("name"), get("show"), get("about"), get("expands"))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(json: &str) -> Value {
        serde_json::from_str(json).unwrap()
    }
    fn words(line: &str) -> Vec<String> {
        line.split(' ').map(str::to_string).collect()
    }
    fn parsed(json: &str, text: &str) -> Vec<(String, String)> {
        parse(&value(json), text).into_iter().map(|f| (f.name, f.about)).collect()
    }
    fn pairs(want: &[(&str, &str)]) -> Vec<(String, String)> {
        want.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    struct Place(Context);
    impl Place {
        fn new(name: &str, live: Live) -> Place {
            let root = std::env::temp_dir().join(format!("sh-values-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("home/project/src")).unwrap();
            Place(Context {
                history: None,
                live,
                cwd: root.join("home/project/src"),
                home: root.join("home"),
                cache: root.join("cache"),
                pending: RefCell::default(),
            })
        }
    }
    impl Drop for Place {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.0.cache.parent().unwrap());
        }
    }

    #[test]
    fn takes_lines_apart() {
        assert_eq!(
            parsed(r#"{"line":"{name} {about}"}"#, "main   Current branch\nold Local branch\n\n"),
            pairs(&[("main", "Current branch"), ("old", "Local branch")])
        );
        assert_eq!(
            parsed(r#"{"line":"{name}\t{about} ("}"#, "origin\tgit@x:y (fetch)\nbroken"),
            pairs(&[("origin", "git@x:y")])
        );
        assert_eq!(
            parsed(r##"{"line":["* {name}","{name}"],"skip":1,"omit":["#"],"about":"Env"}"##, "HEAD\n* a\nb\n# c"),
            pairs(&[("a", "Env"), ("b", "Env")])
        );
        assert_eq!(parsed(r#"{"between":","}"#, "a, b"), pairs(&[("a", ""), ("b", "")]));
    }

    #[test]
    fn selects_from_json() {
        let package = r#"{"scripts":{"build":"tsc","test":"jest"},"workspaces":["a","b"]}"#;
        assert_eq!(
            parsed(r#"{"from":"scripts","each":{"name":"key","about":"value"}}"#, package),
            pairs(&[("build", "tsc"), ("test", "jest")])
        );
        assert_eq!(parsed(r#"{"from":"workspaces","each":{"name":"value"}}"#, package), pairs(&[("a", ""), ("b", "")]));
        assert_eq!(
            parsed(
                r#"{"from":"packages[].targets[]","where":{"kind":"bin"},"each":{"name":"name","about":"{kind}!"}}"#,
                r#"{"packages":[{"targets":[{"name":"x","kind":["bin"]},{"name":"y","kind":["lib"]}]}]}"#
            ),
            pairs(&[("x", "bin!")])
        );
        assert_eq!(parsed(r#"{"each":{"name":"Names"}}"#, "{\"Names\":\"c1\"}\n{\"Names\":\"c2\"}"), pairs(&[("c1", ""), ("c2", "")]));
    }

    #[test]
    fn fills_in_commands() {
        let fill = |template: &str, line: &str| fill_command(&words(template), &words(line)).map(|w| w.join(" "));
        let after = ["git".to_string(), "{after git:-C=,--git-dir=}".into(), "branch".into()];
        let filled = |line: &str| fill_command(&after, &words(line)).unwrap().join(" ");
        assert_eq!(filled("git -C /x checkout "), "git -C /x branch");
        assert_eq!(filled("git checkout -C /x "), "git branch");
        assert_eq!(fill("npm search {typed}", "npm i lod").unwrap(), "npm search lod");
        assert_eq!(fill("npm search {typed}", "npm i --x"), None, "must not become an option");
        assert_eq!(fill("d {given:--staged}", "git diff --staged ").unwrap(), "d --staged");
        assert_eq!(fill("d {previous}", "d a ").unwrap(), "d a");
    }

    #[test]
    fn runs_only_what_it_may() {
        let place = Place::new("may", Live::Run);
        let rows = |tool: &str, json: &str| {
            rows(tool, &value(json), &words("x "), &place.0);
            run_pending(&place.0);
            rows(tool, &value(json), &words("x "), &place.0).len()
        };
        assert_eq!(rows("echo", r#"{"run":["echo","hi"]}"#), 1);
        assert_eq!(rows("other", r#"{"run":["echo","hi"]}"#), 0);
        assert_eq!(rows("sh", r#"{"run":["sh","-c","echo hi"]}"#), 0);
        assert_eq!(rows("x", r#"{"run":["/bin/echo","hi"]}"#), 0);
    }

    #[test]
    fn asks_in_the_background_and_caches() {
        let mut place = Place::new("cache", Live::Cached);
        let value = value(r#"{"run":["date","+%N"],"cache":"1m"}"#);
        let get = |place: &Place| rows("date", &value, &words("date "), &place.0);
        assert!(get(&place).is_empty() && get(&place).is_empty());
        assert_eq!(place.0.pending.borrow().len(), 1, "once");
        assert!(run_pending(&place.0));
        let first = get(&place);
        assert_eq!(first.len(), 1);
        assert_eq!(get(&place), first);
        assert!(!run_pending(&place.0));
        place.0.live = Live::Off;
        assert!(get(&place).is_empty());
    }

    #[test]
    fn runs_commands_at_the_same_time() {
        let place = Place::new("parallel", Live::Run);
        for i in 0..4 {
            output(&["sleep".into(), format!("0.{}", 60 + i)], DEFAULT_AGE, &place.0);
        }
        let started = Instant::now();
        assert!(run_pending(&place.0));
        assert!(started.elapsed() < Duration::from_millis(1800), "{:?}", started.elapsed());
    }

    #[test]
    fn gives_up_on_slow_commands() {
        let started = Instant::now();
        assert_eq!(run(&words("sleep 20"), Path::new("/")), None);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(run(&words("false"), Path::new("/")), None);
        assert_eq!(run(&words("no-such-program-here"), Path::new("/")), None);
    }

    #[test]
    fn gives_up_on_commands_that_only_close_their_output() {
        let argv = ["sh", "-c", "echo a; exec >&-; exec sleep 20"].map(String::from);
        let started = Instant::now();
        assert_eq!(run(&argv, Path::new("/")), None);
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
        // One that only takes a moment to end is fine.
        let argv = ["sh", "-c", "echo a; exec >&-; exec sleep 0.1"].map(String::from);
        assert_eq!(run(&argv, Path::new("/")).as_deref(), Some("a\n"));
    }

    #[test]
    fn keeps_the_output_when_a_command_fails() {
        let place = Place::new("fails", Live::Cached);
        let source = place.0.cwd.join("list");
        let argv = ["cat".to_string(), "list".into()];
        let hour = Duration::from_secs(3600);
        let get = || output(&argv, hour, &place.0);
        let file = cache_file(&argv, &place.0.cwd, &place.0.cache);
        let age = |file: &Path, by: Duration| {
            let file = std::fs::File::options().write(true).open(file).unwrap();
            file.set_modified(SystemTime::now() - by).unwrap();
        };

        // Fails at first: no output, and no other try right away.
        assert_eq!(get(), None);
        assert!(run_pending(&place.0));
        assert_eq!(get(), None);
        assert!(!run_pending(&place.0), "not on every key");
        // Works a moment later, although the output is good for an hour.
        std::fs::write(&source, "a\n").unwrap();
        age(&failure_file(&file), RETRY_AFTER * 2);
        assert_eq!(get(), None);
        assert!(run_pending(&place.0));
        assert_eq!(get().as_deref(), Some("a\n"));
        assert!(!failure_file(&file).exists());

        // Fails again once that is over: the old output is still shown.
        std::fs::remove_file(&source).unwrap();
        age(&file, hour + Duration::from_secs(60));
        assert_eq!(get().as_deref(), Some("a\n"));
        assert!(run_pending(&place.0));
        assert_eq!(get().as_deref(), Some("a\n"));
        assert!(!run_pending(&place.0));
        // But not forever.
        age(&file, hour + STALE_AGE * 2);
        assert_eq!(get(), None);
    }

    #[test]
    fn finds_files() {
        let place = Place::new("files", Live::Off);
        let project = place.0.cwd.parent().unwrap().to_path_buf();
        std::fs::write(project.join("package.json"), r#"{"scripts":{"dev":"vite"}}"#).unwrap();
        for file in ["a.toml", "b.rs", ".env"] {
            std::fs::write(place.0.cwd.join(file), "").unwrap();
        }
        std::fs::create_dir(place.0.cwd.join("sub")).unwrap();
        let scripts = value(r#"{"read":"package.json","from":"scripts","each":{"name":"key"}}"#);
        assert_eq!(rows("npm", &scripts, &words("npm run "), &place.0)[0].name, "dev", "in the folder above");
        let list = |typed: &str, folders: bool, pattern: Option<&str>| {
            paths(typed, folders, pattern, &place.0).into_iter().map(|f| f.name).collect::<Vec<_>>()
        };
        assert_eq!(list("", false, None), ["a.toml", "b.rs", "sub/"]);
        assert_eq!(list("../", true, None), ["../src/"]);
        assert_eq!(list("", false, Some("*.toml")), ["a.toml", "sub/"]);
        assert_eq!(list(".", false, None), [".env"]);
        assert_eq!(list("~/", true, None), ["~/project/"]);
    }

    #[test]
    fn reads_hosts_changes_and_targets() {
        assert_eq!(
            ssh_hosts("Host a b\n  HostName x\nhost=c\nHost *.d", "a,1.2.3.4 ssh-rsa A\n|1|h= ssh-rsa B\n[e]:22 ssh-rsa C"),
            ["a", "b", "c", "1.2.3.4", "e"]
        );
        let changes: Vec<_> = git_changes("M  a\n M b\n?? \"c d\"\nR  x -> y\n").into_iter().map(|f| (f.name, f.about)).collect();
        assert_eq!(
            changes,
            pairs(&[("a", "Staged file"), ("b", "Changed file"), ("c d", "Changed file"), ("y", "Staged file")])
        );
        let makefile = "CC := gcc\nall: build ## Everything\nbuild install: x\n\tcc a:b\n.PHONY: all\n%.o: %.c\n";
        let targets: Vec<_> = make_targets(makefile).into_iter().map(|f| (f.name, f.about)).collect();
        assert_eq!(targets, pairs(&[("all", "Everything"), ("build", "Target"), ("install", "Target")]));
    }

    #[test]
    fn pattern_matching() {
        for (name, pattern, want) in
            [("a.toml", "*.toml", true), ("a.tom", "*.toml", false), ("Dockerfile", "Dockerfile*", true), ("x", "x", true), ("xy", "x", false)]
        {
            assert_eq!(matches_pattern(name, pattern), want, "{name} {pattern}");
        }
    }
}
