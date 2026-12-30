//! Completion specs: which subcommands, options and values a tool takes.
//!
//! The specs come from figxit-specs
//! (<https://github.com/en3sis/figxit-specs>, MIT), partly derived from
//! withfig/autocomplete (MIT). They are data, not code. All of them are in
//! one file:
//!
//! 1. a base64 Ed25519 signature of everything after this line,
//! 2. a JSON index `{"format":2,"released":<unix time>,"tools":{"<key>":
//!    ["<name>",<offset>,<length>],...}}`, offsets counted from line 3,
//! 3. one gzip-compressed JSON spec after the other.
//!
//! A tool can have several specs (for example one per operating system),
//! and a large one is split: the command `checkout` of `git` then has
//! `"like": "git/checkout"`, which names the entry with the rest.
//!
//! The file is only downloaded by `smarthistory specs update`. The
//! signature is checked there and not on every read: completion runs on
//! every key, and the file is the user's own afterwards.
//!
//! Your own specs come first, see [`personal`].

mod personal;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde::de::{Deserializer, MapAccess, Visitor};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const URL: &str = "https://github.com/en3sis/figxit-specs/releases/latest/download/figxit-specs";
/// The raw Ed25519 public key figxit-specs signs its releases with.
const PUBLIC_KEY: [u8; 32] = [
    0x03, 0x90, 0xf6, 0xe5, 0x7a, 0xbe, 0x10, 0x83, 0x8c, 0xc6, 0x3d, 0xf4, 0xf8, 0xc0, 0x35, 0x77,
    0x42, 0x5c, 0xb8, 0x5a, 0x1b, 0x28, 0x4e, 0x30, 0x8d, 0x92, 0x98, 0x9e, 0xc5, 0x81, 0x42, 0xca,
];
const MAX_BYTES: u64 = 64_000_000;
/// More than any spec so far unpacks to (2.2 MB), as a limit for damaged files.
const MAX_SPEC_BYTES: u64 = 16_000_000;

/// The entries of a JSON object in the order of the file, which is the
/// order the tool's own help lists them in.
#[derive(Debug, Clone)]
pub(crate) struct Entries<T>(pub Vec<(String, T)>);

impl<T> Default for Entries<T> {
    fn default() -> Self {
        Entries(Vec::new())
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Entries<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct InOrder<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for InOrder<T> {
            type Value = Entries<T>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Entries<T>, A::Error> {
                let mut out = Vec::with_capacity(map.size_hint().unwrap_or(0));
                while let Some(entry) = map.next_entry()? {
                    out.push(entry);
                }
                Ok(Entries(out))
            }
        }
        deserializer.deserialize_map(InOrder(std::marker::PhantomData))
    }
}

/// The names in a key such as `"checkout, co"`.
pub(crate) fn names(key: &str) -> impl Iterator<Item = &str> {
    key.split(',').map(str::trim).filter(|name| !name.is_empty())
}

impl<T> Entries<T> {
    pub(crate) fn find(&self, name: &str) -> Option<&(String, T)> {
        self.0.iter().find(|(key, _)| names(key).any(|n| n == name))
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub(crate) enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    pub(crate) fn as_slice(&self) -> &[String] {
        match self {
            OneOrMany::One(one) => std::slice::from_ref(one),
            OneOrMany::Many(many) => many,
        }
    }
}

/// A command or subcommand. The top level of a spec is one as well, and
/// the only one with the last four fields.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Command {
    pub about: Option<String>,
    pub args: Vec<Arg>,
    pub commands: Entries<Command>,
    pub options: Entries<Opt>,
    pub show: Option<String>,
    pub insert: Option<String>,
    pub priority: Option<u8>,
    pub like: Option<String>,
    /// `-abc` is one option, not `-a -b -c`.
    pub whole_flags: bool,
    pub danger: bool,
    pub rare: bool,
    pub hidden: bool,
    pub until: Option<String>,
    pub values: HashMap<String, Value>,
    /// The tool's own aliases, such as those of `git`.
    pub aliases: Option<Value>,
    pub os: Option<String>,
    #[serde(rename = "match")]
    pub matches: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Opt {
    pub about: Option<String>,
    pub args: Vec<Arg>,
    /// The value must follow a `=`.
    pub equals: bool,
    /// The value must follow this text.
    pub separator: Option<String>,
    pub show: Option<String>,
    pub insert: Option<String>,
    pub priority: Option<u8>,
    pub repeat: bool,
    /// Also an option of every subcommand.
    pub inherited: bool,
    pub danger: bool,
    pub rare: bool,
    pub hidden: bool,
    pub until: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Arg {
    pub name: Option<String>,
    pub optional: bool,
    pub many: bool,
    pub choices: Vec<Choice>,
    /// Names from the spec's `values`, or built-in ones.
    pub values: Option<OneOrMany>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub(crate) enum Choice {
    Name(String),
    Full {
        name: String,
        about: Option<String>,
        show: Option<String>,
        insert: Option<String>,
        priority: Option<u8>,
    },
}

/// Where the values of an argument come from.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Value {
    pub choices: Vec<Choice>,
    /// The output of this command.
    pub run: Option<Vec<String>>,
    /// The text of this file, here or in a folder above. A `*` at the end
    /// stands for any text.
    pub read: Option<String>,
    /// The names in this folder; with `deep`, in its folders as well.
    pub list: Option<String>,
    pub deep: bool,
    /// Where the items are, if the text is JSON.
    pub from: Option<OneOrMany>,
    pub each: Option<Each>,
    /// Only items whose fields have these values.
    #[serde(rename = "where")]
    pub only: HashMap<String, String>,
    /// How to take a line apart.
    pub line: Option<OneOrMany>,
    /// Leave out this many lines at the top, and those that start with `omit`.
    pub skip: usize,
    pub omit: Vec<String>,
    /// Separates several items in one line.
    pub between: Option<String>,
    /// Separates several values in one argument.
    pub split: Option<String>,
    pub about: Option<String>,
    pub kind: Option<String>,
    pub priority: Option<u8>,
    /// Only if one of these options was given, or none of them.
    pub when: Option<String>,
    pub unless: Option<String>,
    /// How long the output stays current (`30s`).
    pub cache: Option<String>,
}

/// Which fields of an item to show.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Each {
    pub name: String,
    pub show: Option<String>,
    pub about: Option<String>,
}

#[derive(Deserialize)]
struct Index {
    released: i64,
    tools: HashMap<String, (String, u64, u64)>,
}

impl Index {
    fn parse(line: &[u8]) -> Result<Index> {
        #[derive(Deserialize)]
        struct Format {
            format: u32,
        }
        // The rest may look different in a format we don't know.
        let Format { format } = serde_json::from_slice(line).context("the specs file has no index")?;
        if !(1..=2).contains(&format) {
            bail!("the specs file has format {format}, which needs a newer smarthistory");
        }
        serde_json::from_slice(line).context("the specs file has a damaged index")
    }
}

struct SpecFile {
    file: BufReader<std::fs::File>,
    index: Index,
    /// Where line 3 starts.
    start: u64,
}

impl SpecFile {
    fn open(path: &Path) -> Result<SpecFile> {
        let mut file = BufReader::new(std::fs::File::open(path)?);
        let mut line = Vec::new();
        let mut start = file.read_until(b'\n', &mut line)? as u64;
        line.clear();
        start += file.read_until(b'\n', &mut line)? as u64;
        Ok(SpecFile { file, index: Index::parse(&line)?, start })
    }

    /// The specs called `name` (`git`, `git/checkout`).
    fn read(&mut self, name: &str) -> Result<Vec<Command>> {
        let mut places: Vec<_> =
            self.index.tools.iter().filter(|(_, (n, ..))| n == name).map(|(k, (_, o, l))| (k.clone(), *o, *l)).collect();
        places.sort();
        let mut specs = Vec::new();
        for (_, offset, length) in places {
            self.file.seek(SeekFrom::Start(self.start + offset))?;
            let packed = (&mut self.file).take(length);
            let mut json = Vec::new();
            flate2::read::GzDecoder::new(packed).take(MAX_SPEC_BYTES).read_to_end(&mut json)?;
            specs.push(serde_json::from_slice(&json).with_context(|| format!("the spec of {name} is damaged"))?);
        }
        Ok(specs)
    }

    /// The spec called `name` for this system.
    fn command(&mut self, name: &str) -> Option<Command> {
        let mut specs = self.read(name).ok()?;
        specs.retain(is_for_this_system);
        // `match` tells variants apart by the tool's version text, which
        // isn't worth running the tool for: take the general one.
        let at = specs.iter().position(|spec| spec.matches.is_none()).unwrap_or(0);
        (at < specs.len()).then(|| specs.swap_remove(at))
    }

    fn tools(&self) -> usize {
        self.index.tools.values().filter(|(name, ..)| !name.contains('/')).count()
    }
}

fn is_for_this_system(spec: &Command) -> bool {
    let system = if cfg!(target_os = "macos") { "macos" } else { "linux" };
    spec.os.as_deref().is_none_or(|os| os == system)
}

/// All specs there are: your own, then the published ones.
pub(crate) struct Catalog {
    personal: PathBuf,
    published: Option<SpecFile>,
}

impl Catalog {
    /// Either can be missing.
    pub(crate) fn open(published: &Path, personal: PathBuf) -> Catalog {
        Catalog { personal, published: SpecFile::open(published).ok() }
    }

    /// The spec called `name`. One of your own replaces the published one,
    /// unless it can't be read.
    pub(crate) fn command(&mut self, name: &str) -> Option<Command> {
        let own = personal::load(&self.personal, name).ok().flatten().map(|(spec, _)| spec);
        own.filter(is_for_this_system).or_else(|| self.published.as_mut()?.command(name))
    }
}

/// The folder of your own specs.
pub(crate) fn personal_dir() -> PathBuf {
    personal::dir()
}

/// `completion-specs` in the directory of the history database.
pub(crate) fn path() -> PathBuf {
    crate::get_db_path().with_file_name("completion-specs")
}

/// Check the signature of a whole specs file and return its index.
fn verify(data: &[u8], key: &[u8]) -> Result<Index> {
    use base64::Engine;
    let end = data.iter().position(|b| *b == b'\n').context("not a specs file")?;
    let signature = base64::engine::general_purpose::STANDARD.decode(&data[..end]).context("not a specs file")?;
    let body = &data[end + 1..];
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
        .verify(body, &signature)
        .map_err(|_| anyhow::anyhow!("the signature of the specs file is wrong"))?;
    Index::parse(body.split(|b| *b == b'\n').next().unwrap_or_default())
}

/// Put a downloaded file in place, unless it is forged or older than the
/// one there. Returns whether that changed anything. A damaged file is
/// always replaced.
fn install(data: &[u8], key: &[u8], path: &Path) -> Result<bool> {
    let new = verify(data, key)?;
    if let Ok(current) = std::fs::read(path) {
        if current == data {
            return Ok(false);
        }
        if verify(&current, key).is_ok_and(|current| new.released < current.released) {
            bail!("the downloaded specs are older than the installed ones; keeping those");
        }
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temporary = path.with_extension(format!("{}", std::process::id()));
    let written = std::fs::File::create(&temporary)
        .and_then(|mut file| file.write_all(data).and_then(|()| file.sync_all()))
        .and_then(|()| std::fs::rename(&temporary, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written.with_context(|| format!("writing {}", path.display()))?;
    Ok(true)
}

fn describe(file: &SpecFile) -> String {
    let date = chrono::DateTime::from_timestamp(file.index.released, 0)
        .map(|t| t.format("%Y-%m-%d").to_string())
        .unwrap_or_default();
    format!("{} tools, released {date}", file.tools())
}

/// `smarthistory specs update`
pub(crate) fn update() -> Result<()> {
    let response = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(120))
        .user_agent("smarthistory")
        .build()
        .get(URL)
        .call()
        .context("downloading the completion specs")?;
    let mut data = Vec::new();
    response.into_reader().take(MAX_BYTES + 1).read_to_end(&mut data).context("downloading the completion specs")?;
    if data.len() as u64 > MAX_BYTES {
        bail!("the specs file is larger than {} MB", MAX_BYTES / 1_000_000);
    }
    let path = path();
    let changed = install(&data, &PUBLIC_KEY, &path)?;
    let state = if changed { "Updated" } else { "Already up to date" };
    println!("{state}: {}", describe(&SpecFile::open(&path)?));
    Ok(())
}

/// `smarthistory specs status`
pub(crate) fn status() -> Result<()> {
    let path = path();
    let published = path.exists().then(|| SpecFile::open(&path)).transpose();
    match &published {
        Ok(Some(file)) => println!("{}: {}", path.display(), describe(file)),
        Ok(None) => println!("No completion specs. Run `smarthistory specs update` to download them (about 8 MB)."),
        Err(_) => {}
    }
    print!("{}", describe_personal(&personal::dir()));
    published.map(|_| ())
}

/// Your own specs and what is wrong with them. Empty if there are none.
fn describe_personal(dir: &Path) -> String {
    use std::fmt::Write;
    let tools = personal::tools(dir);
    if tools.is_empty() {
        return String::new();
    }
    let mut out = format!("{}: {} of your own\n", dir.display(), tools.len());
    for tool in tools {
        let state = match personal::load(dir, &tool) {
            Ok(Some((spec, _))) if !is_for_this_system(&spec) => "not used, it is for another system".into(),
            Ok(Some((_, problems))) if problems.is_empty() => "ok".into(),
            Ok(Some((_, problems))) => format!("used, except for:\n    {}", problems.join("\n    ")),
            Ok(None) => "not used, the name can't be a command".into(),
            Err(e) => format!("not used: {e:#}"),
        };
        let _ = writeln!(out, "  {tool}: {state}");
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    fn key() -> Ed25519KeyPair {
        Ed25519KeyPair::from_seed_unchecked(&[7; 32]).unwrap()
    }

    /// A signed specs file with the given (key, name, JSON) entries.
    pub(crate) fn pack(released: i64, specs: &[(&str, &str, &str)]) -> Vec<u8> {
        use base64::Engine;
        let mut tools = serde_json::Map::new();
        let mut parts = Vec::new();
        for (key, name, json) in specs {
            let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            gz.write_all(json.as_bytes()).unwrap();
            let gz = gz.finish().unwrap();
            tools.insert((*key).into(), serde_json::json!([name, parts.len(), gz.len()]));
            parts.extend(gz);
        }
        let mut body =
            serde_json::to_vec(&serde_json::json!({"format": 2, "released": released, "tools": tools})).unwrap();
        body.push(b'\n');
        body.extend(parts);
        let signature = key().sign(&body);
        let mut data = base64::engine::general_purpose::STANDARD.encode(signature.as_ref()).into_bytes();
        data.push(b'\n');
        data.extend(body);
        data
    }

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Dir {
            let dir = std::env::temp_dir().join(format!("sh-specs-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Dir(dir)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn installs_signed_files_and_refuses_forged_or_older_ones() {
        let dir = Dir::new("install");
        let path = dir.0.join("specs");
        let public = key().public_key().as_ref().to_vec();
        let one = pack(100, &[("a", "a", r#"{"name":"a","about":"first"}"#)]);
        assert!(install(&one, &public, &path).unwrap());
        assert!(!install(&one, &public, &path).unwrap(), "same release");

        let two = pack(200, &[("a", "a", r#"{"name":"a","about":"second"}"#)]);
        let mut forged = two.clone();
        *forged.last_mut().unwrap() ^= 1;
        assert!(install(&forged, &public, &path).is_err());
        assert!(install(&two, &PUBLIC_KEY, &path).is_err(), "signed with another key");
        assert!(install(b"<html>not found</html>", &public, &path).is_err());
        let about = |path: &Path| SpecFile::open(path).unwrap().command("a").unwrap().about.unwrap();
        assert_eq!(about(&path), "first");

        assert!(install(&two, &public, &path).unwrap());
        assert_eq!(about(&path), "second");
        assert!(install(&one, &public, &path).is_err(), "older");
        assert_eq!(about(&path), "second");
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1, "no temporary file left");
    }

    #[test]
    fn replaces_a_damaged_file_of_the_same_release() {
        let dir = Dir::new("repair");
        let path = dir.0.join("specs");
        let public = key().public_key().as_ref().to_vec();
        let good = pack(100, &[("a", "a", r#"{"name":"a","about":"first"}"#)]);
        let cut = &good[..good.len() - 5];
        let mut flipped = good.clone();
        *flipped.last_mut().unwrap() ^= 1;
        for damaged in [cut, &flipped, b"", b"nonsense"] {
            std::fs::write(&path, damaged).unwrap();
            assert!(install(&good, &public, &path).unwrap());
            assert_eq!(std::fs::read(&path).unwrap(), good);
        }
        // Whatever release it claims to be.
        let newer = pack(200, &[("a", "a", "{}")]);
        std::fs::write(&path, &newer[..newer.len() - 5]).unwrap();
        assert!(install(&good, &public, &path).unwrap());
    }

    #[test]
    fn picks_the_spec_for_this_system() {
        let dir = Dir::new("system");
        let path = dir.0.join("specs");
        let other = if cfg!(target_os = "macos") { "linux" } else { "macos" };
        let foreign = format!(r#"{{"name":"sed","about":"other","os":"{other}"}}"#);
        std::fs::write(
            &path,
            pack(
                1,
                &[
                    ("sed", "sed", &foreign),
                    ("sed-gnu", "sed", r#"{"name":"sed","about":"variant","match":"GNU"}"#),
                    ("sed-plain", "sed", r#"{"name":"sed","about":"general"}"#),
                ],
            ),
        )
        .unwrap();
        let mut file = SpecFile::open(&path).unwrap();
        assert_eq!(file.command("sed").unwrap().about.unwrap(), "general");
        assert!(file.command("awk").is_none());
    }

    #[test]
    fn shows_whats_wrong_with_personal_specs() {
        let dir = Dir::new("status");
        assert_eq!(describe_personal(&dir.0), "");
        for (tool, file, json) in [
            ("a", "generated.json", r#"{"name":"a"}"#),
            ("b", "generated.json", "{"),
            ("c", "generated.json", r#"{"name":"c","options":[]}"#),
            ("d", "generated.json", r#"{"name":"d"}"#),
            ("d", "edits.json", r#"{"edit":{"x":{}}}"#),
        ] {
            std::fs::create_dir_all(dir.0.join(tool)).unwrap();
            std::fs::write(dir.0.join(tool).join(file), json).unwrap();
        }
        let text = describe_personal(&dir.0);
        let has = |part: &str| assert!(text.contains(part), "{part}\n{text}");
        has(": 4 of your own\n  a: ok\n  b: not used: generated.json is not JSON");
        has("  c: not used: not a valid spec");
        has("  d: used, except for:\n    edit \"x\": there is no such command\n");
    }

    #[test]
    fn refuses_an_unknown_format() {
        let err = Index::parse(br#"{"format":3,"tools":[]}"#).err().unwrap().to_string();
        assert!(err.contains("format 3"), "{err}");
    }
}
