#![allow(clippy::doc_lazy_continuation)]
//! Multiplexer abstraction.
//!
//! smarthistory's directory-switching TUI (the
//! `#` mode) and the panes-switching TUI
//! (the `*` mode) need three things from the
//! terminal multiplexer:
//!
//! 1. A **snapshot** of every active
//!    "context" (a tmux window, a herdr
//!    workspace) along with the cwd and
//!    a stable id. The TUI uses this to
//!    compute the `T`-marker in the
//!    directory list and to drive the
//!    panes view.
//! 2. A **focus** command that, given a
//!    context id, jumps the user's
//!    *current* terminal to that context.
//! 3. A **create** command that, given a
//!    directory and a label, brings up a
//!    fresh context rooted at that
//!    directory.
//!
//! tmux and herdr model these things
//! differently:
//!
//! - tmux: a *session* is a long-lived
//!   container; a *pane* is a single shell
//!   inside a *window*; the cwd of an
//!   active pane is the directory the
//!   user "had a session in". `select-pane
//!   -t %N && switch-client -t %N` jumps
//!   to an existing pane; `new-session -d
//!   -s NAME -c DIR; switch-client -t
//!   NAME` opens a new one.
//! - herdr: a *workspace* is a long-lived
//!   container (anchored by its root
//!   pane's cwd); a *pane* is a shell
//!   inside the workspace. `herdr
//!   workspace focus <id>` jumps to an
//!   existing workspace; `herdr workspace
//!   create --cwd DIR --label NAME`
//!   opens a new one. herdr ids are
//!   compact positional integers
//!   (`1`, `2`, …) so we always
//!   reference workspaces by id, never
//!   by name. Jumping to a *specific
//!   pane* has no CLI: it goes through
//!   the socket API's `pane.focus`
//!   method, wrapped by
//!   `smarthistory herdr focus-pane`
//!   (see [`herdr_focus_pane`]).
//!
//! The two backends share the same
//! "shape" (id, path), so the TUI sees
//! one unified model via
//! [`MultiplexerBackend::snapshot`]. The
//! focus/create commands are
//! *stage-then-run* shell strings:
//! the TUI writes them to stdout, the
//! parent shell `eval`s them, so the
//! swap is purely textual.
//!
//! ## Feature flag
//!
//! The herdr backend is gated behind the
//! `herdr` Cargo feature so the binary
//! size doesn't grow for users who
//! don't use herdr. When the feature is
//! disabled, [`MultiplexerKind::parse`]
//! still recognises `"herdr"` (so a
//! user's config doesn't silently fail
//! to parse) but the backend selection
//! always returns the tmux backend, and
//! a status message is surfaced the
//! first time a directory row is
//! selected under a herdr config.

use std::path::Path;
#[cfg(feature = "herdr")]
use crate::tui::herdr_snapshot_debug_log;

pub mod rex;

/// A full live snapshot, or the result of one independent Rex server
/// probe. A slow host must not hold back the rest of the picker.
pub(crate) enum PaneUpdate {
    Snapshot(Vec<CurrentPaneInfo>),
    RexHost { host: Option<String>, panes: Vec<CurrentPaneInfo> },
}

impl PaneUpdate {
    pub(crate) fn apply(self, rows: &mut Vec<CurrentPaneInfo>) -> bool {
        match self {
            Self::Snapshot(next) => {
                if *rows == next {
                    return false;
                }
                *rows = next;
            }
            Self::RexHost { host, panes } => {
                let on_host = |p: &CurrentPaneInfo| rex::split_target(&p.pane_id).0 == host.as_deref();
                if rows.iter().filter(|p| on_host(p)).eq(&panes) {
                    return false;
                }
                rows.retain(|p| !on_host(p));
                if host.is_none() {
                    rows.splice(..0, panes);
                } else {
                    rows.extend(panes);
                }
            }
        }
        true
    }
}

/// Which multiplexer the TUI should
/// target for directory switching.
///
/// The string form (`tmux` / `herdr`)
/// is what users put in
/// `~/.config/smarthistory/config` as
/// `multiplexer=...`; the parser is
/// case-insensitive and accepts a few
/// friendly aliases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MultiplexerKind {
    /// tmux (default). The TUI
    /// shells out to `tmux
    /// list-windows -a` and stages
    /// `tmux select-pane` /
    /// `tmux new-session` commands.
    #[default]
    Tmux,
    /// herdr. The TUI shells out
    /// to `herdr workspace list
    /// --json` / `herdr pane list`
    /// and stages `herdr workspace
    /// focus` / `herdr workspace
    /// create` commands. The
    /// `herdr` Cargo feature must
    /// be enabled; if it isn't,
    /// selecting a directory row
    /// surfaces a status message
    /// explaining the missing
    /// feature instead of staging
    /// a command.
    Herdr,
    /// Rex (the terminal). The TUI shells out to `rex do` (one Lua
    /// snapshot of every session/window/block) and stages
    /// `smarthistory rex ...` helpers that end in the app's
    /// `session.select` action. See [`rex`].
    Rex,
}

impl MultiplexerKind {
    /// Parse the user-facing config
    /// value. Returns `None` for
    /// unrecognised strings so the
    /// caller can fall back to the
    /// default and surface a warning
    /// in the same way the rest of
    /// the config parser does.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "tmux" | "" => Some(MultiplexerKind::Tmux),
            "herdr" => Some(MultiplexerKind::Herdr),
            "rex" => Some(MultiplexerKind::Rex),
            _ => None,
        }
    }

    /// Canonical string form, used
    /// for session-file persistence
    /// and for the `multiplexer=`
    /// key in the config check
    /// report.
    pub fn as_str(&self) -> &'static str {
        match self {
            MultiplexerKind::Tmux => "tmux",
            MultiplexerKind::Herdr => "herdr",
            MultiplexerKind::Rex => "rex",
        }
    }

    /// True when the requested
    /// backend is `herdr` but
    /// the binary was built
    /// without the `herdr`
    /// Cargo feature
    /// (`--no-default-features`).
    /// The TUI uses this to
    /// short-circuit the
    /// herdr path and surface
    /// a clear "build with
    /// `--features herdr` or
    /// drop the `--no-default-features`
    /// flag" status message
    /// rather than staging a
    /// broken command.
    pub fn is_herdr_unavailable(&self) -> bool {
        cfg!(not(feature = "herdr")) && *self == MultiplexerKind::Herdr
    }
}

/// One row in the active-context
/// snapshot. Mirrors
/// `crate::tui::state::TmuxWindowInfo`
/// in shape (a pane_id-equivalent
/// + a cwd) so the existing
/// `directory_tmux_pane_id` /
/// `fetch_directories` logic can
/// match against it without
/// caring which backend produced
/// it. The `pane_id` is the
/// backend's own id string
/// (tmux `%N`, herdr `w1:p1` or
/// just `1` for a workspace —
/// whatever the backend uses as
/// its `-t` / `focus` target).
///
/// `#[allow(dead_code)]` on
/// the struct + its
/// fields because the
/// production code
/// passes the struct
/// through
/// `self.multiplexer.snapshot()`
/// and only reads the
/// `pane_id` field
/// (via
/// `self.multiplexer.focus_command(&pane_id)`).
/// The `path` and
/// `window_id` fields
/// are read by tests
/// and by
/// `directory_tmux_pane_id`'s
/// lookup, but rustc's
/// field-level
/// dead-code analysis
/// only sees the
/// production callers
/// via the
/// `self.multiplexer.*`
/// trait-object
/// dispatch and reports
/// the fields as
/// unused. The fields
/// ARE meaningful (the
/// T-marker matching
/// walks `tmux_windows`
/// row by row, reading
/// `path`) — the
/// warning is a
/// false positive from
/// the field-level
/// analysis when
/// consumption happens
/// in a helper
/// function rather
/// than at the call
/// site.
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ActiveContext {
    /// Stable id the backend
    /// accepts as a focus target
    /// (tmux: `%N`; herdr: `N`).
    pub pane_id: String,
    /// Workspace / window id
    /// when relevant (tmux:
    /// `@N`, used by the `*`
    /// panes mode; herdr: also
    /// `N`, since herdr
    /// workspaces are the
    /// top-level unit). Empty
    /// for backends that don't
    /// distinguish.
    ///
    /// `#[allow(dead_code)]`
    /// because the current
    /// staging layer only
    /// consumes `pane_id`
    /// (herdr's
    /// `workspace focus`
    /// is enough on its
    /// own; tmux's
    /// `select-pane` folds
    /// the window switch
    /// in). The field is
    /// retained so a
    /// future cross-window
    /// jump on the herdr
    /// backend doesn't
    /// require a breaking
    /// change to the
    /// `MultiplexerBackend`
    /// trait.
    #[allow(dead_code)]
    pub window_id: String,
    /// Cwd of the active pane /
    /// workspace, as reported
    /// by the backend. May be
    /// a `~/x` short form
    /// (herdr uses
    /// shell-shortened paths in
    /// some commands) or an
    /// absolute path.
    pub path: String,
    /// The pane's foreground
    /// command, as reported by
    /// the backend. tmux:
    /// `#{pane_current_command}`
    /// (e.g. `ssh root@pve-1`,
    /// `vim`, `zsh`); herdr:
    /// empty — herdr's `pane
    /// list` JSON doesn't
    /// expose the foreground
    /// command today, only
    /// the `agent` name. Used
    /// by the `# hosts`
    /// matcher to detect
    /// already-connected
    /// hosts (a pane whose
    /// command starts with
    /// `ssh` and contains the
    /// target `user@host`).
    /// For herdr the matcher
    /// falls back to
    /// `workspace_label`.
    #[allow(dead_code)]
    pub current_command: String,
    /// The workspace's human-
    /// readable label. tmux:
    /// the session name (e.g.
    /// `0`, `1`, or a named
    /// session like `work`).
    /// herdr: the workspace's
    /// `label` field (the
    /// name set by `herdr
    /// workspace create
    /// --label <name>` or
    /// the user's manual
    /// label). Used by the
    /// `# hosts` matcher on
    /// herdr to detect
    /// already-created
    /// workspaces: a herdr
    /// workspace whose label
    /// matches the host's
    /// display name is
    /// treated as "this
    /// host's workspace".
    /// For tmux this is
    /// unused today (the
    /// `current_command`
    /// path is sufficient)
    /// but kept for symmetry.
    #[allow(dead_code)]
    pub workspace_label: String,
}

/// Backend trait. Each
/// implementation shells out to
/// its own multiplexer CLI. All
/// methods are silent on failure
/// (returning empty / `None`) —
/// the directory / panes UI
/// degrades gracefully when the
/// multiplexer is missing,
/// misconfigured, or running on
/// a different host.
///
/// `#[allow(dead_code)]` on
/// the trait + the
/// `ActiveContext` /
/// `CurrentPaneInfo`
/// structs because the
/// only callers go
/// through
/// `Box<dyn MultiplexerBackend>`
/// and rustc's
/// dead-code analysis
/// can't see through
/// trait-object
/// dispatch. The
/// methods are called
/// from `App::fetch_tmux_windows`
/// and the staging
/// sites in `select_for_run`
/// via
/// `self.multiplexer.snapshot()`,
/// `self.multiplexer.focus_command(...)`,
/// etc.
#[allow(dead_code)]
pub trait MultiplexerBackend: Send + Sync {
    /// Snapshot every active
    /// context. Cached by the
    /// TUI for the lifetime of
    /// the session (the pane
    /// set doesn't change while
    /// the TUI is the
    /// foreground process).
    fn snapshot(&self) -> Vec<ActiveContext>;

    /// Snapshot the panes in the
    /// *current* context (the
    /// one the TUI is running
    /// in), excluding the
    /// caller's own pane. Used
    /// by the `*` panes view.
    /// Returns rows in
    /// display-ready form
    /// (id, window_id, path,
    /// command, is_last).
    fn snapshot_current_panes(&self, current_pane: &str) -> Vec<CurrentPaneInfo>;

    /// Which real backend this is. `None` (the default) for test
    /// doubles, which keeps them away from the shell server's
    /// on-disk pane cache (`crate::mux_cache`): only a real backend's
    /// snapshot may be replaced by the cached copy.
    fn kind(&self) -> Option<MultiplexerKind> {
        None
    }

    /// Every pane, not filtered for any caller: nothing excluded, and
    /// `is_last` only where it is caller-independent (tmux's own
    /// `pane_last` flag). This is what the shell server's background
    /// monitor caches; [`panes_for_caller`] turns it into what
    /// [`Self::snapshot_current_panes`] returns.
    fn snapshot_all_panes(&self) -> Vec<CurrentPaneInfo> {
        self.snapshot_current_panes("")
    }

    /// Stage a command that, when
    /// the parent shell runs it,
    /// focuses the given
    /// (already-existing) context.
    /// Returns `None` when the
    /// backend has no equivalent
    /// (e.g. the id is stale).
    ///
    /// Used by the directories-mode
    /// `#` flow: the user picks a
    /// directory whose pane id is
    /// known, and the staged
    /// command brings the user to
    /// that pane's workspace. For
    /// tmux this is
    /// `select-pane -t %N && switch-client -t %N`;
    /// for herdr it's
    /// `herdr workspace focus <ws>`
    /// (the pane id's `:pN`
    /// suffix is stripped
    /// because `workspace focus`
    /// accepts a workspace id,
    /// not a pane id). So the
    /// directories-mode behavior
    /// is "focus the workspace
    /// the directory lives in" —
    /// not the specific pane.
    fn focus_command(&self, pane_id: &str) -> Option<String>;

    /// Stage a command that
    /// switches to the
    /// **session / workspace**
    /// as a whole (the parent
    /// of one or more panes).
    /// Used by the `*`-mode
    /// "workspace row" the
    /// user picks to jump to
    /// the workspace without
    /// targeting a specific
    /// pane. Returns `None`
    /// when the backend can't
    /// build a command (stale
    /// id, no server, etc.).
    ///
    /// - tmux:
    ///   `tmux switch-client -t <session-name>`
    ///   (brings the session's
    ///   focused window forward).
    /// - herdr:
    ///   `herdr workspace focus <workspace-id>`
    ///   (brings the workspace's
    ///   focused tab forward).
    fn focus_session(&self, session_label: &str) -> Option<String>;

    /// Stage a command that
    /// switches to a specific
    /// **pane** (not just the
    /// session / workspace).
    /// Used by the `*`-mode
    /// "pane row" the user
    /// picks to jump directly
    /// to that pane, switching
    /// the workspace / window
    /// as needed so the pane is
    /// reachable. Returns
    /// `None` when the backend
    /// can't build a command.
    ///
    /// - tmux:
    ///   `tmux select-pane -t <pane_id> && tmux switch-client -t <pane_id>`
    ///   (the `tab_id` is
    ///   tmux's window id, used
    ///   only as the second
    ///   target when
    ///   `select-window` is
    ///   needed; in practice
    ///   tmux's `switch-client -t <pane_id>`
    ///   already switches the
    ///   window for you so
    ///   `tab_id` is ignored).
    /// - herdr:
    ///   `smarthistory herdr focus-pane <pane_id>`
    ///   — a thin wrapper around the socket API's `pane.focus`
    ///   method, which is the only way to target a specific pane
    ///   id in herdr 0.9.x. (herdr's CLI has no equivalent:
    ///   `herdr pane focus` is *neighbour* focus and requires
    ///   `--direction`, `tab focus` is tab-scoped, and
    ///   `agent focus` takes only agent rows.)
    fn focus_pane(&self, pane_id: &str, tab_id: &str) -> Option<String>;

    /// [`Self::focus_pane`] with the id of the session the pane lives
    /// in, when the caller knows it. Rex uses it to skip searching for
    /// the block; the other backends ignore it.
    fn focus_pane_in(
        &self,
        pane_id: &str,
        _session_id: Option<&str>,
        tab_id: &str,
    ) -> Option<String> {
        self.focus_pane(pane_id, tab_id)
    }

    /// Stage a command that, when
    /// the parent shell runs it,
    /// creates a fresh context
    /// rooted at `dir` and jumps
    /// to it. `label` is a
    /// human-readable name (tmux
    /// session name, herdr
    /// workspace label).
    fn create_command(&self, dir: &Path, label: &str) -> Option<String>;

    /// Every session/workspace with the directories it is rooted in.
    /// `None` means the list could not be read, which callers must not
    /// treat as "no sessions".
    fn list_sessions(&self) -> Option<Vec<MuxSession>> {
        None
    }

    /// Stage a command that creates a new session labelled `label`
    /// in `dir`, types each of `lines` (each followed by Enter) into
    /// its first terminal, and shows it. Used to open a configured
    /// host's `ssh` connection. `None` when the backend has no such
    /// one-shot form; the caller then builds its own command.
    fn create_running_command(&self, _dir: &Path, _label: &str, _lines: &[&str]) -> Option<String> {
        None
    }

    /// Stage a command that runs
    /// `body` *inside* the given
    /// pane (used by the
    /// `.command` file hook to
    /// bootstrap a project after
    /// focus / create). For tmux
    /// this is `tmux send-keys`; for
    /// herdr this is `herdr pane
    /// send-text`.
    fn send_in_pane_command(&self, pane_id: &str, body: &str) -> Option<String>;

    /// Read the last `lines` visible lines of the given
    /// pane for use as an output-preview in the TUI. For
    /// herdr this is `herdr pane read <pane_id> --lines N`;
    /// for tmux we don't have an equivalent (the
    /// `capture-pane` machinery is not exposed here), so
    /// the tmux implementation returns `None` and the
    /// caller falls back to a "(no preview available)"
    /// placeholder. Best-effort: a failure (`None`) is
    /// rendered as a placeholder, not an error.
    fn read_pane(&self, pane_id: &str, lines: usize) -> Option<String>;

    /// [`Self::read_pane`] with the id of the session the pane lives
    /// in, when the caller knows it (the `*` view's snapshot does).
    /// Rex uses it to read the block without searching every session
    /// for it; the other backends address panes globally and ignore it.
    fn read_pane_in(&self, pane_id: &str, _session_id: Option<&str>, lines: usize) -> Option<String> {
        self.read_pane(pane_id, lines)
    }

    /// Backend name for status
    /// messages and the help
    /// overlay ("tmux" / "herdr").
    fn name(&self) -> &'static str;
}

/// A tmux session or herdr workspace, as needed to decide whether to
/// reuse it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MuxSession {
    /// Stable target for [`MultiplexerBackend::focus_session`]: tmux
    /// `$N`, herdr workspace id.
    pub id: String,
    /// tmux session name or herdr workspace label.
    pub name: String,
    /// tmux: the session's start directory. herdr: every pane's cwd,
    /// since workspaces carry no directory of their own.
    pub roots: Vec<String>,
}

/// Parse `list-sessions -F '#{session_id}\t#{session_name}\t#{session_path}'`.
fn parse_tmux_sessions(output: &str) -> Vec<MuxSession> {
    output
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            let id = fields.next()?.to_string();
            let name = fields.next()?.to_string();
            let root = fields.next()?.to_string();
            Some(MuxSession { id, name, roots: vec![root] })
        })
        .collect()
}

/// A row in the `*` panes
/// view. Mirrors what the
/// existing tmux-based
/// `fetch_session_panes`
/// produces.
///
/// `#[allow(dead_code)]` on
/// the struct + its
/// fields for the same
/// reason as
/// [`ActiveContext`]:
/// the production code
/// constructs rows
/// (via
/// `self.multiplexer.snapshot_current_panes()`)
/// but only consumes
/// `pane_id` (via
/// `self.multiplexer.focus_command(&pane_id)`);
/// the other fields are
/// read by tests and by
/// the `session_panes`
/// view, which is a
/// helper that
/// rustc's
/// field-level
/// dead-code analysis
/// can't see when the
/// row reaches it via
/// `self.session_panes`
/// (a `Vec<HistoryRow>`,
/// not a
/// `Vec<CurrentPaneInfo>`).
#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CurrentPaneInfo {
    /// tmux: `%N`; herdr: `w1:p1`
    /// (workspace-scoped pane
    /// id).
    pub pane_id: String,
    /// tmux: `@N`; herdr: `N`
    /// (workspace id, used as
    /// the focus target when
    /// the pane is in another
    /// workspace).
    ///
    /// `#[allow(dead_code)]`
    /// for the same reason
    /// as
    /// [`ActiveContext::window_id`]:
    /// retained for future
    /// cross-workspace
    /// jumps; the current
    /// staging layer folds
    /// the window switch
    /// into the backend's
    /// `focus_command`.
    #[allow(dead_code)]
    pub window_id: String,
    /// The pane's
    /// **parent unit** — the
    /// thing that contains
    /// the pane and that
    /// `select_for_run`'s
    /// pane-row handler stages
    /// a focus command on.
    /// tmux: the window id
    /// (`@N`). herdr: the tab
    /// id (`wA:t1`). The
    /// `focus_pane` backend
    /// method receives this
    /// alongside the pane id
    /// so it can construct
    /// the full staged
    /// sequence (e.g. for
    /// herdr:
    /// `workspace focus && tab focus`).
    /// Empty when the backend
    /// can't resolve it (the
    /// pane is fresh / the
    /// JSON didn't carry it).
    pub tab_id: String,
    /// Human-readable label
    /// for the pane's
    /// **session / workspace**
    /// — the unit the user
    /// recognizes at a glance
    /// as "where this pane
    /// lives". tmux: the
    /// session name (e.g.
    /// `0`, `1`, or a
    /// named session like
    /// `work`). herdr: the
    /// workspace id (e.g.
    /// `wA`). Used by the
    /// renderer to group panes
    /// under a workspace /
    /// session header row
    /// (no longer a
    /// `[label]` chip on every
    /// row — see the new
    /// `mode == "workspace"`
    /// row type in
    /// `fetch_session_panes_impl`).
    pub session_label: String,
    /// Cwd of the pane, as
    /// reported by the backend.
    pub path: String,
    /// The pane's foreground
    /// command (best-effort;
    /// empty when the backend
    /// can't tell).
    pub current_command: String,
    /// True for the
    /// "previously-active"
    /// pane — the one the
    /// backend's `last-pane`
    /// equivalent would jump
    /// to. The TUI bubbles
    /// this row to the top so
    /// pressing Enter flips
    /// back to where the user
    /// just was.
    pub is_last: bool,
    /// True when an AI agent (Claude, Codex, pi, …) runs in the pane
    /// and is waiting for the user: idle at its prompt, done with a
    /// turn, or blocked on a permission / question. herdr: the pane's
    /// `agent_status`; Rex: the `program_status` records (OSC 7501)
    /// the foreground program reports; tmux: never set.
    #[serde(default)]
    pub agent_waiting: bool,
    /// The pane its session shows when switched to: the focused pane
    /// of the active window. The `*` view previews this one on the
    /// session's row. Rex and herdr set it; without it (tmux, or an
    /// unfocused herdr workspace) the first listed pane stands in.
    #[serde(default)]
    pub active: bool,
}

/// Whether a herdr `agent_status` / Rex `program_status` state means
/// the agent is waiting for the user. `idle` and `done` sit at the
/// prompt, `blocked` waits on an approval or question; `working`,
/// `error`, `unknown` and anything new don't count.
pub(crate) fn agent_state_is_waiting(state: &str) -> bool {
    matches!(state, "idle" | "done" | "blocked")
}

/// Construct the right backend
/// for the configured kind.
///
/// The `herdr` backend is only
/// available when the `herdr`
/// Cargo feature is compiled
/// in. When the user requests
/// `MultiplexerKind::Herdr` on a
/// non-`herdr` build, we still
/// return a tmux backend; the
/// `is_herdr_unavailable()` check
/// on the kind surfaces a status
/// message at the staging site
/// (the user's intent is
/// preserved, but they get a
/// clear explanation rather
/// than a silent no-op).
pub fn backend_for(kind: MultiplexerKind) -> Box<dyn MultiplexerBackend> {
    match kind {
        MultiplexerKind::Tmux => Box::new(TmuxBackend),
        #[cfg(feature = "herdr")]
        MultiplexerKind::Herdr => Box::new(HerdrBackend),
        #[cfg(not(feature = "herdr"))]
        MultiplexerKind::Herdr => Box::new(TmuxBackend),
        MultiplexerKind::Rex => Box::new(rex::RexBackend),
    }
}

/// Turn an unfiltered [`MultiplexerBackend::snapshot_all_panes`] list
/// into the `*`-view list for one caller: drop the caller's own pane
/// (no "switch to myself" row) and, for herdr, mark the panes of the
/// caller's own workspace as `is_last` so it bubbles to the top.
///
/// For herdr the caller's pane is `$HERDR_PANE_ID` when set (herdr
/// injects it into every managed pane), falling back to
/// `current_pane`. tmux's `is_last` is tmux's own `pane_last` flag,
/// already in the rows, so only the exclusion applies.
pub fn panes_for_caller(
    kind: MultiplexerKind,
    rows: Vec<CurrentPaneInfo>,
    current_pane: &str,
) -> Vec<CurrentPaneInfo> {
    match kind {
        MultiplexerKind::Tmux => rows
            .into_iter()
            .filter(|r| current_pane.is_empty() || r.pane_id != current_pane)
            .collect(),
        // Rex injects `$REX_BLOCK` into every terminal it opens.
        MultiplexerKind::Rex => {
            let me = std::env::var("REX_BLOCK")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| current_pane.to_string());
            rows.into_iter()
                .filter(|r| me.is_empty() || r.pane_id != me)
                .collect()
        }
        MultiplexerKind::Herdr => {
            let me = std::env::var("HERDR_PANE_ID")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| current_pane.to_string());
            herdr_panes_for_pane(rows, &me)
        }
    }
}

/// The herdr half of [`panes_for_caller`], with the caller's pane id
/// passed in (no env lookup) so it is testable.
fn herdr_panes_for_pane(rows: Vec<CurrentPaneInfo>, me: &str) -> Vec<CurrentPaneInfo> {
    let my_workspace = me.split(':').next().filter(|s| !s.is_empty());
    rows.into_iter()
        .filter(|r| me.is_empty() || r.pane_id != me)
        .map(|mut r| {
            r.is_last = my_workspace.map(|w| r.window_id == w).unwrap_or(false);
            r
        })
        .collect()
}

// --- tmux backend ------------------------------------------------

/// tmux implementation. Wraps
/// the existing `tmux
/// list-windows -a` and `tmux
/// list-panes -s` invocations
/// behind the
/// [`MultiplexerBackend`] trait.
struct TmuxBackend;

/// Read a `tmux list-windows -a
/// -F <fmt>` invocation,
/// returning one
/// [`ActiveContext`] per
/// non-empty output line. The
/// format matches the one used
/// by `fetch_tmux_windows` in
/// the TUI (pane_id | cwd |
/// active:0|1 | Layout: ...).
fn tmux_list_windows_parse(stdout: &[u8]) -> Vec<ActiveContext> {
    let mut out = Vec::new();
    let text = match std::str::from_utf8(stdout) {
        Ok(t) => t,
        Err(_) => return out,
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('|').map(str::trim).collect();
        if parts.len() < 3 {
            continue;
        }
        let pane_id = parts[0];
        let path = parts[1];
        // `active:0` / `active:1`.
        let active = parts[2].starts_with("active:1");
        if !active {
            continue;
        }
        if pane_id.is_empty() || path.is_empty() {
            continue;
        }
        // Optional fields (added
        // when the snapshot grew
        // to include
        // `pane_current_command`
        // and `session_name` for
        // the `# hosts` matcher).
        // Older parsers see a
        // 3-field row and leave
        // both empty.
        let current_command = parts.get(4).map(|s| s.to_string()).unwrap_or_default();
        let session_name = parts.get(5).map(|s| s.to_string()).unwrap_or_default();
        out.push(ActiveContext {
            pane_id: pane_id.to_string(),
            window_id: String::new(),
            path: path.to_string(),
            current_command,
            workspace_label: session_name,
        });
    }
    out
}

/// Read a `tmux list-panes -s
/// -F <fmt>` invocation and
/// return one
/// [`CurrentPaneInfo`] per
/// line. Mirrors
/// `fetch_session_panes_impl`'s
/// parser so the same field
/// semantics carry over.
fn tmux_list_panes_parse(stdout: &[u8], current_pane: &str) -> Vec<CurrentPaneInfo> {
    let mut out = Vec::new();
    let text = match std::str::from_utf8(stdout) {
        Ok(t) => t,
        Err(_) => return out,
    };
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('|').map(str::trim).collect();
        // Field order is
        // determined by the
        // `FORMAT` constant in
        // `TmuxBackend::snapshot_current_panes`:
        //   pane_id | window_id |
        //   session_name |
        //   pane_current_path |
        //   pane_current_command |
        //   pane_last flag
        // (6 fields). Older
        // format-strings could
        // produce 5 fields
        // (without session_name),
        // so we also accept that
        // — `session_label`
        // falls back to the
        // window id when the
        // field is missing.
        if parts.len() < 4 {
            continue;
        }
        let pane_id = parts[0];
        if pane_id.is_empty() || pane_id == current_pane {
            continue;
        }
        let window_id = parts[1].to_string();
        // session_name is in
        // position 2 if the
        // format string
        // includes it (6-field
        // form); otherwise
        // the 5-field legacy
        // form has path at
        // position 2. We
        // detect by counting:
        // 6+ fields → session_name
        // present; 4-5 fields →
        // legacy form, fall back to window_id.
        // The fetch path adds
        // `#{session_name}` so
        // this is the populated
        // case in practice; the
        // fallback keeps older
        // scratch invocations
        // (`tmux list-panes` from
        // the CLI) usable as a
        // dev/debug path.
        let (session_label, path, current_command, is_last) = if parts.len() >= 6 {
            (
                parts[2].to_string(),
                parts[3].to_string(),
                parts[4].to_string(),
                parts.get(5).copied().unwrap_or("0") == "1",
            )
        } else {
            (
                window_id.clone(),
                parts[2].to_string(),
                parts[3].to_string(),
                parts.get(4).copied().unwrap_or("0") == "1",
            )
        };
        // `tab_id` for tmux is
        // the window id (`@N`).
        // `focus_pane` ignores
        // it (tmux's
        // `switch-client -t <pane_id>`
        // switches the window
        // for you) but it's
        // kept on the row
        // so the user can
        // see the window id
        // in the row's `output`
        // slot if they care.
        let tab_id = window_id.clone();
        out.push(CurrentPaneInfo {
            pane_id: pane_id.to_string(),
            window_id,
            tab_id,
            session_label,
            path,
            current_command,
            is_last,
            agent_waiting: false,
            active: false,
        });
    }
    out
}

/// Spawn a `tmux ...` subprocess
/// with the given args and a
/// bounded timeout. Returns
/// `None` on failure (tmux
/// missing, no server,
/// timeout, parse error). The
/// timeout is read from
/// `TMUX_PANE_PROBE_TIMEOUT_MS`
/// (default 1000 ms) to match
/// the existing behaviour.
///
/// `#[allow(dead_code)]` on
/// the function because
/// the only callers
/// live inside
/// `impl MultiplexerBackend for TmuxBackend`
/// (in `TmuxBackend::snapshot`
/// and
/// `TmuxBackend::snapshot_current_panes`).
/// When the `multiplexer`
/// field on `App` is the
/// tmux backend (the
/// default), those impl
/// methods are called
/// from
/// `App::fetch_tmux_windows`
/// and
/// `App::fetch_session_panes_impl`
/// via
/// `self.multiplexer.snapshot()`,
/// but rustc's
/// dead-code analysis
/// can't see through
/// the trait-object
/// dispatch on its
/// own. See the trait's
/// `#[allow(dead_code)]`
/// for the full
/// rationale.
/// The name of the multiplexer session the TUI is running inside:
/// tmux's `#{session_name}` (`tmux display-message -p '#S'`) or the
/// herdr workspace label — the same "<current>" resolution
/// `smarthistory pane-exec` uses to find its `session.<id>`/`host.<id>`
/// entry, and the same string `# hosts` rows show in their badge.
///
/// Returns `None` when not inside a multiplexer session (neither
/// `$TMUX` nor `$HERDR_PANE_ID` set), when the probe fails, or when
/// it comes back empty. `pub(crate)` (rather than private to
/// `main.rs`'s `pane-exec` arm) so the TUI's "create a persistent
/// session from the current one" action resolves the name exactly the
/// same way.
pub(crate) fn current_session_name() -> Option<String> {
    #[cfg(feature = "herdr")]
    let herdr_label = herdr_current_workspace_label();
    #[cfg(not(feature = "herdr"))]
    let herdr_label: Option<String> = None;

    herdr_label
        .or_else(|| {
            if std::env::var("TMUX").is_err() {
                return None;
            }
            // Target THIS pane explicitly, so the answer never depends
            // on tmux's notion of which client/session is "current" —
            // that resolution involves the attached-client state and
            // is not what the caller means by "the session I'm in".
            // When `$TMUX_PANE` is somehow absent, fall back to the
            // untargeted form rather than failing outright.
            let pane = std::env::var("TMUX_PANE").unwrap_or_default();
            let mut args: Vec<&str> = vec!["display-message", "-p"];
            if !pane.is_empty() {
                args.push("-t");
                args.push(pane.as_str());
            }
            args.push("#S");
            let bytes = tmux_run(&args)?;
            Some(String::from_utf8_lossy(&bytes).trim().to_string())
        })
        .filter(|s| !s.is_empty())
}

#[allow(dead_code)]
fn set_nonblocking(fd: std::os::fd::RawFd) {
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL, 0);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
}

fn tmux_run(args: &[&str]) -> Option<Vec<u8>> {
    let timeout_ms: u64 = std::env::var("TMUX_PANE_PROBE_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1000);
    run_bounded("tmux", args, timeout_ms)
}

/// Run `program args...`, collecting stdout, killing it after
/// `timeout_ms`. `None` on spawn failure or timeout. Shared by the
/// tmux and Rex backends.
pub(crate) fn run_bounded(program: &str, args: &[&str], timeout_ms: u64) -> Option<Vec<u8>> {
    run_bounded_without(program, args, timeout_ms, &[])
}

/// [`run_bounded`] with the environment variables in `unset` removed
/// from the child's environment.
fn run_bounded_without(
    program: &str,
    args: &[&str],
    timeout_ms: u64,
    unset: &[&str],
) -> Option<Vec<u8>> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut command = Command::new(program);
    for var in unset {
        command.env_remove(var);
    }
    let mut child = match command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return None,
    };
    // Bounded wait. We can't
    // easily wait_with_output
    // with a timeout from
    // std (no native wait
    // timeout until Rust
    // 1.66 with `child.wait()`
    // plus a thread), so we
    // use the same `try_wait`
    // + sleep poll as the
    // existing TUI code.
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    let mut stdout = child.stdout.take()?;
    {
        use std::os::fd::AsRawFd;
        set_nonblocking(stdout.as_raw_fd());
    }
    let mut buf = Vec::new();
    loop {
        let mut chunk = [0u8; 4096];
        match stdout.read(&mut chunk) {
            // A closed pipe still delivers whatever the OS
            // buffered even after the child has exited — only
            // Ok(0) means the buffer is actually drained. Do NOT
            // break early on `child.try_wait()` here: `tmux`
            // routinely finishes before we've read all of a
            // >4096-byte response, and breaking on "child already
            // exited" truncates the output.
            Ok(0) => break,
            Ok(n) => { buf.extend_from_slice(&chunk[..n]); continue; },
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {} // Sleep below
            Err(_) => break,
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    child.wait().ok()?.success().then_some(buf)
}

impl MultiplexerBackend for TmuxBackend {
    fn kind(&self) -> Option<MultiplexerKind> {
        Some(MultiplexerKind::Tmux)
    }

    fn snapshot(&self) -> Vec<ActiveContext> {
        // Field order:
        //   pane_id | pane_current_path |
        //   active flag | window_layout |
        //   pane_current_command |
        //   session_name
        //
        // The last two are consumed by
        // the `# hosts` matcher in
        // `select_for_run_impl` (the
        // `host` arm) to detect
        // already-connected SSH
        // sessions and to map a pane
        // back to its session / window
        // when focusing an existing
        // workspace. The other consumers
        // of this snapshot (the `#`
        // directories-mode T-marker
        // lookup) only read `path`, so
        // adding fields is
        // backward-compatible.
        const FORMAT: &str = "\
            #{pane_id} | \
            #{pane_current_path} | \
            active:#{window_active} | \
            Layout: #{window_layout} | \
            #{pane_current_command} | \
            #{session_name}";
        match tmux_run(&["list-windows", "-a", "-F", FORMAT]) {
            Some(bytes) => tmux_list_windows_parse(&bytes),
            None => Vec::new(),
        }
    }

    fn snapshot_current_panes(&self, current_pane: &str) -> Vec<CurrentPaneInfo> {
        // `-a` (list all
        // sessions) rather than
        // `-s` (current
        // session only) so
        // the `*`-mode list
        // spans every pane the
        // user can jump to,
        // regardless of which
        // session it lives in.
        // The format includes
        // `#{session_name}` so
        // the row renderer can
        // visually identify
        // which session a pane
        // belongs to (the user
        // explicitly asked for
        // this — without it,
        // multiple sessions'
        // panes would be
        // visually
        // indistinguishable).
        //
        // Field order:
        //   pane_id | window_id |
        //   session_name |
        //   pane_current_path |
        //   pane_current_command |
        //   pane_last flag
        panes_for_caller(MultiplexerKind::Tmux, self.snapshot_all_panes(), current_pane)
    }

    fn snapshot_all_panes(&self) -> Vec<CurrentPaneInfo> {
        const FORMAT: &str = "#{pane_id} | #{window_id} | #{session_name} | #{pane_current_path} | #{pane_current_command} | #{?pane_last,1,0}";
        match tmux_run(&["list-panes", "-a", "-F", FORMAT]) {
            Some(bytes) => tmux_list_panes_parse(&bytes, ""),
            None => Vec::new(),
        }
    }

    fn focus_command(&self, pane_id: &str) -> Option<String> {
        if pane_id.is_empty() {
            return None;
        }
        // `&&` chains the two
        // calls: if `select-pane`
        // fails (pane disappeared
        // between snapshot and
        // Enter), don't try to
        // switch-client to a
        // dead target.
        Some(format!(
            "tmux select-pane -t {} && \
             tmux switch-client -t {}",
            pane_id, pane_id
        ))
    }

    fn focus_session(&self, session_label: &str) -> Option<String> {
        if session_label.is_empty() {
            return None;
        }
        // `switch-client -t <session-name>`
        // brings the session's
        // focused window forward
        // as the active one.
        // The session name from
        // tmux's `#{session_name}`
        // is the user's
        // human-readable identifier
        // (e.g. `0`, `1`, or a
        // named session like
        // `work`), and tmux accepts
        // it directly. Quote the
        // label defensively so a
        // name containing spaces or
        // metacharacters doesn't
        // break the staged command.
        Some(format!(
            "tmux switch-client -t {}",
            crate::util::shell_quote(session_label)
        ))
    }

    fn focus_pane(&self, pane_id: &str, _tab_id: &str) -> Option<String> {
        // For tmux the per-pane
        // focus is the same as the
        // directories-mode T-marker
        // focus (select-pane &&
        // switch-client).
        // `switch-client -t <pane_id>`
        // already switches the
        // window for you, so the
        // `tab_id` argument (the
        // window id `@N`) is
        // ignored — kept as a
        // parameter so the trait
        // contract is uniform
        // across backends.
        self.focus_command(pane_id)
    }

    fn create_command(&self, dir: &Path, label: &str) -> Option<String> {
        // Expand `~` ourselves —
        // tmux doesn't do it.
        let path = crate::util::expand_home_to_absolute(
            &dir.to_string_lossy(),
            &[std::env::var("HOME").unwrap_or_default()],
        )
        .into_owned();
        let quoted_path = crate::util::shell_quote(&path);
        // `-d` (detached) +
        // explicit switch-client
        // so the smarthistory
        // process's TTY isn't
        // stolen by the new
        // session.
        Some(format!(
            "tmux new-session -d -s {} -c {}; \
             tmux switch-client -t {}",
            crate::util::shell_quote(label),
            quoted_path,
            crate::util::shell_quote(label)
        ))
    }

    fn list_sessions(&self) -> Option<Vec<MuxSession>> {
        let output =
            tmux_run(&["list-sessions", "-F", "#{session_id}\t#{session_name}\t#{session_path}"])?;
        Some(parse_tmux_sessions(&String::from_utf8_lossy(&output)))
    }

    fn send_in_pane_command(&self, pane_id: &str, body: &str) -> Option<String> {
        if pane_id.is_empty() {
            return None;
        }
        Some(format!(
            "tmux send-keys -t {} {} Enter",
            pane_id,
            crate::util::shell_quote(body)
        ))
    }

    fn read_pane(&self, _pane_id: &str, _lines: usize) -> Option<String> {
        // tmux's `capture-pane` machinery isn't exposed in
        // this trait's `tmux_run` helper (it'd be a
        // separate binary path), and we want a single
        // `MultiplexerBackend` API. The tmux backend
        // therefore returns `None` and the TUI falls back
        // to a "(no preview)" placeholder. Only the herdr
        // backend currently surfaces live pane content.
        None
    }

    fn name(&self) -> &'static str {
        "tmux"
    }
}

// --- herdr backend -----------------------------------------------

/// herdr implementation. Shells
/// out to `herdr workspace list`
/// and `herdr pane list` and
/// stages `herdr workspace
/// focus` / `herdr workspace
/// create` / `herdr pane
/// send-text` commands.
///
/// herdr's `workspace list` is
/// a CLI; the JSON shape is not
/// documented in the public
/// docs, so we parse the
/// human-readable table output
/// (the same way the TUI
/// currently parses
/// `tmux list-windows`).
#[cfg(feature = "herdr")]
struct HerdrBackend;

/// Run a `herdr ...` subprocess
/// and return its JSON stdout
/// parsed as a
/// `serde_json::Value`.
/// Bounded by the same
/// `TMUX_PANE_PROBE_TIMEOUT_MS`
/// env var as the tmux
/// path (default 1000 ms;
/// the env-var name is
/// kept for back-compat
/// with the existing
/// setting).
///
/// `#[allow(dead_code)]` for
/// the same reason as
/// `tmux_run` — the only
/// callers live inside
/// `impl MultiplexerBackend for HerdrBackend`
/// (in
/// `HerdrBackend::snapshot`
/// and
/// `HerdrBackend::snapshot_current_panes`).
/// When the `multiplexer`
/// field on `App` is the
/// herdr backend, those
/// impl methods are
/// called from
/// `App::fetch_tmux_windows`
/// and
/// `App::fetch_session_panes_impl`
/// via
/// `self.multiplexer.snapshot()`,
/// but rustc's
/// dead-code analysis
/// can't see through
/// the trait-object
/// dispatch on its own.
/// See the trait's
/// `#[allow(dead_code)]`
/// for the full
/// rationale.
#[cfg(feature = "herdr")]
#[allow(dead_code)]
fn herdr_run_json(args: &[&str]) -> Option<serde_json::Value> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let timeout_ms: u64 = std::env::var("TMUX_PANE_PROBE_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1000);
    let mut child = match Command::new("herdr")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            herdr_snapshot_debug_log(&format!(
                "herdr_run_json spawn FAILED: herdr {:?} (kind: {:?})",
                args, e
            ));
            return None;
        }
    };
    let mut stdout = child.stdout.take()?;
    {
        use std::os::fd::AsRawFd;
        set_nonblocking(stdout.as_raw_fd());
    }
    let mut buf = Vec::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        let mut chunk = [0u8; 4096];
        match stdout.read(&mut chunk) {
            // A closed pipe still delivers whatever the OS
            // buffered even after the child has exited — only
            // Ok(0) means the buffer is actually drained. Do NOT
            // break early on `child.try_wait()` here: `herdr`
            // subcommands routinely finish before we've read all
            // of a >4096-byte response (each chunk is 4096 bytes),
            // and breaking on "child already exited" truncates the
            // JSON mid-value, which then fails to parse.
            Ok(0) => break,
            Ok(n) => { buf.extend_from_slice(&chunk[..n]); continue; },
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(_) => break,
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            herdr_snapshot_debug_log(&format!(
                "herdr_run_json TIMEOUT after {}ms: herdr {:?} (HERDR_PANE_ID={:?}); \
                 see https://github.com/<your-herdr-fork>/issues if the \
                 TUI is a herdr popup",
                timeout_ms,
                args,
                std::env::var("HERDR_PANE_ID").ok()
            ));
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let _ = child.wait();
    if buf.is_empty() {
        herdr_snapshot_debug_log(&format!(
            "herdr_run_json EMPTY STDOUT: herdr {:?} (HERDR_PANE_ID={:?})",
            args,
            std::env::var("HERDR_PANE_ID").ok()
        ));
        return None;
    }
    let parsed: Option<serde_json::Value> = serde_json::from_slice(&buf).ok();
    if let Some(ref v) = parsed {
        herdr_snapshot_debug_log(&format!(
            "herdr_run_json OK: herdr {:?} -> {} bytes, {} top-level keys",
            args,
            buf.len(),
            v.as_object().map(|m: &serde_json::Map<String, serde_json::Value>| m.len()).unwrap_or(0)
        ));
    } else {
        herdr_snapshot_debug_log(&format!(
            "herdr_run_json JSON PARSE FAILED: herdr {:?} -> {} bytes; first 200 chars: {:?}",
            args,
            buf.len(),
            String::from_utf8_lossy(&buf[..buf.len().min(200)])
        ));
    }
    parsed
}

/// One row of
/// `herdr pane list`
/// JSON. Both the
/// directory
/// T-marker snapshot
/// and the `*`-mode
/// panes view
/// consume this
/// shape — the only
/// data source the
/// TUI needs to
/// tell "is there an
/// active pane in
/// this directory?"
/// and "what panes
/// can I switch to
/// from here?".
#[cfg(feature = "herdr")]
#[derive(Debug, Clone)]
#[allow(dead_code)]
struct HerdrPaneRecord {
    /// herdr's own focus flag for the pane.
    focused: bool,
    pane_id: String,
    workspace_id: String,
    /// The pane's tab id
    /// (`wA:t1`), used by
    /// the `focus_pane`
    /// backend method to
    /// stage
    /// `herdr tab focus <tab_id>`
    /// so the user lands
    /// in the right tab
    /// (not just the right
    /// workspace).
    tab_id: String,
    /// The directory the
    /// foreground process
    /// is actually in
    /// (herdr's
    /// `foreground_cwd`,
    /// falling back to
    /// the workspace's
    /// initial cwd).
    cwd: String,
    /// The detected agent
    /// name (e.g. "pi",
    /// "claude code",
    /// "codex"). Empty
    /// when herdr hasn't
    /// detected an agent
    /// in this pane.
    agent: String,
    /// The agent is waiting for input (`agent_status` is `idle`,
    /// `done` or `blocked`, and herdr detected an agent).
    agent_waiting: bool,
}

/// Look up the running process's command line inside a
/// herdr pane via the socket API's `pane.process_info`
/// method. Returns `Some(cmdline)` where `cmdline` is the
/// human-readable foreground-process command line, or
/// `None` when the lookup fails (no socket, no foreground
/// process, malformed response).
///
/// Prefers `cmdline` (the full command line, e.g.
/// `nvim /Users/.../config.toml`) when present; falls back
/// to `argv0` (the first argument / executable name, e.g.
/// `zsh`, `pi`) — both are more informative than the
/// OS-level `name` (which would show `node` for a `pi`
/// invocation, hiding the user-visible program).
///
/// The lookup is best-effort: a failure doesn't break the
/// panes view — the caller falls back to the agent name
/// alone (the historical behavior).
#[cfg(feature = "herdr")]
pub fn herdr_pane_cmdline(pane_id: &str) -> Option<String> {
    let json = herdr_run_json(&["pane", "process-info", "--pane", pane_id])?;
    parse_herdr_process_info(json.get("result")?)
}

/// Pull the foreground command line out of a `pane.process_info`
/// `result` (same shape over the CLI and the socket API). See
/// [`herdr_pane_cmdline`] for the `cmdline` → `argv0` preference.
#[cfg(feature = "herdr")]
pub(crate) fn parse_herdr_process_info(result: &serde_json::Value) -> Option<String> {
    let processes = result
        .get("process_info")
        .and_then(|p| p.get("foreground_processes"))
        .and_then(|p| p.as_array())?;
    let first = processes.first()?;
    // Prefer `cmdline` (full
    // command line) when
    // present; fall back to
    // `argv0` (the executable
    // name) — both are more
    // user-visible than the
    // OS `name`.
    if let Some(cmd) = first.get("cmdline").and_then(|v| v.as_str())
        && !cmd.is_empty()
    {
        return Some(cmd.to_string());
    }
    first
        .get("argv0")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

/// Fallback resolver for the
/// "which pane is the TUI
/// itself?" question. The
/// primary path is the
/// `HERDR_PANE_ID` env var
/// (set by herdr in every
/// pane process). When the
/// TUI is launched as a
/// herdr popup, herdr may
/// NOT pass `HERDR_PANE_ID`
/// to the popup process
/// (this is the user's
/// reported case — the
/// debug log shows
/// `HERDR_PANE_ID=None`
/// when the TUI runs as a
/// popup). In that case
/// we ask herdr directly:
/// `herdr pane current`
/// returns the pane the
/// CALLING process is in,
/// which is the popup pane
/// itself when the TUI
/// runs as a popup, and the
/// user's shell pane when
/// the TUI runs from a
/// regular shell. Either
/// way, the returned id is
/// the one we want to
/// filter out of the
/// panes-mode snapshot so
/// the user never sees a
/// "switch to myself" row.
///
/// Returns `None` if:
/// - herdr is not on PATH
///   (the spawn fails), or
/// - `herdr pane current`
///   returns a non-pane-list
///   response (some
///   unrecognised shape), or
/// - the response is missing
///   the `result.pane.pane_id`
///   field.
///
/// This function does NOT
/// fall back to
/// `herdr pane list` +
/// `focused: true` heuristic
/// because the simpler
/// `pane current` query
/// works in BOTH the
/// shell and popup cases
/// without parsing the
/// full pane list. The
/// `focused: true` heuristic
/// is reserved as a
/// second-level fallback
/// (not currently
/// implemented — would be
/// needed if herdr ever
/// stops returning the
/// calling process's pane
/// in `pane current`).
#[cfg(feature = "herdr")]
pub fn herdr_current_pane_id() -> Option<String> {
    parse_herdr_current_pane(&herdr_run_json(&["pane", "current"])?)
}

/// Parse the
/// `herdr pane current`
/// response into the pane
/// id. Extracted from
/// `herdr_current_pane_id`
/// so the parser logic
/// is unit-testable
/// without spawning a
/// `herdr` subprocess
/// (which the test
/// suite can't do in
/// CI). The expected
/// response shape is:
///
/// ```json
/// {
///   "id": "cli:pane:current",
///   "result": {
///     "type": "pane_current",
///     "pane": {
///       "pane_id": "wN:pM",
///       ...
///     }
///   }
/// }
/// ```
///
/// Returns `None` for
/// any deviation: missing
/// `result`, missing
/// `pane`, missing
/// `pane_id`, non-string
/// `pane_id`, or empty
/// string. Empty-string
/// filtering matters
/// because herdr has been
/// observed to return
/// `{"pane_id": ""}` for
/// panes in transitional
/// states (e.g. during a
/// split), and we
/// definitely don't want
/// to fall back to the
/// empty-string "current
/// pane" — that would
/// filter out every row
/// from the snapshot.
#[cfg(feature = "herdr")]
fn parse_herdr_current_pane(json: &serde_json::Value) -> Option<String> {
    json.get("result")
        .and_then(|r| r.get("pane"))
        .and_then(|p| p.get("pane_id"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

#[cfg(not(feature = "herdr"))]
pub fn herdr_pane_cmdline(_pane_id: &str) -> Option<String> {
    None
}

/// Pure resolution logic behind [`herdr_socket_path`], taking the
/// four environment values it consults so it can be tested without
/// mutating the process environment (which would race with other
/// tests, several of which spawn real `herdr`/`tmux` subprocesses
/// that inherit this process's env).
///
/// Order follows herdr's documented socket resolution: an explicit
/// `HERDR_SOCKET_PATH` wins, then a named session's own socket, then
/// the default session socket under the herdr config dir. The config
/// dir honours `XDG_CONFIG_HOME` before `$HOME/.config`.
#[cfg(feature = "herdr")]
fn resolve_herdr_socket_path(
    socket_path: Option<&str>,
    session: Option<&str>,
    xdg_config_home: Option<&str>,
    home: Option<&str>,
) -> Option<std::path::PathBuf> {
    // Treat empty values as unset, so a stray `HERDR_SESSION=` can't
    // produce a nonsense path like `<cfg>/herdr/sessions//herdr.sock`.
    if let Some(p) = socket_path.filter(|v| !v.is_empty()) {
        return Some(std::path::PathBuf::from(p));
    }
    let config_home = if let Some(x) = xdg_config_home.filter(|v| !v.is_empty()) {
        std::path::PathBuf::from(x)
    } else {
        let h = home.filter(|v| !v.is_empty())?;
        std::path::PathBuf::from(h).join(".config")
    };
    let base = config_home.join("herdr");
    Some(match session.filter(|v| !v.is_empty()) {
        Some(name) => base.join("sessions").join(name).join("herdr.sock"),
        None => base.join("herdr.sock"),
    })
}

/// Resolve the herdr server's local socket path.
///
/// Herdr injects `HERDR_SOCKET_PATH` into every managed pane
/// process, and that is where a staged focus command runs — so in
/// the normal case this is a plain env lookup. The documented
/// resolution order (`herdr`'s socket-api docs) continues with
/// `HERDR_SESSION=<name>` for named sessions and then the default
/// socket under the herdr config dir, so both are mirrored here for
/// the case where the TUI is driven from outside a managed pane
/// (e.g. `smarthistory tui` launched from a keybinding or a plain
/// terminal).
///
/// The config dir honours `XDG_CONFIG_HOME`, falling back to
/// `$HOME/.config`, matching herdr's own default. The decision logic
/// lives in [`resolve_herdr_socket_path`].
#[cfg(feature = "herdr")]
pub fn herdr_socket_path() -> Option<std::path::PathBuf> {
    resolve_herdr_socket_path(
        std::env::var("HERDR_SOCKET_PATH").ok().as_deref(),
        std::env::var("HERDR_SESSION").ok().as_deref(),
        std::env::var("XDG_CONFIG_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    )
}

/// Send one request to the herdr socket API and return the decoded
/// JSON `result`.
///
/// This is a direct Unix-socket client rather than a shelled-out
/// `nc -U` pipeline for three reasons: `netcat-traditional` (the
/// default `nc` on many Linux distros) has no `-U` at all, `nc`
/// exits non-zero on its own read timeout even when the request
/// succeeded, and its stdout would otherwise leak the JSON reply
/// into the user's terminal. A native client gives an unambiguous
/// success signal and keeps the reply off stdout entirely.
///
/// Bounded by `HERDR_SOCKET_TIMEOUT_MS` (default 1500ms, matching
/// `herdr_pane_read`'s budget) so a stalled daemon can't block the
/// caller. Returns `None` on any failure — connect error, timeout,
/// or a malformed reply — and also on a well-formed error envelope
/// (`{"error": {...}}`), so callers only ever see a successful
/// `result`.
///
/// The socket path is supplied by the caller rather than resolved
/// here, so the transport can be exercised against a chosen path
/// without depending on the process environment (other tests spawn
/// real `herdr`/`tmux` subprocesses that would inherit a
/// temporarily-set `HERDR_SOCKET_PATH`).
#[cfg(feature = "herdr")]
fn herdr_socket_request_at(
    method: &str,
    params: serde_json::Value,
    path: &std::path::Path,
) -> Option<serde_json::Value> {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;

    let timeout_ms: u64 = std::env::var("HERDR_SOCKET_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1500);
    let timeout = std::time::Duration::from_millis(timeout_ms);

    let mut stream = UnixStream::connect(path).ok()?;
    stream.set_read_timeout(Some(timeout)).ok()?;
    stream.set_write_timeout(Some(timeout)).ok()?;
    // One request per connection, newline-terminated, per the
    // socket-API contract.
    let request = serde_json::json!({
        "id": "smarthistory",
        "method": method,
        "params": params,
    });
    let mut payload = serde_json::to_vec(&request).ok()?;
    payload.push(b'\n');
    stream.write_all(&payload).ok()?;
    stream.flush().ok()?;

    // One reply line, then we're done — no subscription here, so the
    // server closes (or we simply stop reading) after this.
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).ok()?;
    if line.trim().is_empty() {
        return None;
    }
    let reply: serde_json::Value = serde_json::from_str(&line).ok()?;
    if reply.get("error").is_some() {
        herdr_snapshot_debug_log(&format!(
            "herdr_socket_request {} -> error envelope: {}",
            method,
            line.trim()
        ));
        return None;
    }
    reply.get("result").cloned()
}

/// One socket-API request against an explicit socket path, for
/// callers outside this module (the shell server's background
/// monitor, `smarthistory last-session`). See
/// [`herdr_socket_request_at`].
#[cfg(feature = "herdr")]
pub(crate) fn herdr_request(
    method: &str,
    params: serde_json::Value,
    path: &std::path::Path,
) -> Option<serde_json::Value> {
    herdr_socket_request_at(method, params, path)
}

/// One herdr workspace as `workspace.list` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HerdrWorkspace {
    pub id: String,
    pub label: String,
    pub focused: bool,
}

/// Parse a `workspace.list` `result` (`{"workspaces": [...]}`).
pub fn parse_herdr_workspaces(result: &serde_json::Value) -> Vec<HerdrWorkspace> {
    result
        .get("workspaces")
        .and_then(|w| w.as_array())
        .map(|list| {
            list.iter()
                .filter_map(|ws| {
                    let id = ws.get("workspace_id")?.as_str()?.to_string();
                    if id.is_empty() {
                        return None;
                    }
                    Some(HerdrWorkspace {
                        label: ws.get("label").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                        focused: ws.get("focused").and_then(|v| v.as_bool()).unwrap_or(false),
                        id,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Focus a specific herdr pane by id via the socket API's
/// `pane.focus` method. Backs the `smarthistory herdr focus-pane`
/// subcommand, which is what `HerdrBackend::focus_pane` stages for
/// the `*` (panes) view.
///
/// Returns `Ok(())` once the server acknowledges the focus, or an
/// `Err` with a human-readable reason (no socket path, connect
/// failure, timeout, `pane_not_found`, …) for the caller to print.
#[cfg(feature = "herdr")]
pub fn herdr_focus_pane(pane_id: &str) -> Result<(), String> {
    herdr_focus_pane_at(pane_id, herdr_socket_path())
}

/// [`herdr_focus_pane`] with the socket path supplied explicitly, so
/// the validation and error paths can be tested without touching the
/// process environment (other tests spawn real `herdr`/`tmux`
/// subprocesses that would inherit a temporarily-set
/// `HERDR_SOCKET_PATH`).
#[cfg(feature = "herdr")]
fn herdr_focus_pane_at(pane_id: &str, path: Option<std::path::PathBuf>) -> Result<(), String> {
    if pane_id.is_empty() {
        return Err("no pane id given".to_string());
    }
    let path = path
        .ok_or_else(|| "could not resolve the herdr socket path (is herdr running?)".to_string())?;
    if !path.exists() {
        return Err(format!(
            "herdr socket {} does not exist (is herdr running?)",
            path.display()
        ));
    }
    let reply =
        herdr_socket_request_at("pane.focus", serde_json::json!({ "pane_id": pane_id }), &path)
            .ok_or_else(|| format!("herdr refused to focus pane {pane_id}"))?;
    // A `pane_info` reply is the documented success shape; verify the
    // server reports the pane we asked for as focused, so a
    // silently-ignored request can't look like success.
    let focused = reply
        .get("pane")
        .and_then(|p| p.get("focused"))
        .and_then(|f| f.as_bool())
        .unwrap_or(false);
    if focused {
        Ok(())
    } else {
        Err(format!("herdr did not report pane {pane_id} as focused"))
    }
}

#[cfg(not(feature = "herdr"))]
pub fn herdr_focus_pane(_pane_id: &str) -> Result<(), String> {
    Err("this build has no herdr support (rebuild without `--no-default-features`)".to_string())
}

/// Read the last `lines` visible lines of a herdr pane
/// (the agent / shell currently displayed in that pane).
/// Backed by `herdr pane read <pane_id> --lines N --ansi`.
/// Returns `None` on a non-herdr build, on spawn / IO
/// failure, on timeout, on `pane_not_found`, or on an
/// empty response. The `--source visible` default captures
/// the currently-visible viewport of the pane (the part
/// the user would see if they were looking at it), so the
/// output-preview pane in the TUI reflects the same
/// content the agent is showing.
///
/// The `--ansi` flag tells herdr to emit ANSI SGR
/// escape codes (`\x1b[38;2;R;G;Bm` for truecolor
/// foreground, `\x1b[48;2;R;G;Bm` for truecolor
/// background, plus the usual 8-color / 256-color /
/// modifier codes) for every span. The TUI's
/// `parse_ansi_line` (`src/tui/render.rs`) converts
/// these to ratatui `Span`s. Without `--ansi`, herdr
/// emits plain text and the preview loses its
/// syntax highlighting / status colors.
///
/// Note: `herdr pane read` returns *ANSI text on
/// stdout* on success and a JSON error envelope on
/// failure (with exit 0 in both cases), so we can't
/// rely on a non-zero exit code to detect errors.
/// We detect `pane_not_found` by looking for that
/// string in the captured output. Anything else, we
/// return as the captured text — the ANSI parser is
/// tolerant of malformed sequences.
///
/// Timeout is bounded by
/// `HERDR_PANE_READ_TIMEOUT_MS` (default 1500ms),
/// generous enough to cover a `herdr` IPC round-trip
/// but tight enough not to block the TUI's run loop
/// on a stalled daemon.
#[cfg(feature = "herdr")]
pub fn herdr_pane_read(pane_id: &str, lines: usize) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    if pane_id.is_empty() || lines == 0 {
        return None;
    }
    let timeout_ms: u64 = std::env::var("HERDR_PANE_READ_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1500);
    let mut child = match Command::new("herdr")
        .args([
            "pane",
            "read",
            pane_id,
            "--lines",
            &lines.to_string(),
            "--ansi",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return None,
    };
    let mut stdout = child.stdout.take()?;
    {
        use std::os::fd::AsRawFd;
        set_nonblocking(stdout.as_raw_fd());
    }
    let mut buf = Vec::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    loop {
        let mut chunk = [0u8; 4096];
        match stdout.read(&mut chunk) {
            // A closed pipe still delivers whatever the OS
            // buffered even after the child has exited — only
            // Ok(0) means the buffer is actually drained. Do NOT
            // break early on `child.try_wait()` here: `herdr`
            // subcommands routinely finish before we've read all
            // of a >4096-byte response, and breaking on "child
            // already exited" truncates the output.
            Ok(0) => break,
            Ok(n) => { buf.extend_from_slice(&chunk[..n]); continue; },
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(_) => break,
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let _ = child.wait();
    if buf.is_empty() {
        return None;
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    // Distinguish a `pane_not_found` error envelope
    // from real pane content. herdr returns the
    // error JSON on stdout (with exit 0), so we
    // have to inspect the text. The check matches
    // the JSON envelope structure
    // (`{"code":"pane_not_found",...}`) rather
    // than a bare substring — with `--ansi` enabled
    // the bare substring could appear inside a
    // real pane's content (a debug print, a test
    // fixture, a string literal in source code
    // being displayed), which would cause us to
    // mis-classify real content as an error and
    // return `None` (no preview available). The
    // JSON envelope check is robust because
    // real-world terminal content almost never
    // starts with `{"code":"pane_not_found"`.
    if text.contains("\"code\":\"pane_not_found\"") {
        return None;
    }
    Some(text)
}

#[cfg(not(feature = "herdr"))]
pub fn herdr_pane_read(_pane_id: &str, _lines: usize) -> Option<String> {
    None
}

#[cfg(feature = "herdr")]
fn parse_herdr_pane_list(json: &serde_json::Value) -> Vec<HerdrPaneRecord> {
    let mut out = Vec::new();
    let panes = match json
        .get("result")
        .and_then(|r| r.get("panes"))
        .and_then(|p| p.as_array())
    {
        Some(p) => p,
        None => {
            // The JSON we got
            // back isn't the
            // shape we
            // expected.
            // Surface this in
            // the debug log
            // because it's a
            // very common
            // source of
            // empty-list
            // symptoms (the
            // user upgrades
            // herdr and the
            // response shape
            // changes; the
            // TUI silently
            // shows an empty
            // list and the
            // user has no
            // idea why).
            let top_keys: Vec<&str> = json
                .as_object()
                .map(|m| m.keys().map(String::as_str).collect())
                .unwrap_or_default();
            let result_keys: Vec<&str> = json
                .get("result")
                .and_then(|r| r.as_object())
                .map(|m| m.keys().map(String::as_str).collect())
                .unwrap_or_default();
            herdr_snapshot_debug_log(&format!(
                "parse_herdr_pane_list: NO result.panes array; \
                 top-level keys = {:?}, result keys = {:?}",
                top_keys, result_keys
            ));
            return out;
        }
    };
    herdr_snapshot_debug_log(&format!(
        "parse_herdr_pane_list: {} panes in raw response (HERDR_PANE_ID={:?})",
        panes.len(),
        std::env::var("HERDR_PANE_ID").ok()
    ));
    for p in panes.iter() {
        let pane_id = p
            .get("pane_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let workspace_id = p
            .get("workspace_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let cwd = p
            .get("cwd")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        // Prefer
        // `foreground_cwd`
        // when herdr
        // reports it
        // (a pane's
        // foreground
        // process can
        // change cwd
        // inside the
        // session; the
        // initial
        // workspace cwd
        // is the wrong
        // value to match
        // against for
        // the T-marker).
        let effective_cwd = p
            .get("foreground_cwd")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&cwd)
            .to_string();
        let agent = p
            .get("agent")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let agent_waiting = !agent.is_empty()
            && agent_state_is_waiting(
                p.get("agent_status").and_then(|v| v.as_str()).unwrap_or(""),
            );
        // The tab id (`wA:t1`) —
        // used by the herdr
        // `focus_pane` method
        // to stage a
        // tab-level focus
        // command so the user
        // lands in the right
        // tab inside the
        // workspace.
        let tab_id = p
            .get("tab_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if pane_id.is_empty() {
            herdr_snapshot_debug_log(&format!(
                "parse_herdr_pane_list: dropping raw entry (no pane_id); \
                 workspace_id={:?} cwd={:?}",
                workspace_id, cwd
            ));
            continue;
        }
        if effective_cwd.is_empty() {
            // The popup pane itself
            // is the most common
            // offender (no shell,
            // no cwd). Log it so
            // the user can see
            // which pane is being
            // dropped and why —
            // this is the exact
            // "TUI as herdr popup
            // shows empty list"
            // symptom.
            herdr_snapshot_debug_log(&format!(
                "parse_herdr_pane_list: dropping pane_id={:?} workspace_id={:?} \
                 (no cwd/foreground_cwd; likely the TUI popup itself)",
                pane_id, workspace_id
            ));
            continue;
        }
        out.push(HerdrPaneRecord {
            pane_id,
            workspace_id,
            tab_id,
            cwd: effective_cwd,
            agent,
            agent_waiting,
            focused: p.get("focused").and_then(|v| v.as_bool()).unwrap_or(false),
        });
    }
    out
}

/// Parse the `herdr workspace
/// list` JSON into a
/// `(workspace_id → label)`
/// map. The label is what
/// herdr itself calls the
/// workspace (e.g.
/// `smarthistory`, `dir:
/// Downloads`, `~`);
/// surfacing it to the
/// user as the workspace
/// header row's primary
/// text matches the user's
/// mental model and the
/// herdr UI more closely
/// than the bare id (`wB`)
/// would.
///
/// The expected JSON shape:
///   { "result": { "type":
///   "workspace_list",
///   "workspaces": [ {
///   "workspace_id": "wB",
///   "label": "smarthistory",
///   ... } ] } }
/// Missing `label` falls
/// back to the bare id
/// (and the TUI's warning
/// "workspace-label
/// unavailable" path).
/// Empty `workspace_id`s
/// are skipped (the TUI
/// can't dispatch a focus
/// to an empty-id
/// workspace anyway).
#[cfg(feature = "herdr")]
fn parse_workspace_labels(json: &serde_json::Value) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let workspaces = match json
        .get("result")
        .and_then(|r| r.get("workspaces"))
        .and_then(|w| w.as_array())
    {
        Some(w) => w,
        None => return out,
    };
    for ws in workspaces {
        let id = ws
            .get("workspace_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            continue;
        }
        let label = ws
            .get("label")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| id.clone());
        out.insert(id, label);
    }
    out
}

/// The current pane's own workspace label, if running inside a
/// herdr pane — i.e. `$HERDR_PANE_ID` (format `<workspace_id>:<pane_id>`)
/// is set. Used by `smarthistory pane-exec` to find which
/// `session.<id>`/`host.<id>` config entry (if any) this workspace
/// was created from, by display name, the same way `stage_pane_selection`
/// matches an *existing* workspace when the user reselects it from
/// the `*` panes view.
#[cfg(feature = "herdr")]
pub(crate) fn herdr_current_workspace_label() -> Option<String> {
    let pane_id = std::env::var("HERDR_PANE_ID").ok()?;
    let workspace_id = pane_id.split(':').next()?.to_string();
    let json = herdr_run_json(&["workspace", "list"])?;
    parse_workspace_labels(&json).remove(&workspace_id)
}

#[cfg(feature = "herdr")]
impl MultiplexerBackend for HerdrBackend {
    fn snapshot(&self) -> Vec<ActiveContext> {
        // The directory
        // T-marker snapshot
        // is built from
        // `herdr pane list`,
        // not `herdr
        // workspace list`:
        // workspaces don't
        // carry a cwd (only
        // panes do), so
        // `workspace list`
        // can't tell us
        // "which directory
        // is currently
        // active in this
        // workspace".
        // `pane list`
        // returns every
        // pane across every
        // workspace with
        // its `cwd` (or
        // `foreground_cwd`
        // when the
        // foreground
        // process has
        // changed it via
        // `cd`).
        //
        // Each row becomes
        // an `ActiveContext`
        // so the existing
        // `directory_tmux_pane_id`
        // lookup (which
        // canonicalises
        // both sides via
        // `normalize_for_compare`
        // and matches) just
        // works: the user
        // picks directory D,
        // the TUI looks for
        // a row whose `path`
        // matches D (after
        // homemap expansion
        // and
        // canonicalisation),
        // and if found the
        // staging branches
        // to "focus the
        // existing
        // workspace" rather
        // than "create a new
        // one". The
        // `pane_id` here is
        // the
        // workspace-scoped
        // pane id
        // (`wA:p1`);
        // `focus_command`
        // below strips the
        // `:pN` suffix and
        // passes just `wA`
        // to `herdr
        // workspace focus`.
        let json = match herdr_run_json(&["pane", "list"]) {
            Some(j) => j,
            None => return Vec::new(),
        };
        // Fetch the workspace
        // list too so we can
        // resolve workspace
        // ids to their
        // human-readable labels
        // (e.g. `wB` →
        // `smarthistory`).
        // Used by the `# hosts`
        // matcher on herdr:
        // when herdr doesn't
        // expose a pane's
        // foreground command
        // (it doesn't today),
        // we fall back to
        // matching the
        // workspace's `label`
        // against the host's
        // display name.
        // Best-effort: when
        // the workspace list
        // call fails we leave
        // `workspace_label`
        // empty and the
        // matcher degrades to
        // "no match".
        let workspace_labels: std::collections::HashMap<String, String> =
            match herdr_run_json(&["workspace", "list"]) {
                Some(ws_json) => parse_workspace_labels(&ws_json),
                None => std::collections::HashMap::new(),
            };
        parse_herdr_pane_list(&json)
            .into_iter()
            .map(|r| {
                let label = workspace_labels
                    .get(&r.workspace_id)
                    .cloned()
                    .unwrap_or_default();
                ActiveContext {
                    pane_id: r.pane_id,
                    window_id: r.workspace_id,
                    path: r.cwd,
                    // herdr's `pane list`
                    // JSON doesn't
                    // expose the
                    // foreground
                    // command (only
                    // the `agent`
                    // name). Leave
                    // empty so the
                    // tmux matcher
                    // (which keys on
                    // `current_command`)
                    // is skipped.
                    current_command: String::new(),
                    workspace_label: label,
                }
            })
            .collect()
    }

    fn kind(&self) -> Option<MultiplexerKind> {
        Some(MultiplexerKind::Herdr)
    }

    fn snapshot_current_panes(&self, current_pane: &str) -> Vec<CurrentPaneInfo> {
        // Every herdr pane across every workspace (not just the
        // current workspace's siblings), with the caller's own pane
        // dropped and its workspace's panes marked `is_last` — see
        // `panes_for_caller`.
        panes_for_caller(MultiplexerKind::Herdr, self.snapshot_all_panes(), current_pane)
    }

    fn snapshot_all_panes(&self) -> Vec<CurrentPaneInfo> {
        // `herdr pane list` carries the panes; `herdr workspace list`
        // resolves workspace ids (`wB`) to their human-readable
        // `label` for the row badge. A failed workspace lookup just
        // falls back to the id.
        let json = match herdr_run_json(&["pane", "list"]) {
            Some(j) => j,
            None => return Vec::new(),
        };
        let workspace_labels: std::collections::HashMap<String, String> =
            match herdr_run_json(&["workspace", "list"]) {
                Some(ws_json) => parse_workspace_labels(&ws_json),
                None => std::collections::HashMap::new(),
            };
        let parsed = parse_herdr_pane_list(&json);
        herdr_snapshot_debug_log(&format!(
            "snapshot_all_panes: parsed {} panes, {} workspace labels",
            parsed.len(),
            workspace_labels.len()
        ));
        parsed
            .into_iter()
            .map(|r| {
                let label = workspace_labels
                    .get(&r.workspace_id)
                    .cloned()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| r.workspace_id.clone());
                CurrentPaneInfo {
                    pane_id: r.pane_id,
                    window_id: r.workspace_id,
                    tab_id: r.tab_id,
                    session_label: label,
                    path: r.cwd,
                    current_command: r.agent,
                    // Caller-relative for herdr; set by
                    // `panes_for_caller`.
                    is_last: false,
                    agent_waiting: r.agent_waiting,
                    active: r.focused,
                }
            })
            .collect()
    }

    fn focus_command(&self, pane_id: &str) -> Option<String> {
        if pane_id.is_empty() {
            return None;
        }
        // `herdr workspace focus`
        // accepts a
        // workspace id
        // (`wA`, `1`, …),
        // not a pane id
        // (`wA:p1`). Our
        // snapshot rows
        // carry the
        // workspace-scoped
        // pane id
        // (`wA:p1`) because
        // that's what herdr
        // reports, so we
        // strip the `:pN`
        // suffix here.
        // Workspace ids are
        // the
        // colon-prefix-free
        // leftmost
        // component: split
        // on `:` and take
        // the first piece.
        let workspace_id = pane_id.split(':').next().unwrap_or(pane_id);
        if workspace_id.is_empty() {
            return None;
        }
        Some(format!(
            "herdr workspace focus {} 2>/dev/null",
            crate::util::shell_quote(workspace_id)
        ))
    }

    fn focus_session(&self, session_label: &str) -> Option<String> {
        if session_label.is_empty() {
            return None;
        }
        // For herdr the
        // "session" is the
        // workspace — the
        // `session_label` IS
        // the workspace id
        // (`wA`) because that's
        // what we set in
        // `parse_herdr_pane_list`.
        // The staging command
        // is the same as the
        // directories-mode
        // focus_command (just
        // `herdr workspace focus <id>`).
        Some(format!(
            "herdr workspace focus {} 2>/dev/null",
            crate::util::shell_quote(session_label)
        ))
    }

    fn focus_pane(&self, pane_id: &str, _tab_id: &str) -> Option<String> {
        // Focus the EXACT pane the user selected via the socket
        // API's `pane.focus` method — the only mechanism herdr 0.9.x
        // exposes for "go to this specific pane id".
        //
        // The previous implementation staged `herdr pane zoom
        // <pane_id>` followed by `pane zoom <pane_id> --off`: a
        // zoom toggle used as a focus primitive, on the theory that
        // the toggle moves focus and the second call undoes the
        // zoom. That is unreliable, because `pane.zoom` reports
        // `reason: "single_pane"` and does NOT move focus when the
        // target pane is the only pane in its tab — a very common
        // layout — so the user ends up still sitting in the pane
        // they started from. It also cannot distinguish two panes
        // that share a tab at all, and it leaves the target tab
        // zoomed if the second call fails. There is no CLI
        // equivalent: `herdr pane focus` is *neighbour* focus
        // (`--direction` is required), `tab focus` is tab-scoped and
        // restores whichever pane was last focused in that tab, and
        // `agent focus` only accepts agent-target rows.
        //
        // `tab_id` was already unused by the zoom version and stays
        // unused here (`pane.focus` resolves the workspace and tab
        // from the pane id itself), but it remains a parameter so
        // the trait contract stays uniform across backends.
        if pane_id.is_empty() {
            return None;
        }
        // Routed through smarthistory's own binary so the socket
        // call (and its timeout/error handling) lives in one place
        // instead of being re-implemented in shell. `smarthistory
        // herdr focus-pane` is a small, purpose-built subcommand:
        // staging a raw `nc -U` pipeline here would break on
        // netcat-traditional (no `-U`) and would leak the JSON
        // reply onto the user's terminal.
        Some(format!(
            "smarthistory herdr focus-pane {}",
            crate::util::shell_quote(pane_id)
        ))
    }

    fn create_command(&self, dir: &Path, label: &str) -> Option<String> {
        let path = crate::util::expand_home_to_absolute(
            &dir.to_string_lossy(),
            &[std::env::var("HOME").unwrap_or_default()],
        )
        .into_owned();
        let quoted_path = crate::util::shell_quote(&path);
        // `herdr workspace create
        // --cwd DIR --label NAME
        // --focus` — the
        // documented way to
        // open a fresh workspace
        // rooted at a
        // directory.
        //
        // `--focus` is
        // **explicit**, not
        // relying on herdr's
        // default: the user's
        // intent in
        // smarthistory's
        // directories mode is
        // "I picked a row,
        // take me there", so
        // the workspace must
        // be auto-activated
        // after creation. If
        // herdr ever changes
        // its default to
        // `--no-focus`, the
        // staging command
        // would silently
        // break (the new
        // workspace would be
        // created but the
        // user would stay in
        // their current
        // context). Forcing
        // the flag makes the
        // contract
        // independent of
        // herdr's defaults.
        // `--no-focus` is
        // what the user
        // would use to *not*
        // auto-activate;
        // smarthistory has
        // no such mode today.
        //
        // Unlike tmux,
        // herdr labels
        // aren't unique ids
        // (the id is
        // positional), so
        // duplicate-label
        // collisions don't
        // surface as
        // errors.
        Some(format!(
            "herdr workspace create --cwd {} --label {} --focus 2>/dev/null",
            quoted_path,
            crate::util::shell_quote(label)
        ))
    }

    fn list_sessions(&self) -> Option<Vec<MuxSession>> {
        let workspaces = herdr_run_json(&["workspace", "list"])?;
        let panes = herdr_run_json(&["pane", "list"])?;
        let panes = parse_herdr_pane_list(&panes);
        Some(
            parse_workspace_labels(&workspaces)
                .into_iter()
                .map(|(id, name)| {
                    let roots = panes
                        .iter()
                        .filter(|p| p.workspace_id == id)
                        .map(|p| p.cwd.clone())
                        .collect();
                    MuxSession { id, name, roots }
                })
                .collect(),
        )
    }

    fn send_in_pane_command(&self, pane_id: &str, body: &str) -> Option<String> {
        if pane_id.is_empty() {
            return None;
        }
        Some(format!(
            "herdr pane send-text {} {} 2>/dev/null",
            pane_id,
            crate::util::shell_quote(body)
        ))
    }

    fn read_pane(&self, pane_id: &str, lines: usize) -> Option<String> {
        // Delegate to the free function. Wrapped here so the
        // TUI only depends on the `MultiplexerBackend` trait,
        // not the `herdr` feature flag (the trait method
        // works on any backend; only the herdr impl returns
        // content).
        herdr_pane_read(pane_id, lines)
    }

    fn name(&self) -> &'static str {
        "herdr"
    }
}

// --- tests -------------------------------------------------------

#[cfg(test)]
mod tests;
