//! `history.ignore` keeps commands out of the database, whichever way they
//! would get in.
#![cfg(unix)]

use std::path::PathBuf;
use std::process::{Command, Output};

struct Home(PathBuf);

impl Home {
    fn new(name: &str, config: &str) -> Home {
        let home = std::env::temp_dir().join(format!("sh-ignore-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".config/smarthistory")).unwrap();
        std::fs::write(home.join(".config/smarthistory/config"), config).unwrap();
        Home(home)
    }

    fn run(&self, args: &[&str]) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_smarthistory"))
            .args(args)
            .env("HOME", &self.0)
            .env("SMART_HISTORY_SESSION", "test")
            .env_remove("HERDR_PANE_ID")
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        out
    }

    fn list(&self) -> Vec<String> {
        let out = String::from_utf8(self.run(&["list"]).stdout).unwrap();
        let mut all: Vec<_> = out.lines().map(str::to_string).collect();
        all.sort();
        all
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const IGNORE: &str = "history.ignore=*token=*\n";

#[test]
fn ignored_commands_are_not_recorded() {
    let home = Home::new("record", IGNORE);
    let log = home.0.join("pane.log");
    std::fs::write(&log, "$ export API_TOKEN=abc\n$ make\nbuilt\n").unwrap();
    let log = log.to_str().unwrap();
    for (secret, usual) in [
        (vec!["add", "less token=a", "--exit-code=0", "--comment", "note"], vec!["add", "git status", "--exit-code=0"]),
        (vec!["capture", "echo", "token=b"], vec!["capture", "echo", "hi"]),
        (vec!["capture-tmux", "export API_TOKEN=abc", log, "--exit-code=0"], vec!["capture-tmux", "make", log, "--exit-code=0"]),
        (vec!["capture-herdr", "curl -d token=c", "--exit-code=0"], vec!["capture-herdr", "cargo test", "--exit-code=0"]),
    ] {
        let out = home.run(&secret);
        if secret[0] == "capture" {
            assert_eq!(out.stdout, b"token=b\n", "it still runs");
        }
        home.run(&usual);
    }
    assert_eq!(home.list(), ["cargo test", "echo hi", "git status", "make"]);

    // Not a trace of them, in any table.
    let export = String::from_utf8(home.run(&["export", "-"]).stdout).unwrap();
    assert!(!export.to_lowercase().contains("token"), "{export}");
}

#[test]
fn ignored_commands_are_not_imported() {
    let other = Home::new("export", "");
    other.run(&["add", "export TOKEN=abc", "--exit-code=0", "--comment", "login"]);
    other.run(&["add", "git status", "--exit-code=0"]);
    let file = other.0.join("export.json");
    let file = file.to_str().unwrap();
    other.run(&["export", file]);

    let home = Home::new("import", IGNORE);
    let out = home.run(&["import", file]);
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(said.contains("Imported 1 new entries") && said.contains("Left out 1 history entries"), "{said}");
    assert_eq!(home.list(), ["git status"]);
    let export = String::from_utf8(home.run(&["export", "-"]).stdout).unwrap();
    assert!(!export.contains("TOKEN"), "{export}");
}
