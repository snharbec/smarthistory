//! Your own specs, in the folders figxit keeps them in:
//! `~/.config/figxit/specs/<tool>/` with
//!
//! - `generated.json`: the spec as read from the tool's help,
//! - `edits.json` (optional): what to `add` and `edit` in it by hand, and
//!   the `values` and `aliases` it uses,
//! - `source.json` (optional): where it comes from; `os` and `match` count.
//!
//! figxit joins them in `src/registry/merge.ts`, and so does [`merge`]. What
//! doesn't fit is left out and shown by `smarthistory specs status`.

use super::{Command, Entries, names};
use anyhow::{Context, Result, bail};
use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::{Serialize, Serializer};
use std::path::{Path, PathBuf};

/// In the paths of `edits.json`: the tool itself, and every command.
const ROOT: &str = ".";
const EVERY: &str = "*";
const MAX_BYTES: u64 = super::MAX_SPEC_BYTES;

/// JSON whose objects keep their order.
#[derive(Debug, Clone)]
enum Node {
    Object(Entries<Node>),
    List(Vec<Node>),
    Plain(serde_json::Value),
}

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Any;
        impl<'de> Visitor<'de> for Any {
            type Value = Node;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("JSON")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Node, A::Error> {
                let mut out = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    out.push(entry);
                }
                Ok(Node::Object(Entries(out)))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Node, A::Error> {
                let mut out = Vec::new();
                while let Some(item) = list.next_element()? {
                    out.push(item);
                }
                Ok(Node::List(out))
            }
            fn visit_unit<E>(self) -> Result<Node, E> {
                Ok(Node::Plain(serde_json::Value::Null))
            }
            fn visit_bool<E>(self, value: bool) -> Result<Node, E> {
                Ok(Node::Plain(value.into()))
            }
            fn visit_i64<E>(self, value: i64) -> Result<Node, E> {
                Ok(Node::Plain(value.into()))
            }
            fn visit_u64<E>(self, value: u64) -> Result<Node, E> {
                Ok(Node::Plain(value.into()))
            }
            fn visit_f64<E>(self, value: f64) -> Result<Node, E> {
                Ok(Node::Plain(value.into()))
            }
            fn visit_str<E>(self, value: &str) -> Result<Node, E> {
                Ok(Node::Plain(value.into()))
            }
        }
        deserializer.deserialize_any(Any)
    }
}

impl Serialize for Node {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Node::Object(entries) => serializer.collect_map(entries.0.iter().map(|(key, value)| (key, value))),
            Node::List(items) => serializer.collect_seq(items),
            Node::Plain(value) => value.serialize(serializer),
        }
    }
}

impl Node {
    /// The entries of an object; none of anything else.
    fn entries(&self) -> &[(String, Node)] {
        match self {
            Node::Object(entries) => &entries.0,
            _ => &[],
        }
    }

    fn get(&self, key: &str) -> Option<&Node> {
        self.entries().iter().find(|(k, _)| k == key).map(|(_, value)| value)
    }

    /// The entries of the object at `key`, which is added if missing.
    fn open(&mut self, key: &str) -> &mut Vec<(String, Node)> {
        if !matches!(self.get(key), Some(Node::Object(_))) {
            self.set(key, Node::Object(Entries::default()));
        }
        match self.get_mut(key) {
            Some(Node::Object(entries)) => &mut entries.0,
            _ => unreachable!("was just set"),
        }
    }

    fn get_mut(&mut self, key: &str) -> Option<&mut Node> {
        match self {
            Node::Object(entries) => entries.0.iter_mut().find(|(k, _)| k == key).map(|(_, value)| value),
            _ => None,
        }
    }

    fn set(&mut self, key: &str, value: Node) {
        if let Some(old) = self.get_mut(key) {
            *old = value;
            return;
        }
        if !matches!(self, Node::Object(_)) {
            *self = Node::Object(Entries::default());
        }
        if let Node::Object(entries) = self {
            entries.0.push((key.to_string(), value));
        }
    }
}

/// Where in `entries` one of the names in `key` is.
fn position(entries: &[(String, Node)], key: &str) -> Option<usize> {
    entries.iter().position(|(k, _)| names(k).any(|name| names(key).any(|n| n == name)))
}

/// Replace the fields of a command or option that `edit` has. Arguments
/// are matched by their position, and keep the fields that it doesn't have.
fn edit_fields(node: &mut Node, edit: &[(String, Node)]) {
    for (key, value) in edit {
        match (key.as_str(), value) {
            ("args", Node::List(changes)) => {
                let mut args = match node.get("args") {
                    Some(Node::List(args)) => args.clone(),
                    _ => Vec::new(),
                };
                args.resize_with(args.len().max(changes.len()), || Node::Object(Entries::default()));
                for (arg, change) in args.iter_mut().zip(changes) {
                    change.entries().iter().for_each(|(key, value)| arg.set(key, value.clone()));
                }
                node.set("args", Node::List(args));
            }
            _ => node.set(key, value.clone()),
        }
    }
}

/// Apply an edit to one command. Returns the options it doesn't have.
fn edit_command<'a>(node: &mut Node, edit: &'a Node) -> Vec<&'a str> {
    let fields: Vec<_> = edit.entries().iter().filter(|(k, _)| k != "options" && k != "commands").cloned().collect();
    edit_fields(node, &fields);
    let mut missing = Vec::new();
    for (name, change) in edit.get("options").map(Node::entries).unwrap_or_default() {
        let at = node.get("options").and_then(|options| position(options.entries(), name));
        let Some(at) = at else {
            missing.push(name.as_str());
            continue;
        };
        let (key, option) = &mut node.open("options")[at];
        let more: Vec<_> = names(name).filter(|name| names(key).all(|n| n != *name)).collect();
        if !more.is_empty() {
            *key = format!("{key}, {}", more.join(", "));
        }
        edit_fields(option, change.entries());
    }
    missing
}

/// Add the options and commands that `node` doesn't have yet.
fn add(node: &mut Node, extra: &Node) {
    for (name, option) in extra.get("options").map(Node::entries).unwrap_or_default() {
        let options = node.open("options");
        if position(options, name).is_none() {
            options.push((name.clone(), option.clone()));
        }
    }
    for (name, command) in extra.get("commands").map(Node::entries).unwrap_or_default() {
        let commands = node.open("commands");
        match position(commands, name) {
            Some(at) => add(&mut commands[at].1, command),
            None => commands.push((name.clone(), command.clone())),
        }
    }
}

/// The command at a path such as `project report`.
fn find<'a>(root: &'a mut Node, path: &str) -> Option<&'a mut Node> {
    if path == ROOT {
        return Some(root);
    }
    let mut node = root;
    for word in path.split_whitespace() {
        let at = position(node.get("commands")?.entries(), word)?;
        node = &mut node.open("commands")[at].1;
    }
    Some(node)
}

fn for_every_command(node: &mut Node, change: &mut dyn FnMut(&mut Node)) {
    change(node);
    if node.get("commands").is_some() {
        node.open("commands").iter_mut().for_each(|(_, command)| for_every_command(command, change));
    }
}

/// `-S` can be a command (of pacman, for example). It isn't an option then.
fn drop_listed_twice(node: &mut Node) {
    let commands = node.get("commands").map(Node::entries).unwrap_or_default();
    let taken: Vec<String> =
        commands.iter().flat_map(|(key, _)| names(key)).filter(|n| n.starts_with('-')).map(str::to_string).collect();
    if taken.is_empty() || node.get("options").is_none() {
        return;
    }
    node.open("options").retain_mut(|(key, _)| {
        let left: Vec<&str> = names(key).filter(|name| !taken.iter().any(|t| t == name)).collect();
        let (keep, left) = (!left.is_empty(), left.join(", "));
        *key = left;
        keep
    });
}

/// The finished spec, and what in `edits` didn't fit.
fn merge(mut spec: Node, edits: &Node, source: &Node) -> (Node, Vec<String>) {
    let mut problems = Vec::new();
    for (path, extra) in edits.get("add").map(Node::entries).unwrap_or_default() {
        match find(&mut spec, path) {
            Some(node) => add(node, extra),
            None => problems.push(format!("add \"{path}\": there is no such command")),
        }
    }
    let changes = edits.get("edit").map(Node::entries).unwrap_or_default();
    // Before the edits of single commands, which are more specific.
    for (_, edit) in changes.iter().filter(|(paths, _)| paths == EVERY) {
        for_every_command(&mut spec, &mut |node| {
            edit_command(node, edit);
        });
    }
    for (paths, edit) in changes.iter().filter(|(paths, _)| paths != EVERY) {
        for path in names(paths) {
            let Some(node) = find(&mut spec, path) else {
                problems.push(format!("edit \"{path}\": there is no such command"));
                continue;
            };
            let missing = edit_command(node, edit);
            problems.extend(missing.iter().map(|name| format!("edit \"{path}\": there is no option {name}")));
        }
    }
    for_every_command(&mut spec, &mut drop_listed_twice);
    for (from, key) in [(edits, "aliases"), (edits, "values"), (source, "os"), (source, "match")] {
        if let Some(value) = from.get(key) {
            spec.set(key, value.clone());
        }
    }
    (spec, problems)
}

/// Where figxit looks for your own specs.
pub(super) fn dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("FIGXIT_USER_SPECS") {
        return dir.into();
    }
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|dir| dir.is_absolute());
    let config = config.unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"));
    config.join("figxit/specs")
}

fn read(path: &Path) -> Result<Option<Node>> {
    let shown = || path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let size = match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() => meta.len(),
        Ok(_) => bail!("{} is not a file", shown()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(shown),
    };
    if size > MAX_BYTES {
        bail!("{} is too large", shown());
    }
    let json = std::fs::read(path).with_context(shown)?;
    let node: Node = serde_json::from_slice(&json).with_context(|| format!("{} is not JSON", shown()))?;
    if !matches!(node, Node::Object(_)) {
        bail!("{} is not an object", shown());
    }
    Ok(Some(node))
}

/// The spec in the folder `name` of `dir`, with what doesn't fit in it.
/// `None` if there is no such folder, or no `generated.json` in it.
pub(super) fn load(dir: &Path, name: &str) -> Result<Option<(Command, Vec<String>)>> {
    // `name` is what was typed. It must not lead out of the folder.
    let valid = |c: char| c.is_alphanumeric() || "_@.+-".contains(c);
    if name.is_empty() || name.starts_with('.') || !name.chars().all(valid) {
        return Ok(None);
    }
    let folder = dir.join(name);
    let Some(generated) = read(&folder.join("generated.json"))? else { return Ok(None) };
    let empty = || Node::Object(Entries::default());
    let edits = read(&folder.join("edits.json"))?.unwrap_or_else(empty);
    let source = read(&folder.join("source.json"))?.unwrap_or_else(empty);
    let (spec, problems) = merge(generated, &edits, &source);
    let spec = serde_json::from_slice(&serde_json::to_vec(&spec)?).context("not a valid spec")?;
    Ok(Some((spec, problems)))
}

/// The tools with a folder in `dir`.
pub(super) fn tools(dir: &Path) -> Vec<String> {
    let mut all: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().join("generated.json").exists())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    all.sort();
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merged(generated: &str, edits: &str) -> (Command, String, Vec<String>) {
        let node = |json: &str| serde_json::from_str::<Node>(json).unwrap();
        let (spec, problems) = merge(node(generated), &node(edits), &node(r#"{"read":"clap"}"#));
        let json = serde_json::to_string(&spec).unwrap();
        (serde_json::from_str(&json).unwrap(), json, problems)
    }

    const TOOL: &str = r#"{"name":"t","checked":"1.0","options":{"--zed, -z":{"about":"Z"},"--all":{"about":"All"}},
        "commands":{"run, r":{"args":[{"name":"FILE","optional":true}],"options":{"--all":{},"--to":{"args":[{"name":"TO"}]}}},
                    "job":{"commands":{"add":{"about":"Add"}}}}}"#;

    #[test]
    fn keeps_the_order_and_everything_it_doesnt_know() {
        let (_, json, problems) = merged(TOOL, "{}");
        let plain: String = TOOL.lines().map(str::trim).collect();
        assert_eq!((json, problems), (plain, vec![]));
    }

    #[test]
    fn edits_commands_options_and_arguments() {
        let (spec, _, problems) = merged(
            TOOL,
            r#"{"values":{"v":{"choices":["a"]}},"aliases":{"run":["t","aliases"]},"edit":{
                "r, job add":{"danger":true,"about":"New","args":[{"values":["v"]},{"name":"more"}]},
                "run":{"about":"Later wins","options":{"--to, -t":{"args":[{"values":"files"}]}}},
                "*":{"options":{"--all":{"about":"Everything"}}},
                ".":{"about":"The tool"}}}"#,
        );
        assert_eq!(problems, Vec::<String>::new());
        let run = &spec.commands.find("r").unwrap().1;
        assert!(run.danger && run.about.as_deref() == Some("Later wins"));
        assert_eq!(run.args.len(), 2);
        assert!(run.args[0].optional && run.args[0].name.as_deref() == Some("FILE"), "fields stay");
        assert_eq!(run.args[0].values.as_ref().unwrap().as_slice(), ["v"]);
        assert!(run.options.find("-t").unwrap().1.args[0].name.as_deref() == Some("TO"));
        for options in [&spec.options, &run.options] {
            assert_eq!(options.find("--all").unwrap().1.about.as_deref(), Some("Everything"));
        }
        assert!(spec.commands.find("job").unwrap().1.commands.find("add").unwrap().1.danger);
        assert!(spec.about.as_deref() == Some("The tool") && spec.aliases.is_some() && spec.values.contains_key("v"));
    }

    #[test]
    fn adds_what_is_missing() {
        let (spec, _, problems) = merged(
            TOOL,
            r#"{"add":{".":{"options":{"-z":{"about":"no"},"--new":{},"-S":{}},"commands":{"-S":{},
                "job":{"commands":{"add":{"about":"no"},"rm":{}}}}}}}"#,
        );
        assert_eq!(problems, Vec::<String>::new());
        assert_eq!(spec.options.find("-z").unwrap().1.about.as_deref(), Some("Z"));
        assert!(spec.options.find("--new").is_some());
        assert!(spec.options.find("-S").is_none() && spec.commands.find("-S").is_some(), "listed twice");
        let job = &spec.commands.find("job").unwrap().1.commands;
        assert!(job.find("rm").is_some() && job.find("add").unwrap().1.about.as_deref() == Some("Add"));
    }

    #[test]
    fn leaves_out_what_doesnt_fit() {
        let (spec, _, problems) = merged(
            TOOL,
            r#"{"add":{"nope":{}},"edit":{"job nope":{},"run":{"about":"Run","options":{"--nope":{}}}}}"#,
        );
        assert_eq!(
            problems,
            [
                "add \"nope\": there is no such command",
                "edit \"job nope\": there is no such command",
                "edit \"run\": there is no option --nope"
            ]
        );
        assert_eq!(spec.commands.find("run").unwrap().1.about.as_deref(), Some("Run"));
    }

    #[test]
    fn stays_in_its_folder() {
        let dir = std::env::temp_dir().join(format!("sh-personal-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("specs/ok")).unwrap();
        for folder in ["", "specs", "specs/ok"] {
            std::fs::write(dir.join(folder).join("generated.json"), r#"{"name":"x"}"#).unwrap();
        }
        let found = |name: &str| load(&dir.join("specs"), name).unwrap().is_some();
        let all = ["ok", "none", "", ".", "..", "../specs", "a/b"].map(found);
        let listed = tools(&dir.join("specs"));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(all, [true, false, false, false, false, false, false]);
        assert_eq!(listed, ["ok"]);
    }
}
