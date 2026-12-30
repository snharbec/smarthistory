//! `sync` between two homes, with a script instead of ssh.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

struct Machines(PathBuf);

impl Machines {
    /// Each machine is a home directory named like it.
    fn new(name: &str, config: &str) -> Machines {
        let root = std::env::temp_dir().join(format!("sh-sync-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for host in ["desk", "laptop", "server"] {
            std::fs::create_dir_all(root.join(host).join(".config/smarthistory")).unwrap();
            std::fs::write(root.join(host).join(".config/smarthistory/config"), config).unwrap();
        }
        let ssh = root.join("ssh");
        let script = format!(
            "#!/bin/sh\n[ -d {root}/$1 ] || {{ echo no route to $1 >&2; exit 255; }}\n\
             HOME={root}/$1 SMARTHISTORY_HOST=$1 exec sh -c \"$2\"\n",
            root = root.display()
        );
        std::fs::write(&ssh, script).unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        Machines(root)
    }

    /// Returns what it prints, and whether it worked.
    fn try_run(&self, host: &str, args: &[&str]) -> (String, bool) {
        let bin = Path::new(env!("CARGO_BIN_EXE_smarthistory")).parent().unwrap();
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let out = Command::new(env!("CARGO_BIN_EXE_smarthistory"))
            .args(args)
            .current_dir("/")
            .env("PATH", path)
            .env("HOME", self.0.join(host))
            .env("SMARTHISTORY_HOST", host)
            .env("SMARTHISTORY_SSH", self.0.join("ssh"))
            .env("SMART_HISTORY_SESSION", format!("on-{host}"))
            .env_remove("HERDR_PANE_ID")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
        (text, out.status.success())
    }

    fn run(&self, host: &str, args: &[&str]) -> String {
        let (text, ok) = self.try_run(host, args);
        assert!(ok, "{host} {args:?}: {text}");
        text
    }

    fn list(&self, host: &str) -> Vec<String> {
        let mut all: Vec<_> = self.run(host, &["list"]).lines().map(str::to_string).collect();
        all.sort();
        all
    }
}

impl Drop for Machines {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn deletions_reach_every_machine_and_stay() {
    let m = Machines::new("delete", "sync.hosts=laptop server\n");
    m.run("desk", &["add", "login hunter2", "--exit-code=0", "--comment", "the secret", "--duration-ms=1500"]);
    m.run("desk", &["add", "ls", "--exit-code=1"]);
    m.run("laptop", &["add", "make", "--exit-code=0"]);
    m.run("desk", &["sync"]);
    m.run("desk", &["sync"]);
    for host in ["desk", "laptop", "server"] {
        assert_eq!(m.list(host), ["login hunter2", "ls", "make"], "{host}");
    }
    let from_desk = m.run("server", &["search", "--host", "DESK.local", "--longer-than", "1s", "-f", "host,duration,command"]);
    assert_eq!(from_desk.split_whitespace().collect::<Vec<_>>(), ["desk", "1.5s", "login", "hunter2"]);
    assert_eq!(m.run("server", &["search", "--failed"]).trim(), "ls");
    let backup = m.0.join("backup.json");
    let backup = backup.to_str().unwrap();
    m.run("server", &["export", backup]);

    // Deleted on one, it is gone from all of them.
    m.run("laptop", &["clean", "hunter2", "--force"]);
    m.run("laptop", &["comments", "delete", "login hunter2"]);
    m.run("desk", &["sync"]);
    for host in ["desk", "laptop", "server"] {
        assert_eq!(m.list(host), ["ls", "make"], "{host}");
        assert!(!m.run(host, &["export", "-"]).contains("hunter2"), "{host}");
    }
    // A full sync doesn't bring it back, and neither does an old backup.
    m.run("desk", &["sync", "server", "--since", "1"]);
    let said = m.run("laptop", &["import", backup]);
    assert!(said.contains("Left out 1 history entries that were deleted here"), "{said}");
    for host in ["desk", "laptop", "server"] {
        assert_eq!(m.list(host), ["ls", "make"], "{host}");
    }
    m.run("laptop", &["import", backup, "--restore-deleted"]);
    assert_eq!(m.list("laptop"), ["login hunter2", "ls", "make"]);
    assert_eq!(m.run("laptop", &["expand", "the secret"]).trim(), "login hunter2");
}

#[test]
fn a_command_that_is_run_again_comes_back() {
    let m = Machines::new("again", "");
    m.run("desk", &["add", "ls", "--exit-code=0"]);
    m.run("desk", &["sync", "laptop"]);
    m.run("desk", &["clean", "ls", "--force"]);
    m.run("desk", &["sync", "laptop"]);
    assert!(m.list("laptop").is_empty());
    std::thread::sleep(Duration::from_millis(1100));
    m.run("desk", &["add", "ls", "--exit-code=0"]);
    m.run("desk", &["sync", "laptop"]);
    assert_eq!(m.list("laptop"), ["ls"]);
}

#[test]
fn syncs_by_itself_when_a_command_is_recorded() {
    let m = Machines::new("auto", "sync.hosts=laptop nowhere\nsync.interval=10\n");
    let wait_for = |what: &str, done: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(20), "{what}: {}", m.run("desk", &["sync", "--status"]));
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    m.run("desk", &["add", "make", "--exit-code=0"]);
    wait_for("the first sync", &|| m.run("desk", &["sync", "--status"]).contains("no route to nowhere"));
    assert_eq!(m.list("laptop"), ["make"]);
    let status = m.run("desk", &["sync", "--status"]);
    assert!(status.contains("every 10 min") && status.contains("laptop: last synced"), "{status}");
    assert!(status.contains("nowhere: not synced yet"), "{status}");

    // Not due yet.
    m.run("desk", &["add", "make test", "--exit-code=0"]);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(m.list("laptop"), ["make"]);

    // By hand it goes on after the one that fails.
    let (text, ok) = m.try_run("desk", &["sync"]);
    assert!(!ok && text.contains("couldn't sync with nowhere"), "{text}");
    assert_eq!(m.list("laptop"), ["make", "make test"]);
}
