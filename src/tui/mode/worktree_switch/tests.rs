use super::*;
use crate::multiplexer::{ActiveContext, CurrentPaneInfo, MuxSession};

fn entry(path: &str, branch: &str) -> WorktreeEntry {
    WorktreeEntry { path: path.into(), branch: Some(branch.into()), ..Default::default() }
}

fn repo(name: &str, entries: Vec<WorktreeEntry>, visits: Vec<i64>) -> RepoWorktrees {
    RepoWorktrees {
        root: format!("/nowhere/{name}"),
        name: name.into(),
        entries,
        visits,
        new_worktree_dir: PathBuf::from(format!("/nowhere/{name}-worktrees")),
        ..Default::default()
    }
}

fn labels(rows: &[HistoryRow]) -> Vec<&str> {
    rows.iter().map(|r| r.command.as_str()).collect()
}

/// `;` + Enter goes back: the last visited worktree is first, although
/// the current one was used more recently.
#[test]
fn previous_worktree_is_first_and_current_after_the_others() {
    let gone = WorktreeEntry { prunable: true, ..entry("/nowhere/gone", "gone") };
    let listing = WorktreeListing {
        repos: vec![repo(
            "app",
            vec![
                entry("/nowhere/app", "main"),
                gone,
                entry("/nowhere/old", "old"),
                entry("/nowhere/prev", "prev"),
            ],
            vec![900, 950, 100, 500],
        )],
        current: Some("/nowhere/app".into()),
        ..Default::default()
    };
    let rows = listing_rows(&listing, &[], &[]);
    assert_eq!(labels(&rows), ["prev", "old", "main", "gone"]);
    assert!(rows[2].comment.starts_with("current · "), "{}", rows[2].comment);
    assert_eq!(rows[3].source, SOURCE_GONE);
}

#[test]
fn branches_without_a_worktree_show_only_for_a_matching_filter() {
    let mut app = repo("app", vec![entry("/nowhere/app", "main")], vec![1]);
    app.branches = vec!["feature/login".into(), "fix/typo".into()];
    let mut listing = WorktreeListing { repos: vec![app], ..Default::default() };
    assert_eq!(labels(&listing_rows(&listing, &[], &[])), ["main"]);

    let rows = listing_rows(&listing, &["LOGIN"], &[]);
    assert_eq!(labels(&rows), ["feature/login"]);
    assert_eq!(rows[0].source, SOURCE_BRANCH);
    assert_eq!(rows[0].directory, "/nowhere/app-worktrees/feature/login");

    // With several repositories, a repository's name selects its
    // worktrees without offering every branch it has.
    listing.repos.push(repo("lib", vec![entry("/nowhere/lib", "main")], vec![2]));
    assert_eq!(labels(&listing_rows(&listing, &["app"], &[])), ["app · main"]);
    assert_eq!(labels(&listing_rows(&listing, &["app", "typo"], &[])), ["app · fix/typo"]);
}

#[test]
fn rows_name_changes_and_waiting_agents() {
    let mut listing = WorktreeListing {
        repos: vec![repo(
            "app",
            vec![entry("/nowhere/app", "main"), entry("/nowhere/app/.wt/feat", "feat")],
            vec![2, 1],
        )],
        panes: vec![ListedPane { path: "/nowhere/app/.wt/feat/src".into(), waiting: true }],
        ..Default::default()
    };
    listing.status.insert(
        "/nowhere/app".into(),
        WorktreeStatus { changed: 3, ahead: 2, ..Default::default() },
    );
    let rows = listing_rows(&listing, &[], &[]);
    assert_eq!(rows[0].comment, "3 changed · 2 unpushed · /nowhere/app");
    // The pane belongs to the nested worktree, not the main checkout.
    assert_eq!(rows[1].comment, "agent waiting · /nowhere/app/.wt/feat");
}

#[test]
fn status_counts_changes_and_upstream_distance() {
    let tracked = "# branch.oid abc\n# branch.head feat\n# branch.upstream origin/feat\n\
                   # branch.ab +2 -1\n1 .M N... 100644 100644 100644 a b f.rs\n? new.rs\n";
    assert_eq!(
        parse_status(tracked),
        WorktreeStatus { changed: 2, ahead: 2, behind: 1, no_upstream: false }
    );
    assert!(parse_status("# branch.oid abc\n# branch.head feat\n").no_upstream);
    assert!(!parse_status("# branch.oid abc\n# branch.head (detached)\n").no_upstream);
}

#[test]
fn prunable_worktrees_are_parsed() {
    let entries = worktree::parse_worktree_list(
        "worktree /a\nbranch refs/heads/main\n\nworktree /b\nbranch refs/heads/x\nprunable gone\n",
    );
    assert_eq!(entries.iter().map(|e| e.prunable).collect::<Vec<_>>(), [false, true]);
}

#[test]
fn a_pane_at_the_root_wins_over_one_below_it() {
    let roots = ["/nowhere/a".to_string(), "/nowhere/a/wt".to_string()];
    let panes = [("%1", "/nowhere/a/wt"), ("%2", "/nowhere/a/src"), ("%3", "/nowhere/a")]
        .map(|(id, path)| (id.to_string(), path.to_string()));
    let find = |panes: &[(String, String)]| pane_in_worktree(panes, "/nowhere/a", &roots);
    assert_eq!(find(&panes).as_deref(), Some("%3"));
    assert_eq!(find(&panes[..2]).as_deref(), Some("%2"));
    assert_eq!(find(&panes[..1]), None);
    // A sibling sharing the prefix is not inside.
    assert_eq!(find(&[("%4".into(), "/nowhere/ab".into())]), None);
}

#[test]
fn previous_worktree_skips_current_gone_and_unvisited() {
    let gone = WorktreeEntry { prunable: true, ..entry("/nowhere/gone", "gone") };
    let entries =
        [entry("/nowhere/app", "main"), gone, entry("/nowhere/b", "b"), entry("/nowhere/c", "c")];
    let previous = |visits: &[i64]| previous_worktree(&entries, visits, "/nowhere/app");
    assert_eq!(previous(&[9, 8, 3, 5]).as_deref(), Ok("/nowhere/c"));
    assert!(previous(&[9, 8, 0, 0]).unwrap_err().contains("visited yet"));
    let alone = previous_worktree(&entries[..2], &[9, 8], "/nowhere/app");
    assert!(alone.unwrap_err().contains("no other worktree"));
}

#[test]
fn recorded_visits_merge_and_stay_bounded() {
    let dir = std::env::temp_dir().join(format!("smarthistory_visits_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    record_visits_in(&dir, &["/nowhere/old"], 1).unwrap();
    record_visits_in(&dir, &["/nowhere/a", "/nowhere/b/"], 5).unwrap();
    let visits = read_visits(&dir);
    assert_eq!(visits.get("/nowhere/b"), Some(&5));
    assert_eq!(visits.len(), 3);
    let many: Vec<String> = (0..MAX_VISITS).map(|i| format!("/nowhere/n{i}")).collect();
    record_visits_in(&dir, &many.iter().map(String::as_str).collect::<Vec<_>>(), 9).unwrap();
    let visits = read_visits(&dir);
    assert_eq!(visits.len(), MAX_VISITS);
    assert!(!visits.contains_key("/nowhere/old"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Panes as given; new sessions are `create NAME DIR`.
#[derive(Default)]
struct FakeBackend {
    /// What `snapshot` reports: `(pane id, directory)`.
    active: Vec<(String, String)>,
    /// Only in `snapshot_all_panes`.
    hidden: Vec<(String, String)>,
    sessions: Vec<MuxSession>,
}

impl MultiplexerBackend for FakeBackend {
    fn snapshot(&self) -> Vec<ActiveContext> {
        self.active
            .iter()
            .map(|(id, path)| ActiveContext {
                pane_id: id.clone(),
                window_id: String::new(),
                path: path.clone(),
                current_command: String::new(),
                workspace_label: String::new(),
            })
            .collect()
    }
    fn snapshot_current_panes(&self, _: &str) -> Vec<CurrentPaneInfo> {
        self.active
            .iter()
            .chain(&self.hidden)
            .map(|(id, path)| CurrentPaneInfo {
                pane_id: id.clone(),
                window_id: String::new(),
                tab_id: String::new(),
                session_label: String::new(),
                path: path.clone(),
                current_command: String::new(),
                is_last: false,
                agent_waiting: false,
                active: false,
            })
            .collect()
    }
    fn focus_command(&self, pane: &str) -> Option<String> {
        Some(format!("focus {pane}"))
    }
    fn focus_session(&self, id: &str) -> Option<String> {
        Some(format!("session {id}"))
    }
    fn focus_pane(&self, _: &str, _: &str) -> Option<String> {
        None
    }
    fn create_command(&self, dir: &Path, name: &str) -> Option<String> {
        Some(format!("create {name} {}", dir.display()))
    }
    fn list_sessions(&self) -> Option<Vec<MuxSession>> {
        Some(self.sessions.clone())
    }
    fn send_in_pane_command(&self, pane: &str, body: &str) -> Option<String> {
        Some(format!("send {pane} {body}"))
    }
    fn read_pane(&self, _: &str, _: usize) -> Option<String> {
        None
    }
    fn name(&self) -> &'static str {
        "fake"
    }
}

/// A scratch repository on `main` with a `feature/x` branch, or `None`
/// without a usable git. Removed on drop, with its worktrees.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Scratch {
    fn new(name: &str) -> Option<Self> {
        let dir =
            std::env::temp_dir().join(format!("smarthistory_switch_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("app")).ok()?;
        let scratch = Scratch(PathBuf::from(canonical(&dir.to_string_lossy())));
        let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        scratch.git(&["init", "-q", "-b", "main"])?;
        scratch.git(&[&identity[..], &["commit", "-q", "--allow-empty", "-m", "init"]].concat())?;
        scratch.git(&["branch", "feature/x"])?;
        Some(scratch)
    }
    fn repo(&self) -> String {
        self.0.join("app").to_string_lossy().into_owned()
    }
    fn worktree(&self) -> String {
        self.0.join("app-worktrees/feature/x").to_string_lossy().into_owned()
    }
    fn git(&self, args: &[&str]) -> Option<()> {
        let out = std::process::Command::new("git").arg("-C").arg(self.repo()).args(args).output();
        out.ok()?.status.success().then_some(())
    }
}

fn pair(id: &str, path: String) -> Vec<(String, String)> {
    vec![(id.to_string(), path)]
}

/// The bug this replaces: a pane that had `cd`ed below the worktree's
/// root wasn't found, so Enter opened a second session.
#[test]
fn opening_reuses_a_pane_below_the_root_instead_of_creating() {
    let Some(scratch) = Scratch::new("reuse") else { return };
    let dir = scratch.worktree();
    scratch.git(&["worktree", "add", "-q", &dir, "feature/x"]).unwrap();
    std::fs::create_dir_all(format!("{dir}/src")).unwrap();
    let open = |backend: FakeBackend| open_worktree_command(&backend, &dir, true).unwrap();

    let active = pair("%1", format!("{dir}/src"));
    assert_eq!(open(FakeBackend { active, ..Default::default() }), "focus %1");
    let hidden = pair("%2", dir.clone());
    assert_eq!(open(FakeBackend { hidden, ..Default::default() }), "focus %2");

    // Its session exists, but every pane has left the directory.
    let session = |root: &str| MuxSession {
        id: "$3".into(),
        name: "x".into(),
        roots: vec![root.to_string()],
    };
    let sessions = vec![session(&dir)];
    assert_eq!(open(FakeBackend { sessions, ..Default::default() }), "session $3");
    // The name belongs to something else.
    let sessions = vec![session("/nowhere")];
    assert_eq!(open(FakeBackend { sessions, ..Default::default() }), format!("create x-2 {dir}"));
}

#[test]
fn the_command_file_runs_on_reuse_only_when_asked() {
    let Some(scratch) = Scratch::new("hook") else { return };
    let dir = scratch.repo();
    std::fs::write(format!("{dir}/.command"), "true").unwrap();
    let backend = FakeBackend { active: pair("%1", dir.clone()), ..Default::default() };
    let staged = open_worktree_command(&backend, &dir, true).unwrap();
    assert!(staged.starts_with("focus %1 ; send %1 sh "), "{staged}");
    assert_eq!(open_worktree_command(&backend, &dir, false).unwrap(), "focus %1");
}

/// The branch row end to end: the background reader finds the branch
/// and its target path, and opening it creates the worktree.
#[test]
fn a_branch_row_creates_its_worktree() {
    let Some(scratch) = Scratch::new("create") else { return };
    let (tx, rx) = mpsc::channel();
    let entries = worktrees_for(&scratch.repo()).unwrap();
    send_details(&tx, &scratch.repo(), &entries, None);
    let Ok(ListingUpdate::Branches { branches, new_worktree_dir, .. }) = rx.recv() else {
        panic!("branches come first");
    };
    assert_eq!(branches, ["feature/x"], "the checked-out branch is not offered");
    let dir = new_worktree_dir.join("feature/x").to_string_lossy().into_owned();
    assert_eq!(dir, scratch.worktree());

    let new = NewWorktree { repo_root: scratch.repo().into(), branch: "feature/x".into() };
    let backend = FakeBackend::default();
    let command = create_and_open(&backend, &dir, Some(&new)).unwrap();
    assert_eq!(command, format!("create x {dir}"));
    assert!(worktrees_for(&scratch.repo()).unwrap().iter().any(|e| e.path == dir));
    // Never into a directory that is already there.
    let again = create_and_open(&backend, &dir, Some(&new)).unwrap_err();
    assert!(again.contains("already exists"), "{again}");
}

#[test]
fn recent_repositories_are_listed_and_unreadable_ones_skipped() {
    let Some(scratch) = Scratch::new("recent") else { return };
    let (tx, rx) = mpsc::channel();
    read_recent_repos(tx, vec!["/nowhere/dead".into(), scratch.repo()], None);
    let Ok(ListingUpdate::Repos(repos)) = rx.recv() else {
        panic!("repositories come first");
    };
    assert_eq!(repos.len(), 1);
    assert_eq!(repos[0].name, "app");
    assert_eq!(repos[0].entries[0].path, scratch.repo());
}
