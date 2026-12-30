//! Switching between git worktrees: the `;` mode's cached listing with
//! its background markers, the lookup that reuses a worktree's running
//! session, and `smarthistory last-worktree`.
//!
//! [`crate::tui::mode::worktree`] holds the git plumbing (parsing,
//! creating, removing); this module decides what to show and where
//! Enter goes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use crate::multiplexer::{MultiplexerBackend, MultiplexerKind};
use crate::tui::App;
use crate::tui::mode::source::{
    SourceJobResult, ensure_directory, git_output, last_worktree_visits, session_command,
    worktrees_for,
};
use crate::tui::mode::worktree::{self, WorktreeEntry};
use crate::tui::state::{HistoryRow, SourcePicker, SourcePickerPhase};

/// `HistoryRow::source` of a worktree that can be switched to.
pub(crate) const SOURCE_WORKTREE: &str = "worktree";
/// A worktree git still lists although its directory is gone.
pub(crate) const SOURCE_GONE: &str = "worktree-gone";
/// A branch without a worktree. Enter creates one.
pub(crate) const SOURCE_BRANCH: &str = "worktree-branch";

/// Repositories listed when the current directory isn't in one.
const RECENT_REPOS: usize = 10;
/// How long the recent repositories may take before the ones that did
/// answer are shown without the rest.
const RECENT_WAIT: Duration = Duration::from_millis(1500);
/// Most branches offered as "create a worktree" rows.
const MAX_BRANCH_ROWS: usize = 20;
/// Where switches are recorded, in the shell server's state directory.
const VISITS_FILE: &str = "worktree-visits.json";
const MAX_VISITS: usize = 200;

// ---- Paths ----

fn canonical(path: &str) -> String {
    let path = crate::util::canonicalize_directory(path);
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() { path } else { trimmed.to_string() }
}

/// The worktree in `roots` that `path` belongs to: the innermost one,
/// so a worktree nested in the main checkout keeps its own panes.
fn owning_root<'a>(path: &str, roots: &'a [String]) -> Option<&'a str> {
    roots
        .iter()
        .filter(|root| {
            path.strip_prefix(root.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        })
        .max_by_key(|root| root.len())
        .map(String::as_str)
}

// ---- Switch history ----

/// Canonical worktree path to when it was last switched to or from.
/// Shell history alone misses a visit where no command was run.
type Visits = HashMap<String, i64>;

fn read_visits(dir: &Path) -> Visits {
    std::fs::read(dir.join(VISITS_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Add `paths` at `now`, dropping the oldest entries beyond the limit.
fn record_visits_in(dir: &Path, paths: &[&str], now: i64) -> std::io::Result<()> {
    let mut visits = read_visits(dir);
    visits.extend(paths.iter().map(|p| (canonical(p), now)));
    if visits.len() > MAX_VISITS {
        let mut newest: Vec<(String, i64)> = visits.into_iter().collect();
        newest.sort_by_key(|(_, ts)| std::cmp::Reverse(*ts));
        newest.truncate(MAX_VISITS);
        visits = newest.into_iter().collect();
    }
    let bytes = serde_json::to_vec(&visits).map_err(std::io::Error::other)?;
    crate::mux_state::write_atomic(dir, VISITS_FILE, &bytes)
}

/// The state directory, but never the developer's own one in tests.
fn visits_dir() -> Option<PathBuf> {
    if cfg!(test) { None } else { crate::mux_state::state_dir() }
}

/// Best effort: without the record, shell history still orders the list.
fn record_switch(from: Option<&str>, to: &str) {
    let Some(dir) = visits_dir() else {
        return;
    };
    let now = (crate::mux_state::now_ms() / 1000) as i64;
    let paths: Vec<&str> = from.into_iter().chain([to]).collect();
    let _ = record_visits_in(&dir, &paths, now);
}

/// When each of `entries` was last worked in or switched to; `0` when
/// never.
fn last_visits(
    conn: &rusqlite::Connection,
    recorded: &Visits,
    entries: &[WorktreeEntry],
) -> Vec<i64> {
    let paths: Vec<String> = entries.iter().map(|e| e.path.clone()).collect();
    last_worktree_visits(conn, &paths)
        .into_iter()
        .zip(&paths)
        .map(|(ts, path)| ts.max(recorded.get(&canonical(path)).copied().unwrap_or(0)))
        .collect()
}

/// The worktree of the current directory, canonical.
fn current_worktree(dir: &Path) -> Option<String> {
    worktree::find_repo_root(dir).map(|root| canonical(&root.to_string_lossy()))
}

// ---- Opening ----

/// Append the directory's `.command` bootstrap script to `staged`, the
/// command that focuses `pane_id` or creates session `name`.
pub(crate) fn with_command_file(
    backend: &dyn MultiplexerBackend,
    directory: &str,
    name: &str,
    pane_id: Option<&str>,
    staged: String,
) -> String {
    let Some(file) = crate::util::find_command_file(Path::new(directory)) else {
        return staged;
    };
    let path = crate::util::expand_home(directory).into_owned();
    let quoted_path = crate::util::shell_quote(&path);
    let run = format!("sh {} {}", crate::util::shell_quote(&file.display().to_string()), quoted_path);
    if let Some(pane_id) = pane_id {
        // `;`, not `&&`: the jump counts even if the script fails.
        return match backend.send_in_pane_command(pane_id, &run) {
            Some(send) => format!("{staged} ; {send}"),
            None => staged,
        };
    }
    // Only tmux can set the session up before showing it. The other
    // backends create it bare, and selecting the row again runs the
    // script in the pane that exists by then.
    if backend.name() == "tmux" {
        let name = crate::util::shell_quote(name);
        return format!(
            "tmux new-session -d -s {name} -c {quoted_path}; {run}; tmux switch-client -t {name}"
        );
    }
    staged
}

/// The pane to land on for `target`, from `(pane id, directory)` pairs:
/// one sitting exactly at its root, else any in a directory below it.
fn pane_in_worktree(
    panes: &[(String, String)],
    target: &str,
    roots: &[String],
) -> Option<String> {
    let inside: Vec<(&String, String)> = panes
        .iter()
        .map(|(id, path)| (id, canonical(path)))
        .filter(|(_, path)| owning_root(path, roots) == Some(target))
        .collect();
    inside
        .iter()
        .find(|(_, path)| path == target)
        .or_else(|| inside.first())
        .map(|(id, _)| (*id).clone())
}

/// Build the command that switches to the worktree at `dir`: focus a
/// pane already working in it, else its session, else a new session.
/// `rerun_hook` also runs the `.command` script in a pane that is
/// reused, as selecting a `T` row does.
fn open_worktree_command(
    backend: &dyn MultiplexerBackend,
    dir: &str,
    rerun_hook: bool,
) -> Result<String, String> {
    ensure_directory(dir)?;
    let target = canonical(dir);
    let mut roots: Vec<String> = worktrees_for(dir)
        .unwrap_or_default()
        .iter()
        .filter(|e| !e.is_bare)
        .map(|e| canonical(&e.path))
        .collect();
    if !roots.contains(&target) {
        roots.push(target.clone());
    }
    let visible: Vec<(String, String)> =
        backend.snapshot().into_iter().map(|c| (c.pane_id, c.path)).collect();
    let pane = pane_in_worktree(&visible, &target, &roots).or_else(|| {
        // tmux's snapshot has only each window's active pane. Rex's is
        // complete, and asking for all panes would query remote hosts.
        if backend.kind() == Some(MultiplexerKind::Rex) {
            return None;
        }
        let all: Vec<(String, String)> =
            backend.snapshot_all_panes().into_iter().map(|p| (p.pane_id, p.path)).collect();
        pane_in_worktree(&all, &target, &roots)
    });
    if let Some(pane) = pane
        && let Some(command) = backend.focus_command(&pane)
    {
        return Ok(if rerun_hook {
            with_command_file(backend, dir, "", Some(&pane), command)
        } else {
            command
        });
    }
    let (command, created) = session_command(backend, dir)?;
    Ok(match created {
        Some(name) => with_command_file(backend, dir, &name, None, command),
        None => command,
    })
}

/// A branch to check out into a new worktree before opening it.
#[derive(Debug, Clone)]
struct NewWorktree {
    repo_root: PathBuf,
    branch: String,
}

fn create_and_open(
    backend: &dyn MultiplexerBackend,
    dir: &str,
    create: Option<&NewWorktree>,
) -> Result<String, String> {
    if let Some(new) = create {
        if Path::new(dir).exists() {
            return Err(format!("cannot create the worktree, {dir} already exists"));
        }
        worktree::create_worktree(&new.repo_root, Path::new(dir), &new.branch, false, "")?;
    }
    open_worktree_command(backend, dir, true)
}

// ---- The `;` listing ----

/// One repository's worktrees.
#[derive(Debug, Clone, Default)]
pub(crate) struct RepoWorktrees {
    /// Where git runs for this repository.
    pub(crate) root: String,
    pub(crate) name: String,
    pub(crate) entries: Vec<WorktreeEntry>,
    /// Parallel to `entries`.
    pub(crate) visits: Vec<i64>,
    /// Branches without a worktree.
    pub(crate) branches: Vec<String>,
    /// The directory a new worktree goes under.
    pub(crate) new_worktree_dir: PathBuf,
}

/// What `git status` says about a worktree.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct WorktreeStatus {
    pub(crate) changed: usize,
    pub(crate) ahead: usize,
    pub(crate) behind: usize,
    pub(crate) no_upstream: bool,
}

/// Parse `git status --porcelain=v2 --branch`.
fn parse_status(output: &str) -> WorktreeStatus {
    let mut status = WorktreeStatus::default();
    let mut on_branch = false;
    let mut has_upstream = false;
    for line in output.lines() {
        if let Some(head) = line.strip_prefix("# branch.head ") {
            on_branch = head != "(detached)";
        } else if let Some(counts) = line.strip_prefix("# branch.ab ") {
            has_upstream = true;
            for count in counts.split_whitespace() {
                if let Some(n) = count.strip_prefix('+') {
                    status.ahead = n.parse().unwrap_or(0);
                } else if let Some(n) = count.strip_prefix('-') {
                    status.behind = n.parse().unwrap_or(0);
                }
            }
        } else if !line.starts_with('#') && !line.is_empty() {
            status.changed += 1;
        }
    }
    status.no_upstream = on_branch && !has_upstream;
    status
}

/// A pane as the listing needs it: canonical directory, and whether its
/// agent waits for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListedPane {
    pub(crate) path: String,
    pub(crate) waiting: bool,
}

pub(crate) enum ListingUpdate {
    /// The recently used repositories (outside a repository only).
    Repos(Vec<RepoWorktrees>),
    Branches { root: String, branches: Vec<String>, new_worktree_dir: PathBuf },
    Status { path: String, status: WorktreeStatus },
    Panes(Vec<ListedPane>),
}

/// What `;` mode shows, kept until the user leaves the mode so typing
/// doesn't run git per keystroke.
#[derive(Default)]
pub(crate) struct WorktreeListing {
    pub(crate) repos: Vec<RepoWorktrees>,
    /// Repositories are still being read.
    pub(crate) loading: bool,
    /// The worktree the TUI runs in, canonical.
    pub(crate) current: Option<String>,
    pub(crate) status: HashMap<String, WorktreeStatus>,
    pub(crate) panes: Vec<ListedPane>,
    pub(crate) updates: Option<mpsc::Receiver<ListingUpdate>>,
}

impl WorktreeListing {
    fn roots(&self) -> Vec<String> {
        self.repos
            .iter()
            .flat_map(|r| &r.entries)
            .filter(|e| !e.is_bare)
            .map(|e| canonical(&e.path))
            .collect()
    }
}

/// The panes working in worktree `path`: how many, and whether any
/// agent among them waits.
fn panes_of(listing: &WorktreeListing, path: &str, roots: &[String]) -> (usize, bool) {
    let target = canonical(path);
    let mut found = (0, false);
    for pane in &listing.panes {
        if owning_root(&pane.path, roots) == Some(target.as_str()) {
            found = (found.0 + 1, found.1 || pane.waiting);
        }
    }
    found
}

/// Whether `;` marks `path` with a `T`: a pane is working in it.
pub(crate) fn is_live(app: &App, path: &str) -> bool {
    app.worktree_listing
        .as_ref()
        .is_some_and(|l| panes_of(l, path, &l.roots()).0 > 0)
}

fn status_words(status: WorktreeStatus) -> Vec<String> {
    let mut words = Vec::new();
    if status.changed > 0 {
        words.push(format!("{} changed", status.changed));
    }
    if status.ahead > 0 {
        words.push(format!("{} unpushed", status.ahead));
    }
    if status.behind > 0 {
        words.push(format!("{} behind", status.behind));
    }
    if status.no_upstream {
        words.push("no upstream".to_string());
    }
    words
}

/// The `;` rows for `tokens`, in display order: worktrees by last visit
/// so the first is the previous one, then the current worktree, bare
/// repositories, worktrees whose directory is gone, and matching
/// branches without a worktree.
pub(crate) fn listing_rows(
    listing: &WorktreeListing,
    tokens: &[&str],
    home_list: &[String],
) -> Vec<HistoryRow> {
    let tokens: Vec<String> = tokens.iter().map(|t| t.to_lowercase()).collect();
    let roots = listing.roots();
    let several = listing.repos.len() > 1;
    let titled = |repo: &RepoWorktrees, label: &str| {
        if several { format!("{} · {label}", repo.name) } else { label.to_string() }
    };
    let mut ranked: Vec<(u8, HistoryRow)> = Vec::new();
    for repo in &listing.repos {
        for (idx, entry) in repo.entries.iter().enumerate() {
            let label = titled(repo, &entry.label());
            let haystack = format!("{label} {}", entry.path).to_lowercase();
            if !tokens.iter().all(|t| haystack.contains(t)) {
                continue;
            }
            let is_current = listing.current.as_deref() == Some(canonical(&entry.path).as_str());
            let mut notes = Vec::new();
            let (rank, source) = if entry.prunable {
                notes.push("directory is gone".to_string());
                (3, SOURCE_GONE)
            } else if entry.is_bare {
                (2, SOURCE_WORKTREE)
            } else {
                if is_current {
                    notes.push("current".to_string());
                }
                if panes_of(listing, &entry.path, &roots).1 {
                    notes.push("agent waiting".to_string());
                }
                if let Some(status) = listing.status.get(&entry.path) {
                    notes.extend(status_words(*status));
                }
                (u8::from(is_current), SOURCE_WORKTREE)
            };
            notes.push(crate::util::shorten_home_path(&entry.path, home_list).into_owned());
            ranked.push((
                rank,
                HistoryRow {
                    command: label,
                    directory: entry.path.clone(),
                    timestamp: repo.visits.get(idx).copied().unwrap_or(0),
                    comment: notes.join(" · "),
                    mode: "directory".to_string(),
                    source: source.to_string(),
                    workspace_label: repo.root.clone(),
                    ..Default::default()
                },
            ));
        }
    }
    ranked.sort_by_key(|(rank, row)| (*rank, std::cmp::Reverse(row.timestamp)));
    let mut rows: Vec<HistoryRow> = ranked.into_iter().map(|(_, row)| row).collect();
    if !tokens.is_empty() {
        let branches = listing.repos.iter().flat_map(|repo| {
            repo.branches.iter().map(move |branch| (repo, branch))
        });
        rows.extend(
            branches
                .filter(|(repo, branch)| {
                    let name = branch.to_lowercase();
                    let title = titled(repo, &name).to_lowercase();
                    // A repository's name alone doesn't ask for all of
                    // its branches.
                    tokens.iter().all(|t| title.contains(t)) && tokens.iter().any(|t| name.contains(t))
                })
                .take(MAX_BRANCH_ROWS)
                .map(|(repo, branch)| {
                    let path = repo.new_worktree_dir.join(branch).to_string_lossy().into_owned();
                    HistoryRow {
                        command: titled(repo, branch),
                        comment: format!(
                            "create worktree · {}",
                            crate::util::shorten_home_path(&path, home_list)
                        ),
                        directory: path,
                        output: branch.clone(),
                        mode: "directory".to_string(),
                        source: SOURCE_BRANCH.to_string(),
                        workspace_label: repo.root.clone(),
                        ..Default::default()
                    }
                }),
        );
    }
    for (idx, row) in rows.iter_mut().enumerate() {
        row.id = -(idx as i64) - 1;
    }
    rows
}

/// Read a repository's branches and the state of its worktrees, one
/// update each, so a slow checkout only delays its own markers.
fn send_details(
    tx: &mpsc::Sender<ListingUpdate>,
    root: &str,
    entries: &[WorktreeEntry],
    basedir: Option<&Path>,
) {
    let repo_root = Path::new(root);
    let main_root = worktree::find_main_repo_root(repo_root);
    let taken: Vec<&str> = entries.iter().filter_map(|e| e.branch.as_deref()).collect();
    let update = ListingUpdate::Branches {
        root: root.to_string(),
        branches: worktree::list_branches(repo_root)
            .into_iter()
            .filter(|b| !taken.contains(&b.as_str()))
            .collect(),
        new_worktree_dir: match basedir {
            Some(base) => worktree::repo_worktree_parent(base, &main_root),
            None => worktree::default_worktree_base(&main_root),
        },
    };
    // A failed send means the user left the mode.
    if tx.send(update).is_err() {
        return;
    }
    for entry in entries.iter().filter(|e| !e.is_bare && !e.prunable) {
        let Ok(out) = git_output(&entry.path, &["status", "--porcelain=v2", "--branch"]) else {
            continue;
        };
        let status = parse_status(&String::from_utf8_lossy(&out));
        if tx.send(ListingUpdate::Status { path: entry.path.clone(), status }).is_err() {
            return;
        }
    }
}

fn repo_name(root: &str, entries: &[WorktreeEntry]) -> String {
    // Git lists the main worktree first.
    worktree::repo_dir_name(Path::new(entries.first().map_or(root, |e| e.path.as_str())))
}

/// List `paths`' worktrees, each on its own thread: one dead mount must
/// not hold up the others.
fn read_recent_repos(tx: mpsc::Sender<ListingUpdate>, paths: Vec<String>, basedir: Option<PathBuf>) {
    let (repo_tx, repo_rx) = mpsc::channel();
    let expected = paths.len();
    for (idx, root) in paths.into_iter().enumerate() {
        let repo_tx = repo_tx.clone();
        std::thread::spawn(move || {
            let _ = repo_tx.send((idx, root.clone(), worktrees_for(&root).unwrap_or_default()));
        });
    }
    let deadline = std::time::Instant::now() + RECENT_WAIT;
    let mut found = Vec::new();
    for _ in 0..expected {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match repo_rx.recv_timeout(left) {
            Ok(repo) => found.push(repo),
            Err(_) => break,
        }
    }
    found.retain(|(_, _, entries)| !entries.is_empty());
    found.sort_by_key(|(idx, _, _)| *idx);
    let repos = found
        .iter()
        .map(|(_, root, entries)| RepoWorktrees {
            root: root.clone(),
            name: repo_name(root, entries),
            entries: entries.clone(),
            ..Default::default()
        })
        .collect();
    if tx.send(ListingUpdate::Repos(repos)).is_err() {
        return;
    }
    for (_, root, entries) in found {
        let (tx, basedir) = (tx.clone(), basedir.clone());
        std::thread::spawn(move || send_details(&tx, &root, &entries, basedir.as_deref()));
    }
}

/// Every local pane. A remote Rex pane's path means nothing here.
fn local_panes(kind: MultiplexerKind) -> Vec<ListedPane> {
    let panes = match crate::mux_state::read_fresh_panes(kind) {
        Some(cache) => cache.panes,
        None => crate::multiplexer::backend_for(kind).snapshot_all_panes(),
    };
    panes
        .into_iter()
        .filter(|p| crate::multiplexer::rex::split_target(&p.pane_id).0.is_none())
        .map(|p| ListedPane { path: canonical(&p.path), waiting: p.agent_waiting })
        .collect()
}

/// Read the listing on the first refresh in `;` mode. Only the current
/// repository's `git worktree list` runs in the foreground.
pub(crate) fn ensure_listing(app: &mut App) {
    if app.worktree_listing.is_some() {
        return;
    }
    let (tx, rx) = mpsc::channel();
    let mut listing = WorktreeListing { updates: Some(rx), ..Default::default() };
    let basedir = app.worktree_basedir.clone();
    let root = std::env::current_dir().ok().and_then(|cwd| worktree::find_repo_root(&cwd));
    if let Some(root) = root {
        let root = root.to_string_lossy().into_owned();
        let entries = worktree::current_repo_worktrees(app);
        let recorded = visits_dir().map(|d| read_visits(&d)).unwrap_or_default();
        listing.current = Some(canonical(&root));
        listing.repos.push(RepoWorktrees {
            name: repo_name(&root, &entries),
            visits: last_visits(&app.conn, &recorded, &entries),
            root: root.clone(),
            entries: entries.clone(),
            ..Default::default()
        });
        let tx = tx.clone();
        std::thread::spawn(move || send_details(&tx, &root, &entries, basedir.as_deref()));
    } else {
        let recent: Vec<String> = crate::sources::list_sources(&app.conn)
            .unwrap_or_default()
            .into_iter()
            .filter(|s| s.is_git)
            .take(RECENT_REPOS)
            .map(|s| s.path)
            .collect();
        if !recent.is_empty() {
            listing.loading = true;
            let tx = tx.clone();
            std::thread::spawn(move || read_recent_repos(tx, recent, basedir));
        }
    }
    // Tests must not look at the developer's own sessions.
    if !cfg!(test)
        && let Some(kind) = app.multiplexer.kind()
    {
        std::thread::spawn(move || {
            let _ = tx.send(ListingUpdate::Panes(local_panes(kind)));
        });
    }
    app.worktree_listing = Some(listing);
}

impl App {
    /// Drain the listing's background results and rebuild the rows,
    /// keeping the selection on the same destination. Called from the
    /// run loop tick.
    pub(crate) fn process_worktree_listing(&mut self) {
        let Some(mut listing) = self.worktree_listing.take() else {
            return;
        };
        let mut changed = false;
        while let Some(rx) = listing.updates.as_ref() {
            match rx.try_recv() {
                Ok(update) => {
                    changed = true;
                    self.apply_listing_update(&mut listing, update);
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    listing.updates = None;
                    changed |= std::mem::take(&mut listing.loading);
                }
            }
        }
        self.worktree_listing = Some(listing);
        if !changed || !self.is_worktree_query() {
            return;
        }
        let selected = self.selected_row().map(|r| (r.source.clone(), r.directory.clone()));
        self.rows = self.fetch().unwrap_or_default();
        self.merged_rows = self.build_merged_rows();
        let position = selected.and_then(|(source, directory)| {
            self.merged_rows.iter().position(|r| r.source == source && r.directory == directory)
        });
        let first = (!self.merged_rows.is_empty()).then_some(0);
        self.list_state.select(position.or(first));
    }

    fn apply_listing_update(&self, listing: &mut WorktreeListing, update: ListingUpdate) {
        match update {
            ListingUpdate::Repos(mut repos) => {
                let recorded = visits_dir().map(|d| read_visits(&d)).unwrap_or_default();
                for repo in &mut repos {
                    repo.visits = last_visits(&self.conn, &recorded, &repo.entries);
                }
                listing.repos = repos;
                listing.loading = false;
            }
            ListingUpdate::Branches { root, branches, new_worktree_dir } => {
                if let Some(repo) = listing.repos.iter_mut().find(|r| r.root == root) {
                    repo.branches = branches;
                    repo.new_worktree_dir = new_worktree_dir;
                }
            }
            ListingUpdate::Status { path, status } => {
                listing.status.insert(path, status);
            }
            ListingUpdate::Panes(panes) => listing.panes = panes,
        }
    }

    /// Enter on a worktree row, in `;` or in the `*` overview: switch to
    /// it, creating the worktree first for a branch that has none. The
    /// work runs in the background and ends in `process_source_job`.
    pub(crate) fn stage_worktree_selection(&mut self) {
        let Some(row) = self.selected_row() else {
            return;
        };
        let dir = row.directory.clone();
        let create = match row.source.as_str() {
            SOURCE_GONE => {
                self.set_status_message(format!(
                    "{dir} no longer exists; dispose the worktree or run `git worktree prune`"
                ));
                return;
            }
            SOURCE_BRANCH => Some(NewWorktree {
                repo_root: PathBuf::from(&row.workspace_label),
                branch: row.output.clone(),
            }),
            _ => None,
        };
        self.source_picker = Some(SourcePicker {
            source_path: dir.clone(),
            phase: if create.is_some() {
                SourcePickerPhase::Creating
            } else {
                SourcePickerPhase::Opening
            },
            options: Vec::new(),
            filter: String::new(),
            cursor: 0,
            selected: 0,
            error: None,
        });
        let (tx, rx) = mpsc::channel();
        self.source_job = Some(rx);
        match self.multiplexer.kind() {
            Some(kind) => {
                std::thread::spawn(move || {
                    let backend = crate::multiplexer::backend_for(kind);
                    let command = create_and_open(&*backend, &dir, create.as_ref());
                    let _ = tx.send(SourceJobResult::WorktreeOpened { dir, command });
                });
            }
            // Test doubles have no `kind` to rebuild on another thread.
            None => {
                let command = create_and_open(&*self.multiplexer, &dir, create.as_ref());
                let _ = tx.send(SourceJobResult::WorktreeOpened { dir, command });
            }
        }
    }

    /// Remember the switch to `dir`, so `;` and `last-worktree` lead
    /// back even if no command is run there.
    pub(crate) fn record_worktree_switch(&self, dir: &str) {
        let from = std::env::current_dir().ok().and_then(|cwd| current_worktree(&cwd));
        record_switch(from.as_deref(), dir);
    }
}

// ---- `smarthistory last-worktree` ----

/// The most recently visited worktree other than `current`.
fn previous_worktree(
    entries: &[WorktreeEntry],
    visits: &[i64],
    current: &str,
) -> Result<String, String> {
    let others: Vec<(&WorktreeEntry, i64)> = entries
        .iter()
        .zip(visits.iter().copied())
        .filter(|(e, _)| !e.is_bare && !e.prunable && canonical(&e.path) != current)
        .collect();
    if others.is_empty() {
        return Err("this repository has no other worktree".to_string());
    }
    others
        .iter()
        .filter(|(_, ts)| *ts > 0)
        .min_by_key(|(_, ts)| std::cmp::Reverse(*ts))
        .map(|(e, _)| e.path.clone())
        .ok_or_else(|| "no other worktree of this repository was visited yet".to_string())
}

/// `smarthistory last-worktree [--dir DIR] [--print]`: switch to the
/// worktree of the same repository that was visited before this one.
pub(crate) fn last_worktree_cli(
    conn: &rusqlite::Connection,
    configured: MultiplexerKind,
    dir: Option<PathBuf>,
    print: bool,
) -> Result<(), String> {
    let dir = match dir {
        Some(dir) => dir,
        None => std::env::current_dir()
            .map_err(|e| format!("could not read the current directory: {e}"))?,
    };
    let root = worktree::find_repo_root(&dir)
        .ok_or_else(|| format!("{} is not inside a git repository", dir.display()))?;
    let entries = worktrees_for(&root.to_string_lossy())?;
    let recorded = visits_dir().map(|d| read_visits(&d)).unwrap_or_default();
    let visits = last_visits(conn, &recorded, &entries);
    let current = canonical(&root.to_string_lossy());
    let target = previous_worktree(&entries, &visits, &current)?;
    if print {
        println!("{target}");
        return Ok(());
    }
    let backend = crate::multiplexer::backend_for(crate::mux_state::detect_kind(configured));
    // Not re-running `.command`: it would be typed into whatever the
    // pane is running, on every toggle.
    let command = open_worktree_command(&*backend, &target, false)?;
    let mut shell = std::process::Command::new("sh");
    shell.args(["-c", &command]);
    // The command may call `smarthistory`, which a multiplexer's key
    // binding doesn't necessarily have on its PATH.
    if let Some(bin) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs = std::iter::once(bin).chain(std::env::split_paths(&path));
        if let Ok(path) = std::env::join_paths(dirs) {
            shell.env("PATH", path);
        }
    }
    let status = shell.status().map_err(|e| format!("could not run the switch command: {e}"))?;
    if !status.success() {
        return Err(format!("could not switch to {target}"));
    }
    record_switch(Some(&current), &target);
    Ok(())
}

#[cfg(test)]
mod tests;
