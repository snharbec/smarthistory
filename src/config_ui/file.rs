//! Changes single settings in a config file and leaves everything else
//! as it is: comments, order, spacing and lines it doesn't know.

use std::io::Write;
use std::path::{Path, PathBuf};

/// The key and value of a line, read the way `Config::parse` does: a `#`
/// starts a comment wherever it is.
fn split(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split('#').next()?.split_once('=')?;
    let key = key.trim();
    (!key.is_empty()).then_some((key, value.trim()))
}

/// Every setting in order. A later one wins over an earlier one.
pub(crate) fn settings(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines().filter_map(split)
}

pub(crate) fn get(text: &str, is: impl Fn(&str) -> bool) -> Option<String> {
    settings(text).filter(|(key, _)| is(key)).last().map(|(_, value)| value.to_string())
}

/// `line` with another value, keeping its spacing and comment.
fn with_value(line: &str, value: &str) -> String {
    let code = line.split('#').next().unwrap_or_default();
    let equals = code.find('=').map_or(code.len(), |at| at + 1);
    let (left, old) = code.split_at(equals);
    let before = &old[..old.len() - old.trim_start().len()];
    let after = &line[code.trim_end().len().max(equals)..];
    // `key =   # comment`: the space belongs to the comment.
    let before = if old.trim().is_empty() { "" } else { before };
    format!("{left}{before}{value}{after}")
}

/// Set a key. Its last line is changed, as that is the one that counts.
/// `is` says whether a line's key means the same setting, which may have
/// more than one spelling. A new line goes below the commented-out one, if
/// there is one, or else to the related settings.
pub(crate) fn set(text: &str, key: &str, value: &str, is: impl Fn(&str) -> bool) -> String {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    let found = lines.iter().rposition(|line| split(line).is_some_and(|(k, _)| is(k)));
    if let Some(at) = found {
        lines[at] = with_value(&lines[at], value);
        return lines.concat();
    }
    let example = lines.iter().rposition(|line| {
        let line = line.trim_start();
        line.starts_with('#') && split(line.trim_start_matches(['#', ' '])).is_some_and(|(k, _)| is(k))
    });
    let group = key.split('.').next().unwrap_or(key);
    let related = || {
        lines.iter().rposition(|line| {
            split(line).is_some_and(|(k, _)| k.split_once('.').is_some_and(|(first, _)| first == group))
        })
    };
    let at = example.or_else(related).map_or(lines.len(), |at| at + 1);
    insert(&mut lines, at, &format!("{key}={value}"));
    lines.concat()
}

fn insert(lines: &mut Vec<String>, at: usize, line: &str) {
    // The last line of a file may lack its end.
    if let Some(before) = at.checked_sub(1).and_then(|at| lines.get_mut(at))
        && !before.ends_with('\n')
    {
        before.push('\n');
    }
    lines.insert(at, format!("{line}\n"));
}

/// Remove every line of a setting, so that the default counts again.
pub(crate) fn unset(text: &str, is: impl Fn(&str) -> bool) -> String {
    text.split_inclusive('\n').filter(|line| !split(line).is_some_and(|(key, _)| is(key))).collect()
}

/// Change, remove (`None`) or add (`nth` past the end) one line of a
/// setting that may have several.
pub(crate) fn set_nth(text: &str, key: &str, nth: usize, value: Option<&str>) -> String {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
    let all: Vec<usize> = (0..lines.len()).filter(|at| split(&lines[*at]).is_some_and(|(k, _)| k == key)).collect();
    match (all.get(nth), value) {
        (Some(at), Some(value)) => lines[*at] = with_value(&lines[*at], value),
        (Some(at), None) => drop(lines.remove(*at)),
        (None, Some(value)) => match all.last() {
            Some(last) => insert(&mut lines, last + 1, &format!("{key}={value}")),
            None => return set(text, key, value, |k| k == key),
        },
        (None, None) => {}
    }
    lines.concat()
}

/// One config file and what was in it when last read.
#[derive(Debug, Default)]
pub(crate) struct ConfigFile {
    pub path: PathBuf,
    pub text: String,
}

impl ConfigFile {
    pub(crate) fn open(path: PathBuf) -> Result<ConfigFile, String> {
        let mut file = ConfigFile { path, text: String::new() };
        file.reload()?;
        Ok(file)
    }

    /// Read it again: an editor may have changed it. A missing file is an
    /// empty one. One that can't be read must not be written either.
    pub(crate) fn reload(&mut self) -> Result<(), String> {
        self.text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("Can't read {}: {e}", self.path.display())),
        };
        Ok(())
    }

    /// Replace the file in one step.
    pub(crate) fn write(&mut self, text: String) -> Result<(), String> {
        write_file(&self.path, &text).map_err(|e| format!("Can't write {}: {e}", self.path.display()))?;
        self.text = text;
        Ok(())
    }
}

fn write_file(path: &Path, text: &str) -> std::io::Result<()> {
    // Keep a link to a file in a dotfiles repository a link.
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let folder = target.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder)?;
    let temporary = folder.join(format!(".config-{}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    // It can hold an API token.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = (|| {
        let mut file = options.open(&temporary)?;
        file.write_all(text.as_bytes())?;
        if let Ok(old) = target.metadata() {
            file.set_permissions(old.permissions())?;
        }
        file.sync_all()?;
        std::fs::rename(&temporary, &target)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "# Dropdown\ndropdown.enabled = on   # keep\n\n# theme.dark=nord\n#\nzsh.mode=dir\nzsh.mode=sess\nlast=1";

    fn put(key: &str, value: &str) -> String {
        set(TEXT, key, value, |k| k == key)
    }

    #[test]
    fn changes_only_the_value() {
        assert_eq!(put("dropdown.enabled", "off"), TEXT.replace("= on ", "= off "));
        assert_eq!(put("zsh.mode", "global"), TEXT.replace("zsh.mode=sess", "zsh.mode=global"), "the last one counts");
        assert_eq!(set("a =  # c\n", "a", "1", |k| k == "a"), "a =1  # c\n");
        assert_eq!(set("a=1 2\r\n", "a", "3", |k| k == "a"), "a=3\r\n");
    }

    #[test]
    fn adds_lines_where_they_belong() {
        assert!(put("theme.dark", "luna").contains("# theme.dark=nord\ntheme.dark=luna\n#\n"));
        assert!(put("dropdown.look", "card").contains("# keep\ndropdown.look=card\n\n"));
        assert!(put("multiplexer", "tmux").ends_with("last=1\nmultiplexer=tmux\n"));
        assert_eq!(set("", "a", "1", |k| k == "a"), "a=1\n");
    }

    #[test]
    fn reads_like_the_parser() {
        assert_eq!(get(TEXT, |k| k == "dropdown.enabled").as_deref(), Some("on"));
        assert_eq!(get(TEXT, |k| k == "zsh.mode").as_deref(), Some("sess"));
        assert_eq!(get(TEXT, |k| k == "theme.dark"), None);
    }

    #[test]
    fn removes_every_line() {
        assert_eq!(unset(TEXT, |k| k == "zsh.mode"), TEXT.replace("zsh.mode=dir\nzsh.mode=sess\n", ""));
    }

    #[test]
    fn edits_lists() {
        let text = "a=1\nd=x\nd=y\nb=2\n";
        assert_eq!(set_nth(text, "d", 0, Some("z")), "a=1\nd=z\nd=y\nb=2\n");
        assert_eq!(set_nth(text, "d", 1, None), "a=1\nd=x\nb=2\n");
        assert_eq!(set_nth(text, "d", 9, Some("z")), "a=1\nd=x\nd=y\nd=z\nb=2\n");
        assert_eq!(set_nth("a=1\n", "d", 0, Some("z")), "a=1\nd=z\n");
    }

    #[cfg(unix)]
    #[test]
    fn keeps_links_and_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("sh-config-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("dotfiles")).unwrap();
        let real = root.join("dotfiles/config");
        std::fs::write(&real, "a=1\n").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o640)).unwrap();
        let link = root.join("config");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        ConfigFile::open(link.clone()).unwrap().write("a=2\n".into()).unwrap();
        assert!(link.is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "a=2\n");
        assert_eq!(real.metadata().unwrap().permissions().mode() & 0o777, 0o640);
        let new = root.join("new/config");
        ConfigFile::open(new.clone()).unwrap().write("t=1\n".into()).unwrap();
        assert_eq!(new.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_dir(root.join("dotfiles")).unwrap().count(), 1, "no temporary file left");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
