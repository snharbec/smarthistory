#![allow(clippy::doc_lazy_continuation)]
#![allow(clippy::enum_variant_names)]
#![allow(clippy::empty_line_after_doc_comments)]
#![allow(clippy::too_many_arguments)]
#![allow(clippy::ptr_arg)]
use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::CrosstermBackend, widgets::ListState};
use rusqlite::{Connection, params};
use std::time::Duration;

pub mod actions;
pub mod bindings;
pub mod mode;
pub mod render;
pub mod state;
pub mod labeled;

pub mod stats;

pub mod theme;

use crate::Config;
use crate::QueryPrefixes;
use crate::jira::JiraClient;
use crate::llm::LlmClient;
use crate::util::{format_diff, format_time};
use regex::Regex;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

pub use bindings::{
    ALL_ACTIONS, Action, KeyBindings, KeySpec, action_for_key, format_key_spec, format_key_specs,
};
use bindings::{is_cancel_key, scopes_conflict, write_key_binding_to_config};
pub use state::{
    AddEntryDialog, AddEntryKind, ExitFilter, HistoryRow, HostDef, KeyBindingsEditor,
    MatchAlgorithm, Mode, PanesFilter, PickMode, SortOrder, TmuxWindowInfo, exit_code,
};
pub use theme::{BuiltinTheme, SelectedTheme, ThemePicker, install_palette};

/// Persistent state of the last TUI session. Stored in
/// `~/.cache/smarthistory/session` and reloaded on the next TUI
/// invocation so that the user's mode, query, and duplicate-filter
/// preferences carry over.
#[derive(Debug, Default, Clone)]
pub(crate) struct TuiSession {
    /// Last used search mode (e.g. "SESS", "DIR", "GLOBAL").
    mode: Option<String>,
    /// Last entered search query.
    query: Option<String>,
    /// Last duplicate-filter state. `None` means "no preference" and
    /// falls back to the config-file default.
    duplicate_filter: Option<bool>,
    /// Last exit-code filter, persisted as the lowercase
    /// `ExitFilter::as_str()` ("all", "ok", "err"). `None` means
    /// "no preference" and falls back to `ExitFilter::default()`
    /// (i.e. `All`, no filter).
    exit_filter: Option<String>,
    /// Last sort order, persisted as the lowercase
    /// `SortOrder::as_str()` ("age", "frequency"). `None` means
    /// "no preference" and falls back to `SortOrder::default()`
    /// (i.e. `Age`, the historical timestamp-DESC sort). Values
    /// that don't parse as a `SortOrder` are silently dropped
    /// when loading so a hand-edited session file can't wedge
    /// the TUI on startup.
    sort_order: Option<String>,
    /// Last match algorithm, persisted as the lowercase
    /// `MatchAlgorithm::as_str()` ("substring", "fuzzy", "regex").
    /// Toggled in the TUI with `C-f` (`Action::ToggleSearchMode`
    /// / `CycleMatchAlgorithm`). `None` means "no preference" and
    /// falls back to `MatchAlgorithm::default()` (i.e. `Substring`,
    /// the historical plain-text behavior). Values that don't parse
    /// as a `MatchAlgorithm` are silently dropped when loading so a
    /// hand-edited session file can't wedge the TUI on startup.
    match_algorithm: Option<String>,
    /// Last selected theme slug (e.g. `"dracula"`, `"tokyo-night"`,
    /// or `"none"` for the manual-config palette). Persisted across
    /// TUI invocations so the user always lands back on their
    /// preferred colors.
    theme: Option<String>,
    /// Active directory-source
    /// filter for the
    /// `#`-mode list
    /// (`all` / `tmux` /
    /// `config`). `None`
    /// means "no preference"
    /// and falls back to
    /// `DirectorySource::All`.
    /// Values that don't
    /// parse as a
    /// `DirectorySource`
    /// are silently dropped
    /// when loading so a
    /// hand-edited session
    /// file can't wedge the
    /// TUI on startup.
    directory_source: Option<String>,
    /// Which detail panes were
    /// visible at the end of
    /// the last session
    /// (`both` / `details` /
    /// `output`). `None`
    /// means "no preference"
    /// and falls back to
    /// `PaneVisibility::Both`.
    /// Unrecognised values
    /// are silently dropped.
    pane_visibility: Option<String>,
    /// The details/output-preview row
    /// height (in lines) active at the
    /// end of the last session. `None`
    /// means "no preference" and falls
    /// back to `PaneHeight::default()`
    /// (8 lines).
    pane_height: Option<String>,
    /// Last detail-pane placement, persisted as the lowercase
    /// `PaneLayout::as_str()` (`bottom` / `right`). `None` means "no
    /// preference" and falls back to `panes.layout=` (then
    /// `PaneLayout::default()`). Unrecognised values are silently
    /// dropped on load.
    pane_layout: Option<String>,
    /// Last right-column width (percent), persisted as a plain
    /// integer string. `None` means "no preference" and falls back to
    /// `PaneWidth::default()` (40). Values outside `PaneWidth`'s
    /// `MIN..=MAX` range are clamped on load.
    pane_width: Option<String>,
    /// The active color scheme (`"light"` /
    /// `"dark"`) at the end of the last
    /// session, toggled via
    /// `Action::ToggleColorScheme`. `None`
    /// means "no preference" and falls back
    /// to `ColorScheme::default()` (`Dark`).
    scheme: Option<String>,

    /// Per-pane `last_touched` timestamps
    /// (Unix epoch seconds), keyed by
    /// `pane_id` (e.g. `"wB:p1"` for herdr,
    /// `"%5"` for tmux). Populated on every
    /// `stage_pane_selection` and consumed
    /// by `refresh_session_panes_impl` to
    /// sort the panes-mode tree:
    ///
    /// 1. Within each workspace group, panes
    ///    are sorted by `last_touched DESC`
    ///    so the most-recently-focused pane
    ///    is on top.
    /// 2. Workspace groups are sorted by the
    ///    MAX `last_touched` of their panes
    ///    DESC, so the most-recently-used
    ///    workspace floats to the top.
    ///
    /// Panes that have never been touched
    /// (or are no longer present in the
    /// current snapshot) sort last, in
    /// first-seen order — i.e. the
    /// legacy `is_last` bubble is
    /// replaced by a persistent
    /// cross-launch ordering. The map is
    /// pruned to only contain the panes
    /// in the current snapshot on save, so
    /// deleted panes don't accumulate
    /// forever in the session file.
    pane_last_touched: std::collections::HashMap<String, i64>,
    /// The command palette's most-recently-used action order at the
    /// end of the last session (`App::command_menu_recent`),
    /// most-recent-first — each entry is an `Action::config_key()`
    /// string rather than a serialized `Action` so the session file
    /// survives an `Action` variant being renamed/reordered across
    /// versions (see `action_from_config_key`). Empty means "no
    /// history yet", same as an unset `Option` field elsewhere in
    /// this struct.
    command_menu_recent: Vec<String>,
}

/// Flags the user passed to `smarthistory tui <flags>...` on
/// this invocation. The TUI honors them for the current
/// launch but does NOT persist the corresponding session
/// fields, so a one-off CLI invocation (e.g. `smarthistory
/// tui --prefix '*'` from a herdr keybinding) doesn't
/// leak into the user's next plain `smarthistory tui`
/// launch.
///
/// Each flag is `true` when the user supplied the
/// corresponding CLI option (or env var override) and
/// `false` otherwise. The mapping is:
///
/// - `mode`         ↔ `--mode <SCOPE>`, `$SMARTHISTORY_TUI_MODE`,
///   `$SMARTHISTORY_MODE`, `initialmode=...` in the
///   config file. When `true`, the session's
///   `mode=` line is NOT written on exit (so the
///   next plain launch falls back to the
///   config-file default rather than the
///   scope the user picked on the CLI).
/// - `query`        ↔ `--prefix <char>` or a positional
///   `--query <text>`. When `true`, the session's
///   `query=` line is NOT written — the user
///   explicitly asked for a specific starting
///   query this launch and shouldn't force it
///   on the next launch.
/// - `pane_visibility` ↔ `--pane <LAYOUT>`. When `true`, the
///   session's `panevisibility=` line is NOT
///   written for the same reason.
/// - `panes_filter` ↔ `--panes-filter <FILTER>`. Currently
///   not persisted in the session file at all
///   (the field is reset to its default on every
///   launch), so this flag is informational —
///   it's tracked for symmetry / future-proofing
///   and so the TUI's documentation accurately
///   lists all four flags as "one-off".
///
/// Fields NOT covered by this struct (`theme`, `sort_order`,
/// `exit_filter`, `duplicate_filter`, `directory_source`,
/// `pane_height`) are always persisted on exit because the
/// corresponding state isn't reachable from any CLI flag —
/// the user can only change those by interacting with the
/// TUI, and the persisted state is the natural place to
/// remember those interactions across sessions.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct CliOverrides {
    pub(crate) mode: bool,
    pub(crate) query: bool,
    pub(crate) pane_visibility: bool,
    // Tracked for symmetry / future-proofing and so the
    // TUI's documentation accurately lists all four flags
    // as "one-off". `panes_filter` isn't currently
    // persisted in the session file (the field resets to
    // its default on every launch), so the runtime has
    // nothing to gate on — the field is just a record of
    // "the user passed `--panes-filter` this launch".
    #[allow(dead_code)]
    pub(crate) panes_filter: bool,
    /// `--pane-height <HEIGHT>` was passed (one of
    /// `default` / `medium` / `tall`). The resulting
    /// height is applied for this launch but NOT
    /// persisted to the session file (so a one-off
    /// `smarthistory tui --pane-height tall` doesn't
    /// change the user's default pane height on the next
    /// plain `smarthistory tui` launch).
    pub(crate) pane_height: bool,
}

/// All theme choices available in the TUI. The first entry, `None`,
/// represents the "no theme" mode where the manually-configured
/// `tuicolor.*` settings from `~/.config/smarthistory/config` are
/// used. Every other entry corresponds to a built-in theme —
/// see `BuiltinTheme` for the full list (upstream `ratatui-themes`
/// plus a small set of hand-curated themes shipped with this
// crate).
// (The enum itself lives in `theme::SelectedTheme`.)

impl TuiSession {
    fn path() -> Option<PathBuf> {
        let home = std::env::var("HOME").ok()?;
        Some(
            PathBuf::from(home)
                .join(".local")
                .join("cache")
                .join("smarthistory")
                .join("session"),
        )
    }

    /// Load the persisted session from disk, if available. Missing
    /// files or unparseable contents yield a default (empty) session
    /// rather than an error so the TUI can always start.
    fn load() -> Self {
        let Some(path) = Self::path() else {
            return Self::default();
        };
        Self::load_from(&path)
    }

    /// Public-for-crate variant of `load()`. Used by
    /// `App::toggle_color_scheme` to re-read the
    /// persisted `theme=` line from the session file
    /// when the user swaps the active color scheme
    /// mid-session. The session file is normally
    /// read once at startup; this lets the toggle
    /// action honour any in-session theme change
    /// (e.g. the user picked a different theme from
    /// the picker earlier in the same launch and
    /// the picker wrote the slug to the session
    /// file — we want the toggle to pick up the
    /// most recent value, not the startup value).
    pub(crate) fn load_or_default() -> Self {
        Self::load()
    }

    /// The persisted `colorscheme=` from the last TUI session,
    /// parsed to a `ColorScheme` — `None` when the session file is
    /// missing, has no `colorscheme=` line, or the value doesn't
    /// parse (same "no preference" cases `scheme` itself models).
    /// Used by `smarthistory config get palette` (the CLI's
    /// otherwise-static palette resolution) so a caller outside the
    /// TUI process — e.g. the zsh dropdown's `dropdown.highlight`
    /// `bat --theme` choice — reflects the scheme the user actually
    /// last had active, not a hardcoded default.
    pub(crate) fn persisted_scheme() -> Option<crate::tui::theme::ColorScheme> {
        Self::load()
            .scheme
            .as_deref()
            .and_then(crate::tui::theme::ColorScheme::parse)
    }

    /// Load a session from an explicit path. Used by the
    /// test suite with a temp file (the real `load()`
    /// uses the user's `~/.cache/smarthistory/session`
    /// path, which would be racy under the parallel
    /// test runner). Returns the default session if the
    /// file is missing or unparseable.
    fn load_from(path: &std::path::Path) -> Self {
        let Ok(contents) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let mut s = Self::default();
        for raw_line in contents.lines() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let (key, value) = match line.split_once('=') {
                Some((k, v)) => (k.trim(), v.trim()),
                None => continue,
            };
            match key {
                "mode" => s.mode = Some(value.to_string()),
                "query" => s.query = Some(value.to_string()),
                "duplicatefilter" => s.duplicate_filter = Some(crate::util::parse_bool(value, true)),
                // Accept the lowercase canonical form ("all"/"ok"/"err")
                // and any alias `ExitFilter::parse` recognises.
                // Garbled values are silently dropped so a hand-edited
                // session file can't wedge the TUI on startup.
                "exitfilter" => {
                    if ExitFilter::parse(value).is_some() {
                        s.exit_filter = Some(value.to_string());
                    }
                }
                // Same pattern as the exit filter: only
                // accept values that `SortOrder::parse`
                // recognises. The set of aliases is short
                // (age/frequency, plus `time`/`newest`
                // and `freq`/`count`/`occurrences` for
                // hand-edited session files).
                "sortorder" => {
                    if SortOrder::parse(value).is_some() {
                        s.sort_order = Some(value.to_string());
                    }
                }
                // Same pattern as the sort order: only accept
                // values that `MatchAlgorithm::parse` recognises
                // (substring/fuzzy/regex, plus a few friendly
                // aliases). Garbled values are silently dropped so
                // a hand-edited session file can't wedge the TUI on
                // startup.
                "matchalgorithm" => {
                    if MatchAlgorithm::parse(value).is_some() {
                        s.match_algorithm = Some(value.to_string());
                    }
                }
                "theme" => s.theme = Some(value.to_string()),
                "directorysource"
                    // Same pattern
                    // as the other
                    // session fields:
                    // only accept
                    // values that
                    // `DirectorySource::parse`
                    // recognises
                    // (lowercase
                    // `all` / `tmux` /
                    // `config`,
                    // plus
                    // `cfg` and
                    // `sessiondirs`
                    // as friendly
                    // aliases for
                    // `config`).
                    if crate::tui::state::DirectorySource::parse(
                        value,
                    )
                    .is_some()
                    => {
                        s.directory_source =
                            Some(value.to_string());
                    }
                "panevisibility"
                    // Same pattern
                    // as the other
                    // session fields:
                    // only accept
                    // values that
                    // `PaneVisibility::parse`
                    // recognises
                    // (lowercase
                    // `both` /
                    // `details` /
                    // `output`).
                    if crate::tui::state::PaneVisibility::parse(
                        value,
                    )
                    .is_some()
                    => {
                        s.pane_visibility =
                            Some(value.to_string());
                    }
                "paneheight"
                    // Same pattern as
                    // `pane_visibility`: only
                    // accept values that
                    // `PaneHeight::parse`
                    // recognises (a plain
                    // non-negative integer
                    // line count).
                    if crate::tui::state::PaneHeight::parse(
                        value,
                    )
                    .is_some()
                    => {
                        s.pane_height =
                            Some(value.to_string());
                    }
                // Same pattern as the other session fields: only
                // accept values that `PaneLayout::parse` recognises
                // (lowercase `bottom` / `right`, plus `below` / `down`
                // / `side` aliases).
                "panelayout"
                    if crate::tui::state::PaneLayout::parse(
                        value,
                    )
                    .is_some()
                    => {
                        s.pane_layout =
                            Some(value.to_string());
                    }
                // Same pattern as `paneheight`: only accept a plain
                // integer that `PaneWidth::parse` recognises (it
                // clamps out-of-range values into `MIN..=MAX`).
                "panewidth"
                    if crate::tui::state::PaneWidth::parse(
                        value,
                    )
                    .is_some()
                    => {
                        s.pane_width =
                            Some(value.to_string());
                    }
                // Same pattern as the other session
                // fields: only accept values that
                // `ColorScheme::parse` recognises
                // (`"light"` / `"dark"`,
                // case-insensitive).
                "colorscheme"
                    if crate::tui::theme::ColorScheme::parse(value).is_some() =>
                {
                    s.scheme = Some(value.to_string());
                }
                // Per-pane `last_touched` map.
                // Lines look like
                //   `pane-last-touched.wB:p1=1736200000`
                // (herdr) or
                //   `pane-last-touched.%5=1736200050`
                // (tmux). The pane id is
                // everything after the literal
                // `pane-last-touched.` prefix
                // and is preserved verbatim
                // (including any `:` / `%`
                // characters) so the map
                // key set is identical on
                // save and load. The
                // timestamp is parsed as a
                // `i64`; values that don't
                // parse are silently dropped
                // (a hand-edited session file
                // with a typo just gets a
                // missing entry, not a
                // startup crash). Empty
                // pane ids (a stray
                // `pane-last-touched.=...`
                // line) are also dropped.
                k if k.starts_with("pane-last-touched.") => {
                    let pane_id = &k["pane-last-touched.".len()..];
                    if pane_id.is_empty() {
                        continue;
                    }
                    if let Ok(ts) = value.parse::<i64>() {
                        s.pane_last_touched
                            .insert(pane_id.to_string(), ts);
                    }
                }
                // One line per remembered action, in
                // most-recent-first order — repeated key, appended in
                // file order (which is always the order `save_to`
                // wrote them in). Values that don't resolve to a
                // known action are still kept here (as plain
                // strings); `action_from_config_key` filters them out
                // when the App seeds its own state from this list, so
                // a stale/hand-edited entry never wedges startup.
                "commandmenurecent" if !value.is_empty() => {
                    s.command_menu_recent.push(value.to_string());
                }
                _ => {}
            }
        }
        s
    }

    /// Persist the current session to disk. Best-effort: any I/O
    /// error is logged to stderr but does not propagate, since the
    /// TUI is exiting anyway.
    fn save(&self) {
        let Some(path) = Self::path() else { return };
        if let Err(e) = self.save_to(&path) {
            eprintln!("warning: failed to persist TUI session: {}", e);
        }
    }

    /// Persist the current session to an explicit path. Used
    /// by the test suite with a temp file. Returns the I/O
    /// error directly so the test can assert on it (the
    /// caller-facing `save()` swallows errors and writes a
    /// stderr warning, since the TUI is exiting anyway and
    /// there's no useful recovery action).
    fn save_to(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = String::new();
        if let Some(ref m) = self.mode {
            out.push_str(&format!("mode={}\n", m));
        }
        if let Some(ref q) = self.query {
            out.push_str(&format!("query={}\n", q));
        }
        if let Some(d) = self.duplicate_filter {
            out.push_str(&format!(
                "duplicatefilter={}\n",
                if d { "on" } else { "off" }
            ));
        }
        if let Some(ref f) = self.exit_filter {
            out.push_str(&format!("exitfilter={}\n", f));
        }
        if let Some(ref so) = self.sort_order {
            out.push_str(&format!("sortorder={}\n", so));
        }
        if let Some(ref ma) = self.match_algorithm {
            out.push_str(&format!("matchalgorithm={}\n", ma));
        }
        if let Some(ref t) = self.theme {
            out.push_str(&format!("theme={}\n", t));
        }
        if let Some(ref ds) = self.directory_source {
            out.push_str(&format!("directorysource={}\n", ds));
        }
        if let Some(ref pv) = self.pane_visibility {
            out.push_str(&format!("panevisibility={}\n", pv));
        }
        if let Some(ref ph) = self.pane_height {
            out.push_str(&format!("paneheight={}\n", ph));
        }
        if let Some(ref pl) = self.pane_layout {
            out.push_str(&format!("panelayout={}\n", pl));
        }
        if let Some(ref pw) = self.pane_width {
            out.push_str(&format!("panewidth={}\n", pw));
        }
        if let Some(ref sc) = self.scheme {
            out.push_str(&format!("colorscheme={}\n", sc));
        }
        // Per-pane `last_touched` map. Emitted
        // as one line per pane:
        //   pane-last-touched.wB:p1=1736200000
        //   pane-last-touched.%5=1736200050
        // The `pane-last-touched.` prefix is
        // namespaced so a hand-edited session
        // file can never collide with a
        // future top-level key. Parsing uses
        // the prefix-stripping pattern below.
        // We sort the keys for deterministic
        // output (handy for diffs in the
        // session file).
        let mut keys: Vec<&String> = self.pane_last_touched.keys().collect();
        keys.sort();
        for pane_id in keys {
            if let Some(ts) = self.pane_last_touched.get(pane_id) {
                out.push_str(&format!(
                    "pane-last-touched.{}={}\n",
                    pane_id, ts
                ));
            }
        }
        // Command palette most-recently-used order, one line per
        // entry, most-recent-first (the order they're already stored
        // in — `load_from`'s parser rebuilds the same order by
        // appending in file order, so writing top-to-bottom here is
        // what makes the round-trip work).
        for config_key in &self.command_menu_recent {
            out.push_str(&format!("commandmenurecent={}\n", config_key));
        }
        std::fs::write(path, out)
    }
}

/// The key `App.marked_ids` uses to identify a row — see the
/// `marked_ids` field doc comment on `App` for why this is a
/// pair rather than just `HistoryRow::id` (synthetic ids, e.g.
/// todo line numbers, collide across different underlying
/// sources within the same prefix mode; `comment` disambiguates).
fn mark_key(row: &HistoryRow) -> (i64, String) {
    (row.id, row.comment.clone())
}

/// True if every character of `pattern` appears in `text` in
/// order (a "subsequence" match), case-insensitive. This is the
/// same shape as `fzf` and similar fuzzy finders: the user types
/// a few letters and the result list narrows to rows whose
/// command or comment contains those letters in sequence.
///
/// We don't implement the full fzf scoring (camelCase bonuses,
/// consecutive-run bonuses, etc.) because shell history lines
/// are short and the simple subsequence test is fast and good
/// enough to feel responsive on lists of a few thousand rows.
fn fuzzy_match(pattern: &str, text: &str) -> bool {
    if pattern.is_empty() {
        return true;
    }
    let pattern_lower = pattern.to_ascii_lowercase();
    let text_lower = text.to_ascii_lowercase();
    let mut pat_chars = pattern_lower.chars();
    let mut current = pat_chars.next();
    for c in text_lower.chars() {
        if Some(c) == current {
            current = pat_chars.next();
            if current.is_none() {
                return true;
            }
        }
    }
    false
}

/// Date-filter aliases recognised inside the
/// notes-search query mode (`@today`, `@week`,
/// `@month`, `@year`).
///
/// Each variant stores a cutoff timestamp
/// computed at construction time: notes whose
/// effective `updated` timestamp is below the
/// cutoff are excluded. The cutoff is "now minus
/// the window size" (e.g. 24h for `@today`, 7d
/// for `@week`). Storing the cutoff as a
/// timestamp rather than a duration keeps the
/// per-row comparison a single integer
/// comparison.
///
/// The enum is `Copy` so it can be returned by
/// value from `parse_notes_query` and stored on
/// `App` without an `Option` for the
/// default-case bookkeeping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotesDateFilter {
    /// No date filter; show all notes (default).
    All,
    /// Notes updated today (within the last 24h).
    Today,
    /// Notes updated within the last 7 days.
    Week,
    /// Notes updated within the last 30 days.
    Month,
    /// Notes updated within the last 365 days.
    Year,
}

impl NotesDateFilter {
    /// Cutoff timestamp below which notes are
    /// excluded. `None` for `All` (no filter).
    /// `now` is the current epoch seconds; in
    /// tests we pass a fixed value to make the
    /// math deterministic.
    fn cutoff(self, now: i64) -> Option<i64> {
        match self {
            NotesDateFilter::All => None,
            NotesDateFilter::Today => Some(now - 24 * 60 * 60),
            NotesDateFilter::Week => Some(now - 7 * 24 * 60 * 60),
            NotesDateFilter::Month => Some(now - 30 * 24 * 60 * 60),
            NotesDateFilter::Year => Some(now - 365 * 24 * 60 * 60),
        }
    }

    /// Stable lowercase identifier used by the
    /// parser to recognise aliases in the
    /// query string.
    #[allow(dead_code)]
    fn as_str(self) -> &'static str {
        match self {
            NotesDateFilter::All => "",
            NotesDateFilter::Today => "today",
            NotesDateFilter::Week => "week",
            NotesDateFilter::Month => "month",
            NotesDateFilter::Year => "year",
        }
    }

    /// True if the filter applies a date window.
    /// `All` is the no-op case; the rest are
    /// filters.
    #[allow(dead_code)]
    fn is_active(self) -> bool {
        !matches!(self, NotesDateFilter::All)
    }
}


/// Decide what text `yank_to_clipboard` should copy.
///
/// Priority:
/// 1. The captured-output overlay, if open. This is "the output
///    of this command" — the user is looking at the output and
///    yanking it is the natural action. Mode-agnostic: even in
///    segments mode, if the user has the full preview open they
///    want what they're looking at, not the filename.
/// 2. In segments (`:`) or similar (`"`) mode, the row's breadcrumb
///    (`row.comment` — filename + ancestor headers' text, see
///    `crate::tui::mode::segments`'s module doc comment) rather
///    than the matched segment's own text (`row.command`, which
///    can be a whole header-bounded section joined onto one line,
///    plus a `[score]` prefix in similar mode). The breadcrumb
///    identifies WHERE the match is (which file, which section) —
///    more useful on the clipboard, e.g. to paste into another
///    command, than a long flattened section of note content.
/// 3. Every other mode: the command of the currently-selected
///    history row. This is "the current document" — the command
///    line itself, in the same sense as a text editor's "current
///    buffer".
/// 4. `None` — nothing to yank.
///
/// Kept as a free function (not a method) so the decision logic
/// is testable without standing up a full `App` and a SQLite
/// database. The caller in `App::yank_to_clipboard` just passes
/// `&self`.
fn pick_text_to_yank(app: &App) -> Option<String> {
    if let Some(view) = &app.output_view
        && !view.text.is_empty()
    {
        return Some(view.text.clone());
    }
    app.selected_row().map(|r| {
        if app.is_segments_query() || app.is_similar_query() {
            r.comment.clone()
        } else {
            r.command.clone()
        }
    })
}

/// Truncate a string for use in a status-bar message, with a
/// trailing ellipsis when it doesn't fit. The status bar is one
/// line tall and a long shell command can be 200+ characters;
/// the user already has the full text in their history list,
/// so the status only needs a useful hint.
fn truncate_for_status(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let keep = max.saturating_sub(1);
    let mut out: String = s.chars().take(keep).collect();
    out.push('…');
    out
}

/// Convert a character index to the corresponding byte index in
/// `s`. Used by the query-field cursor logic, which tracks
/// positions in *characters* (so multi-byte UTF-8 input like
/// `é` or `→` is counted as one cursor step, not two) but
/// `String::insert` / `String::remove` operate on bytes.
///
/// The `char_idx` is clamped to the actual number of chars in
/// `s` so callers that compute a stale cursor position (e.g.
/// the user pressed Left from the very beginning) get a
/// well-defined "insert at end" or "delete at end" instead
/// of a panic. We always return a valid `String::char_indices`
/// offset, which the standard library accepts as a `usize`
/// byte index.
/// Path of today's daily note, computed with the exact same formula
/// `note_search_core::commands::create_note::create_note` uses
/// internally: `notes_dir/daily/<year>/<month-abbrev>/<date>.md`
/// (e.g. `notes_dir/daily/2026/Aug/2026-08-01.md`). Used by
/// `App::note_create_submit_and_edit` to know which file to open
/// without shelling out to `note_search` first — see that method's
/// doc comment for why duplicating just the path formula (not the
/// file I/O) is the deliberate choice here. Also used by
/// `smarthistory create-note --edit` for the same reason.
pub(crate) fn daily_note_path(notes_dir: &std::path::Path) -> PathBuf {
    let now = chrono::Local::now();
    notes_dir
        .join("daily")
        .join(now.format("%Y").to_string())
        .join(now.format("%b").to_string())
        .join(format!("{}.md", now.format("%Y-%m-%d")))
}

fn char_to_byte_index(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(byte_idx, _)| byte_idx)
        .unwrap_or_else(|| s.len())
}

/// Given a char-index cursor into possibly-multi-line `text`,
/// return its `(line, column)` — both 0-based, `column` counted in
/// characters from the start of that line. Used by the create-note
/// dialog's `Up`/`Down` handling (`App::note_create_move_up`/`_down`)
/// to move the cursor a line at a time through the multi-line
/// Content field the same way a normal text editor does, rather
/// than the char-index-only movement `Left`/`Right` use.
fn line_col_from_cursor(text: &str, cursor: usize) -> (usize, usize) {
    let mut line = 0;
    let mut col = 0;
    for (i, c) in text.chars().enumerate() {
        if i == cursor {
            break;
        }
        if c == '\n' {
            line += 1;
            col = 0;
        } else {
            col += 1;
        }
    }
    (line, col)
}

/// Inverse of [`line_col_from_cursor`]: the char-index cursor for a
/// given `(line, column)` in `text`. Both are clamped — `line` to
/// the last line, `column` to that line's actual length — so moving
/// from a long line to a shorter one lands at end-of-line rather
/// than out of bounds, matching normal text-editor up/down behavior.
fn cursor_from_line_col(text: &str, line: usize, column: usize) -> usize {
    let lines: Vec<&str> = text.split('\n').collect();
    let target_line = line.min(lines.len().saturating_sub(1));
    let mut cursor = 0;
    for l in &lines[..target_line] {
        cursor += l.chars().count() + 1; // +1 for the '\n' consumed between lines
    }
    cursor + column.min(lines[target_line].chars().count())
}

/// Walk left from `cursor` (a character index in
/// `s`) and return the new cursor position after
/// deleting one "word" backward in the
/// readline/bash/zsh sense:
///
/// 1. **Trailing whitespace first**: skip any
///    run of whitespace (`is_whitespace()` —
///    covers spaces, tabs, Unicode whitespace)
///    immediately to the left of `cursor`.
/// 2. **Then the preceding word**: skip the run
///    of non-whitespace characters immediately
///    to the left of where step 1 stopped.
/// 3. **Stop at 0**: never go past the start of
///    the buffer.
///
/// The function is pure: it returns the *new*
/// cursor position (a character index) without
/// mutating `s`. The caller is responsible for
/// actually deleting the slice `s[new_cursor..cursor]`
/// (using `String::replace_range` with the
/// corresponding byte indices) and updating the
/// cursor. Keeping the two steps separate lets
/// the caller do the deletion atomically with a
/// single `replace_range` rather than N
/// individual `String::remove` calls (each of
/// which has to recompute the byte index from a
/// character index).
///
/// Examples (cursor → return):
/// - `s = ""`, cursor = 0 → 0
/// - `s = "abc"`, cursor = 3 → 0 (whole word)
/// - `s = "abc"`, cursor = 2 → 0 (rest of word)
/// - `s = "abc def"`, cursor = 7 → 4 (the `def`)
/// - `s = "abc def"`, cursor = 4 → 0 (the `abc`,
///   even though there are no leading spaces —
///   `def` is the word immediately before the
///   cursor)
/// - `s = "abc   def"`, cursor = 7 → 0 (eat the
/// Walk left from `cursor` (a character index in
/// `s`) and return the new cursor position after
/// deleting one "word" backward, in a
/// readline/bash/zsh-inspired semantic:
///
/// 1. **Trailing whitespace run**: skip any run
///    of whitespace (`is_whitespace()`) chars
///    immediately to the left of `cursor`.
/// 2. **Preceding non-whitespace run**: skip
///    the run of non-whitespace chars
///    immediately to the left of where step 1
///    stopped. We only walk one run — the
///    function never reaches further back to
///    consume additional whitespace runs.
/// 3. **Stop at 0**: never go past the start of
///    the buffer.
///
/// Both steps are skipped automatically when
/// there's nothing to skip (an empty step 1
/// when the char immediately to the left of the
/// cursor is non-whitespace; an empty step 2
/// when step 1 walked all the way back to
/// position 0).
///
/// The function is pure: it returns the *new*
/// cursor position (a character index) without
/// mutating `s`. The caller is responsible for
/// actually deleting the slice
/// `s[new_cursor..cursor]` (using
/// `String::replace_range` with the corresponding
/// byte indices from `char_to_byte_index`).
///
/// Examples (`s`, cursor → return, with the
/// implied query state shown for clarity):
///
/// - `("abc", 3) → 0` — eat the whole word.
/// - `("abc def", 7) → 4` — eat `def`, leaving
///   `abc ` with cursor right after the
///   remaining space (position 4).
/// - `("abc def", 4) → 0` — the char
///   immediately to the left of cursor is a
///   space, so step 1 eats the space and step 2
///   eats `abc`. The result is `def` with
///   cursor at 0.
/// - `("git status", 10) → 4` — eat `status`,
///   leaving `git `.
/// - `("abc   ", 6) → 0` — only whitespace
///   was eaten; step 2 walks back through `abc`
///   (which has nothing before it on the left
///   except the start of the buffer).
/// - `("  abc", 5) → 3` — eat `abc`, leaving
///   the two leading spaces intact.
/// - `("git status  ", 12) → 4` — step 1 eats
///   the 2 trailing spaces (positions 10..12),
///   step 2 eats `status` (positions 4..10).
///   The space at position 3 (between `git`
///   and `status`) is NOT eaten — step 1 only
///   walks back from the cursor, not forward
///   through the already-deleted range.
/// - `("", 0) → 0` — empty buffer, no-op.
///
/// Note: this is *similar to* but not identical
/// to readline/bash's `unix-word-rubout`.
/// Standard `unix-word-rubout` may eat one
/// additional whitespace char (the one
/// immediately preceding the word it ate).
/// Our algorithm eats the trailing whitespace
/// run first, then the preceding word. The
/// difference is minor (one character at the
/// word boundary) and the chosen semantic
/// matches what `backward-kill-word` does in
/// zsh's `wordstyle` shell.
fn delete_word_backward_at_cursor(s: &str, cursor: usize) -> usize {
    let chars: Vec<char> = s.chars().take(cursor).collect();
    let mut idx = chars.len();
    // Step 1: skip a trailing whitespace run.
    // Whitespace is defined by
    // `char::is_whitespace`, which covers the
    // standard ASCII whitespace plus the Unicode
    // whitespace category (so `　` / `\t` /
    // non-breaking space are all treated as word
    // boundaries, matching `unicode-word-boundary`
    // rules that readline uses by default on
    // modern systems).
    while idx > 0 && chars[idx - 1].is_whitespace() {
        idx -= 1;
    }
    // Step 2: skip the preceding non-whitespace
    // run. We only walk one run — that's the
    // difference between `unix-word-rubout`
    // (this function) and a hypothetical
    // "eat all non-whitespace" function that
    // would walk the whole prefix.
    while idx > 0 && !chars[idx - 1].is_whitespace() {
        idx -= 1;
    }
    idx
}

/// Convenience wrapper for the comment-edit
/// buffer, which has no cursor concept — operate
/// on the logical end of the string. Equivalent
/// to "what would `delete_word_backward_at_cursor`
/// return if the cursor were at the end?".
fn delete_word_backward_in_string(s: &mut String) {
    let cursor = s.chars().count();
    let new_cursor = delete_word_backward_at_cursor(s, cursor);
    let start_byte = char_to_byte_index(s, new_cursor);
    let end_byte = char_to_byte_index(s, cursor);
    s.replace_range(start_byte..end_byte, "");
}

/// Tokenize a command line into shell-quote-aware tokens.
///
/// Returns one entry per whitespace-separated word, with
/// surrounding ASCII single or double quotes stripped (so
/// `"my file.txt"` becomes the single token `my file.txt`).
/// Backslash escapes are honoured inside double quotes per the
/// POSIX rules; backslash is literal inside single quotes.
///
/// This is a deliberately small tokenizer. It handles the
/// shapes we care about for filename detection (a path passed
/// as a bare token, a path passed as a single quoted argument)
/// and ignores everything else. It does not parse redirections
/// or subshells.
fn tokenize_command(cmd: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut had_content = false;
    let mut chars = cmd.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' if !in_double => {
                in_single = !in_single;
                had_content = true;
            }
            '"' if !in_single => {
                in_double = !in_double;
                had_content = true;
            }
            '\\' if !in_single => {
                // Inside double quotes only certain chars are
                // escapable per POSIX; outside quotes the
                // backslash is also literal. We just take the
                // next character verbatim either way.
                if let Some(&next) = chars.peek() {
                    current.push(next);
                    chars.next();
                    had_content = true;
                }
            }
            c if c.is_whitespace() && !in_single && !in_double => {
                if had_content {
                    tokens.push(std::mem::take(&mut current));
                    had_content = false;
                }
            }
            _ => {
                current.push(c);
                had_content = true;
            }
        }
    }
    if had_content {
        tokens.push(current);
    }
    tokens
}

/// True when `token` contains a shell metacharacter that
/// disqualifies it from being treated as a literal filename.
/// The list is intentionally conservative: any token that
/// contains one of these is a glob, a redirect, a subshell, a
/// variable reference, or similar — not a literal file path.
fn has_shell_metachar(token: &str) -> bool {
    const META: &[char] = &[
        '*', '?', '[', ']', '{', '}', ';', '|', '&', '<', '>', '(', ')', '`', '$', '=', '\'', '"',
        '\\', '!', '#',
    ];
    token.chars().any(|c| META.contains(&c))
}

/// Score a token for "how path-like" it is. Higher scores are
/// better. The score is composed of bonuses for path-shaped
/// features (leading slash, tilde, directory separator) and
/// penalties for obviously non-file shapes (flags, lone `.` or
/// `..`).
///
/// Returns a negative score for tokens that should never be
/// picked, so the caller can use `> 0` as a sanity filter.
fn score_filename_token(token: &str) -> i32 {
    if token.is_empty() {
        return -100;
    }
    if token == "." || token == ".." {
        // The literal current/parent directory entries are not
        // files to edit. `cd ..` and `cd .` would otherwise pick
        // these, which is nonsense.
        return -10;
    }
    if token.starts_with('-') {
        // Looks like a flag (`-rf`, `--all`, etc.). Even
        // `--file=foo` is more usefully interpreted as a flag
        // than a path.
        return -5;
    }
    let mut score = 0;
    if token.starts_with('/')
        || token.starts_with("~/")
        || token == "~"
        || token.starts_with("./")
        || token == "."
        || token.starts_with("../")
        || token == ".."
    {
        // Absolute, home-relative, or current/parent relative
        // paths are the most reliable indicators that this
        // token is a file the user wants to edit.
        score += 10;
    }
    if token.contains('/') {
        // Anything with a directory separator in it is
        // `dir/...` shaped and almost certainly a path.
        score += 5;
    }
    if let Some(slash) = token.rfind('/') {
        let tail = &token[slash + 1..];
        if tail.contains('.') {
            // `foo.txt`, `.bashrc`, `Makefile.in` all qualify.
            // The dot in the directory part (`/home/user/.config`)
            // doesn't count, which is what we want.
            score += 3;
        }
    } else if token.contains('.') {
        // No directory separator but a dot — probably a
        // filename like `README.md` invoked from cwd. Worth
        // a small bonus.
        score += 2;
    }
    score
}

/// Pick the most filename-shaped token in `cmd`.
///
/// See `Action::EditFileReference` for the rationale. Returns
/// `None` when no row, no command, or no path-like token. Kept
/// as a free function so it can be unit-tested in isolation.
fn find_filename_in_command(cmd: &str) -> Option<String> {
    let mut best: Option<(i32, String)> = None;
    for token in tokenize_command(cmd) {
        if has_shell_metachar(&token) {
            continue;
        }
        let score = score_filename_token(&token);
        if score <= 0 {
            continue;
        }
        if best.as_ref().is_none_or(|(s, _)| score > *s) {
            best = Some((score, token));
        }
    }
    best.map(|(_, t)| t)
}

/// Copy `text` to the system clipboard via `arboard`.
///
/// `arboard::Clipboard::new()` opens a connection to the platform
/// clipboard daemon (X11, Wayland, macOS pasteboard, Windows
/// clipboard, …). On headless systems or when no clipboard
/// daemon is running, the call returns an error. We surface that
/// to the user as a status-bar message rather than a panic, so a
/// broken clipboard never crashes the TUI.
///
/// The clipboard handle is created fresh on every yank rather
/// than being held for the TUI's lifetime. arboard's connection
/// model is "open → write → close" and some platforms (notably
/// X11) require the connection to be released promptly so other
/// applications can read the clipboard contents. Re-opening per
/// yank is also cheap (a single syscall on every platform).
fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let mut cb = arboard::Clipboard::new().map_err(|e| format!("clipboard unavailable: {}", e))?;
    cb.set_text(text.to_string())
        .map_err(|e| format!("write failed: {}", e))?;
    Ok(())
}

/// A high-level action that the TUI can take in response to a key
/// press. Action names appear in the user-facing config file as
// `key.<action>=<key-spec>`, e.g. `key.help=C-h`.
// (The enum itself lives in `bindings::Action`.)

pub(crate) struct App {
    conn: Connection,
    mode: Mode,
    duplicate_filter: bool,
    /// Active exit-code filter. Defaults to `ExitFilter::All`.
    /// Cycled with `Action::CycleExitFilter` (default key `Ctrl-J`).
    exit_filter: ExitFilter,
    /// Active sort order for the merged history list.
    /// Defaults to `SortOrder::Age` (timestamp DESC, the
    /// historical behaviour). Cycled with
    /// `Action::CycleSortOrder` (default key `F4`). In
    /// `Age` mode the rows are ordered newest-first; in
    /// `Frequency` mode they're ordered by command
    /// occurrence count (DESC) with timestamp DESC as
    /// a tie-breaker. See `SortOrder` for the full
    /// contract.
    sort_order: SortOrder,
    query: String,
    rows: Vec<HistoryRow>,
    list_state: ListState,
    selection: Option<String>,
    list_area: ratatui::layout::Rect,
    detail_area: ratatui::layout::Rect,
    pick_mode: Option<PickMode>,
    cancelled: bool,
    /// When `Some`, we are editing the comment of a history row.
    /// The `String` is the live edit buffer.
    comment_edit: Option<String>,
    /// When `Some`, we are viewing the captured output of a history
    /// row in a full-screen overlay.
    output_view: Option<OutputView>,
    /// When `Some`, the LLM-driven "describe"
    /// overlay is open. The contained struct holds
    /// the command that was described and the LLM's
    /// response (a short prose description). The
    /// overlay is full-screen with a single scroll
    /// offset, similar to the captured-output
    /// overlay but driven by a different source.
    describe_view: Option<DescribeView>,
    /// When `Some`, the LLM-driven "correct this
    /// command" modal overlay is open. The user is
    /// reviewing a candidate corrected command;
    /// pressing `Enter` stages it (and writes it
    /// to the history table with the original as
    /// the comment), pressing `Esc` cancels.
    correct_view: Option<CorrectView>,
    /// When `Some`, the general question overlay is open.
    /// The user asked a question (prefixed with `?`) and
    /// the LLM's answer is displayed here.
    question_view: Option<QuestionView>,
    /// When `Some`, the help overlay is open. The contained `scroll`
    /// tracks how far down the user has scrolled.
    help_view: Option<HelpView>,
    /// When `Some`, the prefix query-syntax help overlay
    /// ([`Action::PrefixHelp`]) is open.
    prefix_help_view: Option<PrefixHelpView>,
    /// When `Some`, the command-palette overlay is open.
    command_menu: Option<CommandMenu>,
    /// Actions previously run FROM the command palette (via Enter, not
    /// any other keybinding), most-recent-first, deduplicated —
    /// determines the palette's default row order on the next open
    /// (`CommandMenu::new`). Session-only, not persisted to disk.
    command_menu_recent: Vec<Action>,
    /// When `Some`, the prefix-picker overlay is open. The
    /// picker is the `Action::PickPrefix` counterpart
    /// to the command palette: a centred list of every
    /// configured prefix mode that the user can
    /// navigate with Up/Down and commit with Enter.
    /// Closing on `Cancel` (`Esc` / `Ctrl-C`) leaves
    /// the query unchanged. The picker pre-selects
    /// the row matching the current query's leading
    /// char (or the "no prefix" row for a bare
    /// text query), so Enter with no navigation
    /// is a no-op.
    prefix_picker: Option<PrefixPicker>,
    /// CodeGraph callers/callees overlay picker. Opened by the
    /// `CodegraphRelations` action (`C-r` by default) from a
    /// `&` / `$` (codegraph-backed) row. `None` when closed.
    codegraph_relations_picker: Option<CodeGraphRelationsPicker>,
    /// When `Some`, the theme-picker overlay is open. Navigating
    /// the list applies the selected theme live; `Enter` commits,
    /// `Esc` reverts to the original.
    theme_picker: Option<ThemePicker>,
    /// When `Some`, the key-bindings editor overlay is open. See
    /// `KeyBindingsEditor`'s own doc comment for its browse/capture/
    /// conflict-prompt sub-states.
    key_bindings_editor: Option<KeyBindingsEditor>,
    /// When `Some`, the tab-completion
    /// menu is open. Shown when the
    /// user presses `Tab` and the
    /// completion has multiple
    /// matches (ambiguous prefix).
    /// The user can navigate the
    /// candidates with `Up`/`Down`
    /// (or `Ctrl-N`/`Ctrl-P`) and
    /// apply the selected one with
    /// `Enter`. `Esc` / `Cancel`
    /// closes the menu without
    /// changing the query. The menu
    /// remembers the original
    /// prefix range so applying a
    /// candidate replaces exactly
    /// the word the user typed (not
    /// the whole query).
    completion_menu: Option<CompletionMenu>,
    /// When `Some`, we are prompting for deletion confirmation.
    confirm_delete: Option<ConfirmMode>,
    /// When `Some`, we are prompting to send a signal to a process
    /// (`%` mode, opened by `App::stage_process_signal_prompt`). A
    /// parallel field to `confirm_delete` rather than a `ConfirmMode`
    /// variant: the signal dialog needs a 4th key outcome (Tab/
    /// Shift-Tab cycles the signal without confirming or cancelling)
    /// that doesn't fit `ConfirmMode`'s clean y/n/cancel shape shared
    /// by 4 semantically-identical delete variants. Precedent for a
    /// dedicated field already exists in `zoxide_save_prompt`, which
    /// similarly isn't folded into `ConfirmMode`.
    confirm_signal: Option<SignalConfirm>,
    /// Cached set of all history rows that have a comment, used to
    /// populate the optional labeled entries pane.
    labeled_rows: Vec<HistoryRow>,
    /// List state for the labeled entries pane (separate from
    /// `list_state` so the two views can remember their own selection).
    labeled_list_state: ListState,
    /// Cached merged view (`rows` + filtered `labeled_rows`,
    /// sorted by timestamp). The cursor in `list_state` is an
    /// index into this list. Caching avoids rebuilding the merged
    /// list on every render and on every action that needs to
    /// look up the selected row.
    ///
    /// This is the source of truth for `selected_row()`. A row
    /// that's in `labeled_rows` but excluded from `self.rows`
    /// (e.g. by a session/directory filter) lives in this list
    /// but not in `self.rows`; the old `selected_row()` read
    /// from `self.rows` alone and silently returned `None` for
    /// such rows, which is the bug the cache fixes.
    merged_rows: Vec<HistoryRow>,
    /// The set of rows the user has marked via `Action::ToggleMark`,
    /// keyed by `(HistoryRow::id, HistoryRow::comment)`. Consulted
    /// by `render_row` (draws a checkbox marker), `smart_action_targets`
    /// (the general "act on marks, else the selection" helper used by
    /// `Action::SmartOpen`), and `Action::BulkDeleteMarked`.
    ///
    /// **Why the pair, not just `id`**: `HistoryRow::id` is only
    /// globally unique for real history-table rows. Synthetic ids
    /// used by other prefix modes are NOT unique across different
    /// underlying sources within the SAME mode — todo rows in
    /// particular encode `id = -(line_number)`, so two todos at the
    /// same line number in two different `.md` files collide on a
    /// bare `id`. `comment` holds the todo's source filename (or,
    /// for JIRA rows, the issue summary), which disambiguates in
    /// practice. This was found the hard way: a test that marked one
    /// todo and expected exactly one mark ended up matching two,
    /// because both files happened to have an open todo on the same
    /// line. Real history rows aren't affected (their `id` alone is
    /// already unique; `comment` is just redundant belt-and-braces
    /// there).
    ///
    /// This does NOT fully solve cross-mode collisions (see
    /// `marked_mode_kind` below) — it only fixes the WITHIN-mode
    /// case. Marks are therefore still a "within the current prefix
    /// mode" concept, not a global one.
    marked_ids: std::collections::HashSet<(i64, String)>,
    /// The prefix mode (`ModeKind`) that was active the last time
    /// `refresh()` ran. `refresh()` clears `marked_ids` whenever
    /// this changes (i.e. the user switched from, say, `!` todo
    /// mode to `-` JIRA mode) — synthetic `HistoryRow::id` values
    /// are only meaningfully unique within one mode's row source,
    /// so carrying marks across a mode switch risks acting on the
    /// wrong row. Marks DO survive plain query-text edits within
    /// the same mode (e.g. narrowing a filter), since real
    /// history-table ids stay stable and useful across that.
    marked_mode_kind: Option<crate::tui::mode::ModeKind>,
    /// Per-mode "last used" generation, bumped by `touch_mode_recency`
    /// every time `refresh()` sees the active mode change (mirroring
    /// `marked_mode_kind`'s own change-detection, not per-keystroke).
    /// A monotonic counter rather than a wall-clock timestamp — only
    /// relative order matters, and this sidesteps `Instant`
    /// comparisons/serialization entirely. Read by
    /// `cycle_recent_prefix_modes` (`Action::CycleRecentPrefixes`,
    /// `F12`) to sort candidate modes most-recently-used first; a
    /// mode absent from this map (never used this session) sorts as
    /// if its generation were `0`, i.e. least recent.
    mode_use_generation: std::collections::HashMap<crate::tui::mode::ModeKind, u64>,
    /// The next value `touch_mode_recency` will hand out.
    mode_use_counter: u64,
    /// Set for the duration of `cycle_recent_prefix_modes`'s own
    /// `apply_prefix` call. `apply_prefix` calls `self.refresh()`
    /// internally, which would otherwise re-trigger the same
    /// mode-change detection that bumps `mode_use_generation` —
    /// meaning every cycle step would immediately promote the mode
    /// it just landed ON to "most recent," collapsing the whole
    /// feature into a toggle between the two most-recent modes.
    /// Cycling is browsing, not "using" each mode it passes through;
    /// only a real switch (typing a fresh prefix, `PickPrefix`,
    /// `CycleNavPrefix`) should count.
    suppress_mode_recency_touch: bool,
    /// True when the initial query was loaded from the persisted
    /// session file (so the user is editing a previously-saved query
    /// rather than typing fresh text). The first character typed
    /// replaces the prefilled value instead of appending to it.
    query_prefilled: bool,
    /// True once the user has touched the query buffer (typed,
    /// deleted, or cleared). After this point, additional input
    /// appends normally — even if the buffer is later emptied.
    query_touched: bool,
    /// Byte offset in `self.query` where the next character is
    /// inserted and the previous character is deleted. The
    /// input field draws the terminal cursor at this position
    /// (see `draw_input` in `render.rs`).
    ///
    /// For non-LLM query modes (plain, regex, fuzzy) the cursor
    /// sits at the end of the buffer — the user can only append
    /// or backspace, never move within the field. This matches
    /// the long-standing behaviour of those modes and avoids
    /// the visual noise of a cursor when the user isn't editing.
    ///
    /// For LLM queries (`=...`) the cursor is editable: pressing
    /// `Left` / `Right` (the keys normally bound to
    /// `EditStart` / `EditEnd`) move it within the buffer so
    /// the user can reword the description before pressing
    /// `Enter` to regenerate. The cursor is initialized to
    /// `self.query.len()` whenever the query enters LLM mode
    /// (or whenever a new LLM query is pre-filled) so typing
    /// appends naturally; Left/Right can then move it.
    query_cursor: usize,
    /// Compiled regex when the query starts with `/`. `None` when
    /// the query is plain text, the query is empty, or the regex
    /// failed to compile (in which case we silently fall back to
    /// the plain-text path so the user can keep editing).
    query_regex: Option<Regex>,
    /// The active match algorithm, toggled by
    /// `Action::CycleMatchAlgorithm` (default
    /// key `C-f`). Applies to ALL prefix modes
    /// (history, directories, panes, notes,
    /// todos, files, output) — wherever
    /// `query_matches_text` is consulted.
    /// JIRA (`-` mode) is exempt because it
    /// parses its own JQL syntax.
    ///
    /// Defaults to `Substring` (the
    /// historical plain-text behavior). The
    /// cycle is Substring → Fuzzy → Regex
    /// → Substring.
    match_algorithm: MatchAlgorithm,
    /// Which detail panes are visible. Cycled
    /// between BOTH → Details → Output
    /// Preview → Hidden → BOTH with `F10`
    /// (configurable). `Hidden` reclaims the
    /// whole detail-row height for the list.
    pane_visibility: crate::tui::state::PaneVisibility,
    /// The active details/output-preview row height,
    /// in terminal lines (default 8, floor of 1).
    /// Adjusted one line at a time by
    /// `Action::IncreasePaneHeight` /
    /// `Action::DecreasePaneHeight` and persisted in
    /// the session file. Only used by the `Bottom`
    /// layout; `Right` uses a fixed 50/50 column
    /// split instead.
    pane_height: crate::tui::state::PaneHeight,
    /// Where the detail panes dock: `Bottom` (below the
    /// list, the historical layout) or `Right` (list
    /// left, Details-over-Output column on the right).
    /// Toggled with `Action::TogglePaneLayout`, seeded
    /// from `panes.layout=` / the session file.
    pane_layout: crate::tui::state::PaneLayout,
    /// Width (percent of terminal width) of the right-hand
    /// Details/Output column in the `Right` layout. Nudged by
    /// `Action::IncreasePaneHeight` / `Action::DecreasePaneHeight`
    /// when the layout is `Right` (they resize the bottom row's
    /// height in `Bottom`), and persisted in the session file.
    pane_width: crate::tui::state::PaneWidth,
    /// The currently-selected TUI palette. Defaults to
    /// `SelectedTheme::None`, which means the manually-configured
    /// colors from `tuicolor.*` are used.
    theme: SelectedTheme,
    /// The active color scheme (light / dark). Stored on
    /// the App so the theme picker and status bar can
    /// show the active scheme and so the picker's commit
    /// hook knows which `theme.<scheme>=` slot to write
    /// to. Loaded at startup from the session file's
    /// `colorscheme=` line (defaulting to `Dark` if
    /// unset), and updated in-memory by
    /// `Action::ToggleColorScheme`; the new value is
    /// persisted back to the session file on exit.
    detected_scheme: crate::tui::theme::ColorScheme,
    /// Active key bindings, resolved from the user's config file.
    /// Defaults match the original hard-coded Ctrl-* shortcuts.
    bindings: KeyBindings,
    /// Transient message rendered in the status bar (e.g.
    /// "Yanked 23 chars" or "Yank failed: …"). `Some` while the
    /// message is fresh; cleared after a short delay by
    /// `tick_status_message()`.
    status_message: Option<(String, std::time::Instant)>,
    /// LLM client for the `=...` query mode. `None` means the
    /// feature is not configured; the TUI surfaces a clear
    /// status message instead of attempting the call. We hold
    /// the client as a trait object so tests can inject a
    /// canned-response implementation without spinning up a
    /// real ollama server.
    llm: Option<Box<dyn crate::llm::LlmClient>>,
    /// The LLM configuration, stored separately so background
    /// threads can create their own `OllamaClient` instances
    /// for async requests.
    llm_config: Option<crate::llm::LlmConfig>,
    /// Paperless-ngx configuration for the `<...` query mode.
    /// `None` means the feature is not configured; the TUI
    /// surfaces a clear status message instead of attempting
    /// the call.
    paperless_config: Option<crate::paperless::PaperlessConfig>,
    /// Aggregated paperless-mode search state (debounce,
    /// in-flight request, cached rows). Mirrors `files_state`.
    paperless_state: crate::paperless::PaperlessState,
    /// Aggregated browser-mode (`^`) search state (debounce,
    /// in-flight request, cached rows). Mirrors `paperless_state`.
    /// Unlike `paperless_config`, there's no config counterpart
    /// stored on `App` — the configured/auto-detected browser
    /// sources are resolved fresh at point of use via
    /// `crate::browser::resolve_configured()`, the same
    /// "no config threaded through `App::new`" convention
    /// `crate::jira::JiraConfig::from_env()` uses (see
    /// `crate::browser`'s module doc comment for why).
    browser_state: crate::browser::BrowserState,
    /// User-customizable query prefix characters.
    query_prefixes: crate::QueryPrefixes,
    /// Path to the note_search database, if configured.
    notes_database: Option<std::path::PathBuf>,
    /// Path to the notes directory, if configured.
    notes_dir: Option<std::path::PathBuf>,
    /// Configured base directory for new worktree checkouts
    /// (`Config::worktree_basedir`). `None` means the
    /// `Action::CreateWorktree` flow falls back to "sibling to the
    /// repo" at creation time.
    worktree_basedir: Option<std::path::PathBuf>,
    /// Configured default base branch for new worktree branches
    /// (`Config::worktree_default_branch`), overriding the
    /// `Action::CreateWorktree` flow's own auto-detection. `None`
    /// means auto-detect.
    worktree_default_branch: Option<String>,
    /// Template for the line-number option that
    /// the todo-search mode (`!`) appends to the
    /// editor command when the user selects a
    /// todo line. The literal `$LINE` is
    /// substituted with the actual 1-based line
    /// number. Default: `+$LINE`.
    ///
    /// Stored on `App` rather than re-read from
    /// `Config` on every selection so the template
    /// stays stable across the TUI session even
    /// if the user edits the config and runs a
    /// second TUI in parallel.
    todo_line_option: String,
    /// Snapshot of `tmux list-panes -a -F
    /// '#S | #P | #{pane_current_path}'`
    /// used by the directories
    /// view's "tmux pane active"
    /// marker. Populated the first
    /// time the user types `#…`,
    /// then cached for the
    /// remainder of the TUI
    /// session — the pane set
    /// doesn't change while the
    /// TUI is the foreground
    /// process, so re-running the
    /// subprocess on every
    /// refresh would just add
    /// 50–200 ms of latency to
    /// every keystroke.
    ///
    /// `path` values are
    /// canonicalised at parse
    /// time (so `/Users/har/x`
    /// and `/Volumes/HUGE/har/x`
    /// collapse to one entry the
    /// same way `fetch_directories`
    /// does). Empty paths (a
    /// brand-new pane with no
    /// cwd yet) are filtered out
    /// at parse time.
    tmux_windows: Vec<TmuxWindowInfo>,
    /// Terminal multiplexer
    /// backend (tmux or
    /// herdr) that owns
    /// the snapshot and
    /// the focus / create
    /// / send-in-pane
    /// staging. Built once
    /// in `App::new` from
    /// `Config::multiplexer()`.
    /// `Box<dyn ...>` because
    /// the concrete backend
    /// type depends on the
    /// `herdr` Cargo feature
    /// and we want a single
    /// struct shape regardless
    /// of which is compiled
    /// in.
    multiplexer: Box<dyn crate::multiplexer::MultiplexerBackend>,
    /// Cached snapshot of the panes in
    /// the *current* tmux session (the one
    /// the TUI is running in), used by the
    /// `*`-prefix panes view. Populated
    /// the first time the user types `*…`,
    /// then cached for the remainder of
    /// the TUI session. The pane set
    /// doesn't change while the TUI is the
    /// foreground process (the user can't
    /// create or close panes from inside
    /// the TUI), so re-running `tmux
    /// list-panes -s` on every keystroke
    /// would just add latency without
    /// buying freshness. The current
    /// *command* each pane is running
    /// may go stale, but that's an
    /// acceptable trade-off (the user can
    /// re-enter `*` mode to refresh). The
    /// current pane (`$TMUX_PANE`) is
    /// excluded at fetch time so the list
    /// never shows the pane the user is
    /// in. Each row stores the pane id
    /// (`%N`) in `session_id` so the
    /// `select-pane` / `switch-client`
    /// action on Enter can target it.
    session_panes: Vec<HistoryRow>,
    /// The panes (`*`) mode's `zoxide` and `worktrees` sections
    /// (header + child rows, unfiltered), built once per TUI session
    /// by `panes::ensure_directory_sections` — same snapshot-once
    /// trade-off as `session_panes`, so typing doesn't re-spawn
    /// `zoxide query -l` / `git worktree list` per keystroke.
    panes_directory_rows: Option<Vec<HistoryRow>>,
    /// Named sessions parsed from
    /// Named sessions from the config file
    /// (`session.<id>=...`, `session.<id>.dir=...`).
    /// Each entry has a display name, a directory,
    /// and optionally a startup command. Populated
    /// at construction from `Config::sessions()`;
    /// appended to the panes view by
    /// `fetch_session_panes_impl`.
    sessions: Vec<HistoryRow>,
    /// `session.<id>.shortcut` → index into `sessions`. Typing a
    /// shortcut exactly after the `*` prefix runs that session (see
    /// `panes_session_shortcut`).
    session_shortcuts: Vec<(String, usize)>,
    /// `panes.shortcutprefix` (default `" "`): `*` + this lists the
    /// sessions with a shortcut. Empty: shortcuts match the filter
    /// directly, with no list.
    session_shortcut_prefix: String,
    /// Host entries parsed from the
    /// config file (`host.<id>=...`,
    /// `host.<id>.host=...`) merged
    /// with `~/.ssh/config` entries.
    /// Each entry has a display name
    /// and a connection target.
    /// Populated at construction from
    /// `Config::hosts()`; appended to
    /// the panes view by
    /// `fetch_session_panes_impl` as
    /// a `# hosts` section after the
    /// existing `# sessions` section.
    hosts: Vec<HistoryRow>,
    /// The full [`HostDef`] entries
    /// in the same order as
    /// [`App::hosts`]. Used by the
    /// staging layer to read the
    /// real hostname, identity,
    /// port, and exec — fields
    /// the projected `HistoryRow`
    /// doesn't carry. Index-aligned
    /// with `hosts`.
    host_defs: Vec<HostDef>,
    /// Latest ICMP reachability result for each configured host, keyed
    /// by `HostDef::name` (== the `command` field of that host's row in
    /// `hosts`/`host_defs`). `Some(true)`/`Some(false)` once the
    /// background monitor (`spawn_host_reachability_monitor`) has
    /// completed at least one ping; a name absent from the map means
    /// "not checked yet" (rendered dim, neither red nor green).
    /// Refreshed continuously while any hosts are configured — see
    /// `process_host_reachability`.
    host_reachable: std::collections::HashMap<String, bool>,
    /// The in-flight background reachability monitor, if one is
    /// running. See `HostReachabilityRequest`.
    host_reachability_request: Option<HostReachabilityRequest>,
    /// The "add session / host"
    /// dialog state. `None`
    /// when the dialog is
    /// closed. Opened by the
    /// `AddSession` / `AddHost`
    /// actions (`C-1` /
    /// `C-2`); the dialog
    /// handles its own input
    /// until the user commits
    /// (Enter) or cancels
    /// (Esc).
    add_entry_dialog: Option<AddEntryDialog>,
    /// Pending "save this directory?" prompt shown after selecting a
    /// `~` (zoxide) row not already saved as a `session.<id>` entry.
    /// See `crate::tui::state::ZoxideSavePrompt`'s doc comment for
    /// the full flow.
    zoxide_save_prompt: Option<crate::tui::state::ZoxideSavePrompt>,
    /// Pending "started how many minutes ago?" prompt shown after
    /// picking a project note in `.`-mode. See
    /// `crate::tui::state::ProjectSincePrompt`'s doc comment for the
    /// full flow.
    project_since_prompt: Option<crate::tui::state::ProjectSincePrompt>,
    /// The in-TUI multi-line note/todo compose overlay state
    /// (`Action::ComposeNoteEntry`, `F2` by default). `None`
    /// when closed. See the `NoteComposeDialog` doc comment in
    /// `src/tui/state.rs` for how this relates to the existing
    /// single-line `@new <text>` quick-create (a separate,
    /// unchanged mechanism).
    note_compose: Option<crate::tui::state::NoteComposeDialog>,
    /// Two-field note-create
    /// dialog opened via
    /// `Action::CreateNote`
    /// (default key: `none`;
    /// bind via the config
    /// file). `None` when no
    /// dialog is open. See
    /// `NoteCreateDialog` for
    /// the full shape (Title +
    /// Content + inline
    /// completion for
    /// `@`-prefixed note
    /// links and `#`-prefixed
    /// tags).
    note_create: Option<crate::tui::state::NoteCreateDialog>,
    /// Filter for the `*`-mode panes view.
    /// When set to a non-`All` value,
    /// `fetch_panes` hides rows whose
    /// `source` doesn't match the
    /// filter. Toggled by the
    /// `FilterPanesWindows` /
    /// `FilterPanesHosts` /
    /// `FilterPanesSessions` actions
    /// (`F7` / `F8` / `F9`); pressing
    /// the active filter's key again
    /// resets to `All`. The current
    /// value is shown as a chip in the
    /// mode strip so the user can see
    /// at a glance which section is
    /// filtered.
    panes_filter: PanesFilter,
    /// Labels (`row.command`) of `*`-mode group headers currently
    /// collapsed by the user — `Sessions`, `Directories`, `hosts`.
    /// Toggled by `Enter` on one of those headers (see
    /// `App::toggle_pane_group_collapsed` and
    /// `crate::tui::mode::panes::apply_collapsed_groups`); NOT
    /// toggled by `Enter` on an individual live workspace's own
    /// `## <label>` sub-heading, which still stages the usual
    /// focus-session command. In-memory only for this launch —
    /// deliberately not persisted to the session file, unlike most
    /// other `*`-mode UI state, since collapse state is a transient
    /// "I'm scanning past this section right now" convenience, not
    /// a standing preference.
    collapsed_pane_groups: std::collections::HashSet<String>,
    /// Background request for pane cmdlines (see
    /// `PaneCmdlineRequest`). Spawned after the
    /// panes snapshot is populated so the cmdline
    /// appears asynchronously without blocking
    /// the first render.
    pane_cmdlines_request: Option<PaneCmdlineRequest>,
    /// Monotonic counter incremented on every
    /// `fetch_session_panes_impl` call. Acts as a
    /// snapshot id so a stale background cmdline
    /// lookup (from an old snapshot) is detected
    /// and discarded.
    panes_snapshot_id: u64,
    /// The `panes_snapshot_id` a background cmdline lookup has
    /// already been spawned for (set in `spawn_pane_cmdlines`,
    /// regardless of whether that lookup is still in flight or has
    /// already finished). Without this, `process_pane_cmdlines`'s
    /// lazy-spawn check (`pane_cmdlines_request.is_none()`) would
    /// fire again on the very next run-loop tick after a completed
    /// lookup clears `pane_cmdlines_request` — respawning the full
    /// per-pane subprocess round every ~100ms forever, which is what
    /// made the herdr backend's `*` panes mode painfully slow over a
    /// laggy connection (a fresh round of process lookups, one
    /// subprocess per pane, restarting continuously). Comparing
    /// against this field instead makes the lookup fire exactly once
    /// per real snapshot (i.e. once per actual panes-list change),
    /// not once per tick.
    pane_cmdlines_spawned_for_snapshot: Option<u64>,
    /// Background updates, including independent replies from Rex hosts.
    live_panes_request: Option<mpsc::Receiver<crate::multiplexer::PaneUpdate>>,
    /// More input is already queued behind the character being typed
    /// (a paste, fast typing), so its search can wait. Set by
    /// `run_loop` around that one key only.
    more_input_queued: bool,
    /// A search was put off because of `more_input_queued`; the rows
    /// don't match the query until `run_deferred_search`.
    search_deferred: bool,
    /// Unfiltered snapshot, retained across query and configuration changes.
    pane_snapshot: Option<Vec<crate::multiplexer::CurrentPaneInfo>>,
    /// herdr pane cmdlines from the cached snapshot (pane id → cmdline),
    /// used instead of the per-pane background lookup when complete.
    cached_pane_cmdlines: std::collections::HashMap<String, String>,
    /// The `*`-mode rows on screen (bottom-first data indices `first..end`),
    /// written by `draw_list`. The number keys (`panes_number_jump`)
    /// and the `1`..`9`, `0` badges both come from
    /// `panes_jump_targets` over this window, so they always agree.
    /// `usize::MAX` end until the first draw.
    panes_visible: (usize, usize),

    /// Memoization cache for `pane::ensure_selected_context`:
    /// for each pane id we've recently read, the
    /// `Instant` we read it. Reads within a short
    /// window are skipped to avoid an IPC round-trip
    /// to `herdr` on every keystroke (the TUI run
    /// loop calls `ensure_selected_context` from
    /// every action dispatch, which can be many
    /// events per second). `None` until the first
    /// read; populated lazily. Cleared at TUI
    /// exit only — pane content does change over
    /// time, so the cache TTL is short (~750ms)
    /// rather than "until process exit".
    pane_preview_cache: Option<std::collections::HashMap<String, std::time::Instant>>,
    /// Background `read_pane` calls for the `*` preview, so a slow
    /// read (a remote Rex host over ssh) never blocks the UI. Each
    /// thread sends `(pane id, text)`; `process_pane_previews` drains
    /// the channel on every tick. `None` until the first read.
    #[allow(clippy::type_complexity)]
    pane_preview_channel: Option<(
        mpsc::Sender<(String, Option<String>)>,
        mpsc::Receiver<(String, Option<String>)>,
    )>,
    /// Pane ids whose preview read is still running: at most one read
    /// per pane at a time.
    pane_preview_inflight: std::collections::HashSet<String>,
    /// Cached home-prefix list
    /// for path
    /// normalization
    /// (canonicalization +
    /// homemap expansion).
    /// Computed once at App
    /// construction by
    /// reading the user's
    /// `Config` (`$HOME` +
    /// `homemap=...`
    /// entries). Used by
    /// `directory_tmux_pane_id`
    /// to normalize paths
    /// from both the DB side
    /// and the tmux side
    /// before comparison, so
    /// the two end up in
    /// the same form
    /// regardless of whether
    /// the DB has the short
    /// `~/x` form (after
    /// `smarthistory update`)
    /// or the long
    /// `/Users/.../x` form
    /// (when the precmd hook
    /// captured a fresh
    /// row).
    home_list: Vec<String>,
    /// Recursively-walked
    /// subdirectories of
    /// every
    /// `sessiondirs=...`
    /// config entry. Computed
    /// once at App
    /// construction (like
    /// `home_list`); the
    /// list is empty if no
    /// `sessiondirs=...` is
    /// configured. Used by
    /// `fetch_directories`
    /// to add the user's
    /// pinned projects to
    /// the `#`-mode list
    /// even when the user
    /// has never run a
    /// command in them.
    session_subdirs: Vec<std::path::PathBuf>,
    /// The `sessiondirs=...` roots to walk for `session_subdirs`,
    /// stashed so the walk can happen LAZILY (on first `#`/`~` mode
    /// entry — see `session_subdirs_walked` and
    /// `crate::tui::mode::directories::ensure_session_subdirs`)
    /// instead of unconditionally at TUI startup. Only
    /// `run_tui_to_stdout` sets this to anything non-empty; every
    /// test (and `run_tui_check`, which still walks eagerly via
    /// `build_session_subdirs` up front since it's a one-shot
    /// headless report with no interactive "mode entry" to defer
    /// to) leaves it empty.
    session_dirs_roots: Vec<std::path::PathBuf>,
    /// Whether `session_subdirs` has already been computed for this
    /// session. Defaults to `true` (nothing to do) so tests and
    /// `run_tui_check` — which pass an already-populated
    /// `session_subdirs` and no `session_dirs_roots` — never
    /// trigger a real filesystem walk; `run_tui_to_stdout` flips it
    /// to `false` right after construction when it actually has
    /// roots to walk. Deliberately a separate flag rather than
    /// reusing `session_subdirs.is_empty()` as the "not yet walked"
    /// signal: a configured `sessiondirs=` root with genuinely zero
    /// subdirectories would otherwise look permanently unwalked and
    /// re-walk on every keystroke in `#`/`~` mode.
    session_subdirs_walked: bool,
    /// Active directory-source
    /// filter for the
    /// `#`-mode list. The
    /// TUI cycles
    /// ALL → TMUX → CFG →
    /// ALL via
    /// `Action::CycleDirectorySource`
    /// (default key
    /// `C-M-g`). Persisted
    /// in the session file
    /// so the user lands
    /// back on the same
    /// view across
    /// invocations.
    directory_source: crate::tui::state::DirectorySource,
    /// Set to true when the last notes query failed to parse.
    notes_query_error: bool,
    /// The date-filter alias active for the current
    /// notes-mode query (`@today` / `@week` /
    /// `@month` / `@year`). `All` is the default
    /// and means no filter is active. Updated by
    /// `fetch_notes` on every refresh — the value
    /// here is what's used by the mode-strip chip
    /// renderer and by tests.
    notes_date_filter: NotesDateFilter,
    /// Timestamp of the most recent keystroke that touched
    /// the query in LLM mode. `None` when the debounce is
    /// satisfied (i.e. an auto-call has been issued and the
    /// user hasn't typed since) or when we're not in LLM
    /// mode. The run-loop tick uses
    /// `llm_debounce_started.elapsed()` to decide when to
    /// fire the next preview call.
    ///
    /// See [`App::llm_maybe_autocall`] for the full lifecycle.
    llm_debounce_started: Option<std::time::Instant>,
    /// Last LLM response staged as a virtual preview row in
    /// the history list. `Some` while the debounce has fired
    /// and the user hasn't typed since; the row is appended
    /// to the merged view (see [`App::llm_preview_row`]) so
    /// the user can see the proposed command without
    /// committing to running it.
    ///
    /// The preview row uses a synthetic `id` of `-1` (real
    /// history ids are positive) and an `exit_code` of `-1`
    /// (the same sentinel used by [`App::run_llm_query`]
    /// when it first inserts a generated command).
    llm_preview: Option<HistoryRow>,
    /// `true` while a background LLM call is in flight. The
    /// debounce timer is paused while a call is in flight;
    /// when the call returns, the debounce is reset to
    /// "satisfied" so the user can keep typing without
    /// re-firing the call on every keystroke. We do NOT
    /// re-fire on the result of a stale description (e.g.
    /// the user kept typing while the call was in flight)
    /// — only the next pause-and-restart cycle does that.
    llm_in_flight: bool,
    /// When `Some`, an LLM request is in flight (spawned in a
    /// background thread). The run loop polls the receiver and
    /// processes the result when it arrives. The cancelled flag
    /// is set when the user presses Ctrl+C (or the Cancel action)
    /// while a request is in flight, causing the result to be
    /// discarded.
    llm_request: Option<LlmRequest>,
    /// The description string the most-recent preview
    /// corresponds to. Compared to the live
    /// `self.query[1..]` to decide whether the preview is
    /// still relevant. When the user keeps typing while a
    /// call is in flight, the returned preview's
    /// `description` no longer matches the live description
    /// and we discard the stale preview rather than showing
    /// the user a suggestion for a query they no longer
    /// have.
    llm_preview_description: Option<String>,
    /// Cached JIRA search results for the `-`-prefix mode.
    /// Populated asynchronously (see `jira_request` /
    /// `jira_maybe_autocall`): when the user pauses typing
    /// for `JIRA_DEBOUNCE`, a background thread fires the
    /// JQL query against the configured JIRA server and
    /// the run loop stores the result here, then refreshes.
    /// `fetch_jira` returns this cache (no network on the
    /// hot path), so typing is responsive and only the
    /// ~400ms-after-keystroke background fetch hits the
    /// server.
    jira_rows: Vec<crate::tui::state::HistoryRow>,
    /// Issue key -> issue type (e.g. `"Bug"`, `"Story"`), from the
    /// most recent JIRA search result. `HistoryRow` doesn't carry
    /// issue type (only key/summary/a free-text details blob), so
    /// this is a small side cache populated alongside `jira_rows` —
    /// see `src/tui/mode/jira.rs`'s result-processing step. Read by
    /// `open_worktree_create_flow` to pre-fill the new branch name
    /// (`feature/<KEY>` / `bug/<KEY>`) when `Action::CreateWorktree`
    /// is pressed on a selected JIRA row.
    jira_issue_types: std::collections::HashMap<String, String>,
    /// `Some` when a JIRA search is in flight (background
    /// thread). Polled by the run loop mirror of the LLM
    /// poll. Cancelled on the `Cancel` action.
    jira_request: Option<crate::tui::mode::jira::JiraRequest>,
    /// Whether a JIRA search is currently in flight.
    /// Prevents re-firing while a query is pending.
    jira_in_flight: bool,
    /// Debounce timer for JIRA search-as-you-type, armed by
    /// `jira_touch` on every keystroke. Cleared when a
    /// search fires or the mode is left.
    jira_debounce_started: Option<std::time::Instant>,
    /// Secondary idle timer for JIRA search-as-you-type.
    /// Also armed by `jira_touch` on every keystroke
    /// (in lock-step with `jira_debounce_started`).
    /// Unlike the 400ms debounce, the idle timer
    /// fires only after
    /// [`JIRA_IDLE_TIMEOUT`] (3 seconds) of no
    /// input — it's the safety-net trigger that
    /// guarantees the query runs even when the
    /// fast debounce fails to fire (e.g. the user
    /// keeps typing slowly, or the run loop is
    /// temporarily blocked). Cleared when a search
    /// fires or the mode is left.
    jira_idle_started: Option<std::time::Instant>,
    /// The JQL string the most-recent JIRA search
    /// corresponds to. Compared to the live-built JQL to
    /// avoid re-firing the same query when the user pauses
    /// without changing anything.
    jira_last_jql: Option<String>,
    /// Injectable JIRA client for tests (a fake). When
    /// `Some`, `spawn_jira_request` runs the search
    /// synchronously via this client instead of spawning a
    /// real-`reqwest` background thread, so tests can drive
    /// the search-and-render path deterministically without
    /// a live JIRA server or env vars. Production leaves this
    /// `None` so the real background-thread + `RestJiraClient`
    /// path runs.
    jira_client: Option<std::sync::Arc<dyn crate::jira::JiraClient>>,
    /// Injectable URL opener for tests (a fake). When `Some`,
    /// `open_jira_in_background` calls this synchronously instead
    /// of spawning a real `open` / `xdg-open` child process — same
    /// "test seam, `None` in production" convention as
    /// `jira_client` above. Without this, a test exercising
    /// `open_jira_in_background` would actually launch the
    /// system's default browser every time `cargo test` runs.
    url_opener: Option<std::sync::Arc<dyn crate::tui::mode::jira::UrlOpener>>,
    /// User-defined JQL fragments loaded from the
    /// config file's `jira.search.<name>=...` entries.
    /// The build_jql parser looks up `@<name>` tokens
    /// in this map and splices the corresponding JQL
    /// fragment into the query. Reserved names
    /// (`me`, `today`, `week`, `month`) cannot be
    /// overridden — the config loader silently drops
    /// them.
    jira_fragments: std::collections::HashMap<String, String>,
    /// Per-extension shell commands invoked by
    /// `Action::SmartOpen` in `/` (files) mode.
    /// Loaded from the config file's
    /// `smart-open.<ext>=<cmd>` lines. The TUI's
    /// `/`-mode SmartOpen dispatch looks up the
    /// selected file's extension (lowercase, no
    /// leading `.`) in this map; the matched
    /// command is staged with the file path
    /// appended. The reserved key `default` is
    /// the fallback for any extension without an
    /// explicit mapping. See
    /// [`crate::Config::smart_open_file_commands`]
    /// for the matching / fallback semantics and
    /// parsing rules.
    smart_open_file_commands: std::collections::HashMap<String, String>,
    /// The fragment names that were unresolved on the
    /// most recent `jira_build_query` call. Set by
    /// `jira_build_query` after every build; read by
    /// `jira_maybe_autocall` to decide whether to skip
    /// the search and surface a status message. Order
    /// is first-appearance / deduped, matching what
    /// `build_jql` returns.
    jira_undefined_fragments: Vec<String>,
    /// The undefined-fragment list the most recent
    /// status message described. Used to debounce the
    /// "fragment @foo is not configured" message —
    /// we only emit when the new list differs from the
    /// last one, so the user doesn't get a stale
    /// message re-surfacing on every keystroke while
    /// they correct the typo.
    jira_last_undefined_message: Option<Vec<String>>,
    /// `Some` when a JIRA comments fetch is in
    /// flight (background thread). Polled by
    /// the run loop mirror of the JIRA-search
    /// poll. Cancelled on the `Cancel` action.
    /// The fetch is fired when the user
    /// opens the show-output overlay on a
    /// JIRA row (Ctrl+L) — the comments
    /// aren't fetched at search time
    /// because most JIRA issues have many
    /// comments and a search-result row
    /// only needs the issue metadata.
    jira_comments_request: Option<crate::tui::mode::jira::JiraCommentsRequest>,
    /// Whether a JIRA comments fetch is
    /// currently in flight. Prevents
    /// re-firing while a fetch is pending
    /// (the user might press Ctrl+L again on
    /// the same row; we'd silently drop the
    /// new request rather than spawn a
    /// second background thread).
    jira_comments_in_flight: bool,
    /// `Some(issue_key)` when the comment
    /// edit buffer is in "JIRA add comment"
    /// mode — i.e. the user pressed Ctrl-E
    /// on a JIRA row and is composing a
    /// new comment to POST to JIRA, not a
    /// local `command_comments` edit. The
    /// `comment_edit` buffer is shared
    /// between the two modes; this field
    /// tells `save_comment_edit` which path
    /// to take. When `None`, the user is
    /// editing the local command comment
    /// (the original behaviour).
    jira_add_comment_target: Option<String>,
    /// `Some` when a JIRA add-comment POST
    /// is in flight (background thread).
    /// Polled by the run loop mirror of
    /// the JIRA-search and JIRA-comments
    /// polls. Cancelled on the `Cancel`
    /// action. The buffer stays open
    /// while the POST is in flight so
    /// the user can see what they
    /// posted; on success the buffer
    /// clears and the field goes back to
    /// `None`; on failure the buffer
    /// stays so the user can retry.
    jira_add_comment_request: Option<crate::tui::mode::jira::JiraAddCommentRequest>,
    /// Whether a JIRA add-comment POST
    /// is currently in flight. Prevents
    /// a second `Enter` on the buffer
    /// from queuing a duplicate POST.
    jira_add_comment_in_flight: bool,

    /// The "create JIRA issue" dialog (`Action::CreateJiraIssue`),
    /// when open. `None` otherwise.
    create_jira_issue_dialog: Option<crate::tui::state::CreateJiraIssueDialog>,
    /// `Some` while a create-issue submit (and, when opened from a
    /// JIRA row, the follow-up link POST) is in flight. Mirrors
    /// `jira_add_comment_request`.
    create_jira_issue_request: Option<crate::tui::mode::jira::JiraCreateIssueRequest>,
    /// Whether a create-issue submit is currently in flight.
    /// Prevents a second `Ctrl-S` from queuing a duplicate POST.
    create_jira_issue_in_flight: bool,
    /// `Some` while the dialog's source-issue prefill fetch (opened
    /// from a JIRA row) is in flight. Separate from
    /// `create_jira_issue_request` — this one starts the moment the
    /// dialog opens, not on submit.
    jira_prefill_fetch_request: Option<crate::tui::mode::jira::JiraPrefillFetchRequest>,
    /// Whether the prefill fetch above is currently in flight.
    jira_prefill_fetch_in_flight: bool,

    /// The "create JIRA issue from template" picker
    /// (`Action::CreateJiraIssueFromTemplate`), when open. `None`
    /// otherwise. Selecting an entry opens `create_jira_issue_dialog`
    /// (above) via `open_create_jira_issue_dialog_from_template`.
    jira_template_picker: Option<crate::tui::state::JiraTemplatePicker>,

    /// The "Template name:" prompt (`Action::CreateJiraTemplateFromIssue`),
    /// when open. `None` otherwise — the reverse of `jira_template_picker`:
    /// generating a NEW template file from a selected JIRA row's fields,
    /// rather than reading an existing one.
    template_name_prompt: Option<crate::tui::state::TemplateNamePrompt>,
    /// `Some` while the fetch for a confirmed template name (search +
    /// `fetch_all_custom_fields`, kicked off once the prompt above is
    /// answered) is in flight.
    jira_template_fetch_request: Option<crate::tui::mode::jira::JiraTemplateFetchRequest>,
    /// Whether the template fetch above is currently in flight.
    jira_template_fetch_in_flight: bool,
    /// The template name the user confirmed, held onto until the fetch
    /// above resolves — `template_name_prompt` is already closed by
    /// then, so the name has nowhere else to live.
    pending_jira_template_name: Option<String>,

    /// The `Action::CreateWorktree` dialog's state, when open — `None`
    /// otherwise. Steps through picking/creating a branch, an optional
    /// base branch, an optional uncommitted-changes carry-over, and an
    /// optional project assignment, then creates the worktree.
    worktree_create_flow: Option<crate::tui::state::WorktreeCreateFlow>,
    /// The `|` (source) worktree/opening overlay, while open.
    source_picker: Option<crate::tui::state::SourcePicker>,
    /// The overlay's running background step. Dropping it on cancel
    /// discards a late result.
    source_job: Option<mpsc::Receiver<crate::tui::mode::source::SourceJobResult>>,
    /// What `;` (worktree) mode lists, from entering the mode until
    /// leaving it.
    worktree_listing: Option<crate::tui::mode::worktree_switch::WorktreeListing>,

    /// Per-pane `last_touched` map (Unix
    /// epoch seconds, keyed by `pane_id`).
    /// Populated from the session file at
    /// `App::new` time and updated on every
    /// `stage_pane_selection` call (the
    /// user pressed Enter on a workspace
    /// header or a pane row in `*` mode).
    /// Consumed by
    /// `refresh_session_panes_impl` to
    /// sort the panes-mode tree:
    ///
    /// 1. Within each workspace group,
    ///    panes are sorted by
    ///    `last_touched DESC` so the
    ///    most-recently-focused pane is
    ///    on top.
    /// 2. Workspace groups are sorted by
    ///    the MAX `last_touched` of their
    ///    panes DESC, so the
    ///    most-recently-used workspace
    ///    floats to the top.
    ///
    /// Panes that have never been
    /// touched (or are no longer present
    /// in the current snapshot) sort
    /// last, in first-seen order. The
    /// map is pruned to the current
    /// snapshot in `TuiSession::save_to`
    /// so deleted panes don't
    /// accumulate forever in the
    /// session file.
    pane_last_touched:
        std::collections::HashMap<String, i64>,

    /// Source-file contents cache for tags
    /// (`$`) mode. The TAGS file can be
    /// very large (hundreds of thousands
    /// of symbols) and many symbols point
    /// back at the same source file. This
    /// cache makes the preview context
    /// load from disk only once per file
    /// per TUI session instead of once
    /// per symbol, which was the dominant
    /// cost of opening tags mode.
    tags_source_cache: std::collections::HashMap<std::path::PathBuf, String>,

    /// Highlighted first lines of files, for the `/`, `@` and `!`
    /// previews. See [`App::file_head_preview`].
    file_head_cache: std::collections::HashMap<(std::path::PathBuf, bool), FileHead>,

    /// Lazily-opened read-only client over the local
    /// `.codegraph/codegraph.db` index. `None` until
    /// the first `&` (codegraph) query — or until the
    /// `$` (tags) fallback discovers no `TAGS` file —
    /// at which point we try to open it once and cache
    /// the connection for the rest of the session. A
    /// missing index leaves this `None` so `&` mode is
    /// a clean no-op in repos without CodeGraph.
    codegraph_client: Option<crate::codegraph::CodeGraphClient>,

    /// Per-mode input query history. Keyed by the
    /// leading `char` of the query (the prefix char,
    /// e.g. `&` for codegraph mode, or `MODE_NONE`
    /// for plain no-prefix history). Each value is
    /// the list of past queries the user typed in
    /// that mode, **newest first**. Persisted across
    /// TUI sessions to `<db_dir>/query_history.json`
    /// so the recall state survives restarts.
    mode_query_history:
        std::collections::HashMap<char, Vec<String>>,

    /// Per-mode in-progress "draft" query saved when
    /// the user starts history recall (C-p from the
    /// live query). Restored on C-n past the newest
    /// entry so the user can resume typing where they
    /// left off. Session-local — not persisted, so
    /// fresh TUI sessions always start with the live
    /// query and no draft.
    mode_query_drafts: std::collections::HashMap<char, String>,

    /// Per-mode recall position. `None` means "at the
    /// live query" (the current `self.query` IS the
    /// user's in-progress text); `Some(0)` means "at
    /// the newest history entry"; `Some(N-1)` means
    /// "at the oldest". Session-local — not persisted.
    mode_query_history_index: std::collections::HashMap<char, Option<usize>>,

    /// Flat, chronological (newest-first) list of every query
    /// submitted or abandoned across ALL prefix modes — the
    /// cross-mode counterpart to `mode_query_history`. Recorded
    /// at the same two call sites (`select_for_run`,
    /// `on_query_mode_change`), just without the per-mode
    /// partition, so `Action::PreviousGlobalHistory` /
    /// `NextGlobalHistory` (default `C-S-p` / `C-S-n`) can
    /// rotate through past queries regardless of which mode
    /// they were typed in. Persisted across TUI sessions to
    /// `<db_dir>/global_query_history.json` (a separate file
    /// from `mode_query_history`'s, to keep the two independent
    /// on-disk formats simple).
    global_query_history: Vec<String>,
    /// The in-progress query saved when global recall starts
    /// (mirrors `mode_query_drafts`, but a single session-local
    /// slot rather than one per mode, since global recall
    /// rotates through one shared list regardless of the active
    /// mode).
    global_query_draft: Option<String>,
    /// Recall position in `global_query_history` (mirrors
    /// `mode_query_history_index`'s `None` = live /
    /// `Some(0)` = newest / `Some(N-1)` = oldest semantics, but
    /// as a single scalar instead of a per-mode map). Session-
    /// local — not persisted.
    global_query_history_index: Option<usize>,

    /// Cache key for the SQL `fetch()` short-circuit: the
    /// `(query, mode, exit_filter, match_algorithm,
    /// directory_source)` tuple from the last successful fetch.
    /// When this matches the current state, `refresh()` skips
    /// re-querying the DB.
    last_fetch_key:
        Option<(String, Mode, ExitFilter, MatchAlgorithm, crate::tui::state::DirectorySource)>,

    /// `tui.highlight=on|off` — whether the history list
    /// syntax-highlights `mode = "command"` rows via `syntect`
    /// (in-process, see `crate::highlight::highlight_bash_commands`),
    /// mirroring the zsh dropdown's `dropdown.highlight` (which
    /// stays on `bat`, being a zsh widget with no access to this
    /// app's own Rust code). Set by `run_tui_to_stdout` right after
    /// construction (see `App::new`'s doc comment on this field's
    /// initializer for why it isn't a constructor parameter); every
    /// other `App::new` caller (tests, `run_tui_check`) gets the
    /// safe `false` default.
    tui_highlight_enabled: bool,

    /// Data index of the list row under the mouse pointer, for the
    /// hover highlight. `None` when the pointer is outside the list.
    hover_row: Option<usize>,
    /// Data index shown on each content row of the list, top to
    /// bottom, as of the last frame (`None` for top padding). Filled
    /// by `render::draw_list`; used to hit-test mouse clicks and
    /// hover. Content row `k` is at `list_area.y + 1 + k` (the top
    /// border / rule).
    pub(crate) list_row_map: Vec<Option<usize>>,

    /// Cache of syntax-highlighted spans for `tui_highlight_enabled`,
    /// keyed by `(is_light_theme, cmd_display)` — the light/dark
    /// component in the key means a color-scheme toggle produces
    /// fresh cache misses for the new scheme automatically, instead
    /// of needing explicit invalidation at every `install_palette`
    /// call site. Filled in batches (one `highlight_bash_commands`
    /// call for every not-yet-cached command in the currently
    /// visible window) by `draw_list`, BEFORE the per-row
    /// `render_row` calls that read it — never filled lazily one row
    /// at a time, since the run loop's `terminal.draw()` fires
    /// roughly every 100ms regardless of input, so a per-row call
    /// would mean re-running the highlighter, potentially dozens of
    /// times, on every single tick.
    command_highlight_cache:
        std::collections::HashMap<(bool, String), Vec<ratatui::text::Span<'static>>>,

    /// Aggregated files-mode state:
    /// debounce timer, in-flight walk
    /// request, last walked pattern,
    /// and cached rows. The full
    /// state machine lives in
    /// `src/files.rs::FilesState` so
    /// the four interrelated fields
    /// stay in one struct.
    files_state: crate::files::FilesState,

    /// Aggregated ag-mode state:
    /// debounce timer, in-flight search
    /// request, last searched pattern,
    /// and cached rows.
    ag_state: crate::ag::AgState,

    /// Aggregated segments-mode state: debounce timer, in-flight
    /// search request, last searched pattern, and cached rows.
    /// Same shape as `ag_state` — see `SegmentsState`'s doc
    /// comment for why the query needed to move to a background
    /// thread.
    segments_state: crate::tui::mode::segments::SegmentsState,

    /// Minimum word count a segment's body (its text minus its own
    /// header line) must have to be kept by `:` (segment search) —
    /// segments at or under this are dropped as noise (e.g. a
    /// heading with nothing, or almost nothing, under it). `0`
    /// disables the filter entirely. Default `5`, set via
    /// `segments.minwords=<N>`. Not a constructor parameter —
    /// defaulted in `App::new` and overridden by the real TUI
    /// startup path from `Config`, same as other fields that don't
    /// need per-test control (see `run_segments_search`, which does
    /// the actual filtering).
    segments_min_words: usize,

    /// Aggregated similar-mode (`"`) state: same shape as
    /// `segments_state`, just backed by
    /// `crate::tui::mode::similar::SimilarState` — embed-then-rank
    /// instead of query-DSL search.
    similar_state: crate::tui::mode::similar::SimilarState,

    /// User-configured additional
    /// directory basenames to
    /// skip during the walk
    /// (combined with
    /// `files::DEFAULT_IGNORES` at
    /// walk time). Stored on App
    /// so the walker has a stable
    /// copy for the lifetime of
    /// the TUI session; the user
    /// can edit the config and
    /// restart the TUI to pick up
    /// new patterns.
    files_ignores: Vec<String>,
    /// Base directory the files-mode walk is rooted at. Defaults to
    /// `current_dir()`; overridable via `smarthistory tui --root
    /// <dir>` (also used, joined with a scoped sub-path, by the
    /// `--glob-complete` picker — see `file_picker_lock`).
    files_root: PathBuf,
    /// `Some` for the whole lifetime of a `smarthistory tui
    /// --glob-complete <word>` session (the locked file-completion
    /// picker launched from the new zsh Tab widget) — `None` for
    /// every other TUI session, so all of this feature's behavior
    /// changes are strictly additive and invisible otherwise. See
    /// `FilePickerLock`'s own doc comment and the `handle_key` guard
    /// clauses gated on `app.file_picker_lock.is_some()`.
    file_picker_lock: Option<FilePickerLock>,
    /// `Some` for the whole lifetime of a `smarthistory tui
    /// --pid-complete <PATTERN>` session (the locked process-
    /// completion picker launched from the zsh Tab widget when the
    /// command being completed is `kill`) — `None` for every other
    /// TUI session. A separate field from `file_picker_lock` rather
    /// than a third `FilePickerKind` variant: this locks onto the
    /// PROCESSES (`%`) prefix, not files, and needs none of
    /// `FilePickerLock`'s filesystem-walk machinery (root-scoping,
    /// glob/substring matching) — `mode::processes::fetch` already
    /// does its own matching, unmodified. See `ProcessPickerLock`'s
    /// own doc comment and the `handle_key` guard clauses gated on
    /// `app.process_picker_lock.is_some()`.
    process_picker_lock: Option<ProcessPickerLock>,
}

/// State for a locked process-completion picker session
/// (`app.process_picker_lock`). Carries just the prefix character
/// (`query_prefixes.processes`) needed to clamp the query — unlike
/// `FilePickerLock`, there's no root/kind to track, since
/// `mode::processes::fetch` (a synchronous `sysinfo` snapshot, not a
/// debounced background walk) already does its own name/cmdline/
/// cwd/exe substring matching against the query body untouched.
/// Multi-select IS meaningful here (unlike the `cd` directory
/// picker) — `kill` can legitimately target more than one PID at
/// once — so this reuses `picker_select_all` and
/// `smart_action_targets()` exactly like the `Files`-kind file
/// picker does, just returning PIDs (`row.id`) instead of paths.
#[derive(Clone)]
struct ProcessPickerLock {
    /// `query_prefixes.processes` at construction — the one prefix
    /// character a locked session may never leave.
    prefix: char,
}

/// State for a locked file-completion picker session
/// (`app.file_picker_lock`). Carries just enough to (a) prevent the
/// query's leading prefix character from ever changing away from
/// files mode, and (b) resolve `--glob-complete`'s glob word into a
/// walk root each time `spawn_files_walk` runs (the query body can
/// change as the user keeps typing, so this is re-resolved on every
/// walk, not just once at startup).
#[derive(Clone)]
struct FilePickerLock {
    /// `query_prefixes.files` at construction — the one prefix
    /// character a locked session may never leave. Used for BOTH
    /// `kind`s: a directory-picker session still drives the same
    /// underlying `/` files-mode walk/fetch pipeline, just filtered
    /// down to directory entries — see `FilePickerKind`.
    prefix: char,
    /// Base directory for resolving a scoped root
    /// (`crate::files::split_glob_root`'s `root_suffix` is joined
    /// onto this). Comes from `smarthistory tui --root <dir>`,
    /// defaulting to `current_dir()` — independent of, but usually
    /// equal to, `App::files_root`.
    base_root: PathBuf,
    /// Whether this session picks files (`--glob-complete`) or
    /// directories (`--glob-complete-dir`, e.g. launched from the
    /// zsh widget when the command being completed is `cd`). See
    /// `FilePickerKind`'s own doc comment for what this changes.
    kind: FilePickerKind,
}

/// The two flavors of locked glob-completion picker session.
/// Both share the exact same underlying `/` files-mode walk —
/// `walk_dir` already collects both file AND directory entries that
/// match the glob/substring filter, tagging each row `mode ==
/// "file"` or `mode == "directory"` — so no changes to the walker
/// itself are needed. `FilePickerKind` only changes three things,
/// each gated on `app.file_picker_lock.as_ref().map(|l| l.kind)`:
/// which of those two row kinds `mode::files::fetch` keeps (files
/// mode excludes directories today; directory-picker mode inverts
/// that), whether `Ctrl-A` can mark multiple rows (swallowed for
/// `Directories` — cd-ing into more than one directory at once
/// doesn't mean anything), and whether `file_picker_confirm_selection`
/// honors marks at all (it doesn't, for `Directories` — always just
/// the single selected row, even if marks somehow got set through
/// another path).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FilePickerKind {
    Files,
    Directories,
}

/// How long the LLM auto-call waits after the last keystroke
/// before firing. Tuned to the "user is composing a thought"
/// rhythm: long enough that the model isn't re-queried on
/// every character of a long description, short enough that
/// the user sees the suggestion before they have to look up
/// to the status bar. 1 second is the value the user asked
/// for in the spec.
const LLM_DEBOUNCE: std::time::Duration = std::time::Duration::from_secs(1);

/// How long the JIRA search-as-you-type waits after the
/// last keystroke before firing. Shorter than the LLM
/// debounce because a JQL search is cheaper than an LLM
/// generation and the user expects a tighter feedback
/// loop. 400ms is the conventional "stopped typing"
/// threshold in search UIs.
const JIRA_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(400);

/// Secondary safety-net timeout for the JIRA
/// search-as-you-type. The 400ms `JIRA_DEBOUNCE`
/// handles the fast-typo case (fires shortly after the
/// user pauses). The 3-second `JIRA_IDLE_TIMEOUT` is
/// a fallback for the cases where the fast debounce
/// doesn't fire — e.g. the user keeps typing slowly
/// for more than 3 seconds, or the run loop is
/// temporarily blocked on background work so the
/// tick that would normally fire the 400ms debounce
/// never runs. The user's report was that the query
/// "sometimes isn't executed"; this idle timeout
/// guarantees the query fires within 3 seconds of the
/// last keystroke regardless of what the fast debounce
/// does.
///
/// The space key (`' '`) has its own explicit-fire
/// path in `push_char` — it commits the current
/// query immediately so the user can type
/// `<word> <next-word>` and see results after the
/// first word is complete, without waiting for the
/// debounce. The space trigger fires before either
/// the fast debounce or the idle timeout.
const JIRA_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// Sentinel for the plain (no-prefix) mode in the per-mode
/// query-history maps. Real prefix chars (`+`, `=`, `?`, `@`,
/// `!`, `#`, `*`, `/`, `$`, `&`, `,`, `-`, `:`, `"`, `<`, `^`) are
/// all printable; `'\0'` can't be one, so it uniquely identifies
/// "the query has no leading prefix char" without colliding with
/// a real mode. Used as the `char` key in
/// [`App::mode_query_history`] / `mode_query_drafts` /
/// `mode_query_history_index` for the plain-mode slot.
const MODE_NONE: char = '\0';

/// The mode char (or `MODE_NONE` for plain) of a given query,
/// decided by the leading `char`. An empty query returns
/// `MODE_NONE` so the plain-history slot is the default
/// destination for empty / pre-mode queries (e.g. before the
/// user has typed their first prefix char).
///
/// Centralising this here (rather than replicating the
/// prefix-character table inside `App`) keeps the mode
/// detection consistent with the per-mode history bookkeeping
/// and the existing `is_<mode>_query` predicates, and makes
/// it straightforward to add a new prefix by extending
/// `QueryPrefixes` (the function reads the configured
/// prefixes, not a hard-coded list).
/// Write a single `theme.<scheme>=<slug>` line to the user's
/// `~/.config/smarthistory/config` file. Used by
/// `App::close_theme_picker_commit` when the user picks a
/// new theme from the in-TUI picker.
///
/// Behaviour:
///
/// - **Per-scheme**: the line is keyed on `theme.light` or
///   `theme.dark` depending on the auto-detected terminal
///   scheme. The OTHER scheme's value is left untouched
///   (so a user with `theme.light=gruvbox-light
///   theme.dark=dracula` who picks `catppuccin-latte` on
///   a light terminal ends up with
///   `theme.light=catppuccin-latte theme.dark=dracula`).
///
/// - **Replace existing line**: if the file already has a
///   `theme.<scheme>=...` line for this scheme, it is
///   replaced in place. Other config-file lines (every
///   `tuicolor.*`, `prefix.*`, `key.*`, etc.) are
///   preserved verbatim.
///
/// - **Empty value = clear**: passing an empty
///   `new_value` writes `theme.<scheme>=` (the line is
///   present but the value is empty). The existing
///   `Config::parse` treats an empty value as `None`
///   (the slot is cleared), so this effectively
///   unsets the slot. We keep the line present (rather
///   than deleting it) so the user's intent is
///   visible in the config file and a future
///   `theme.<scheme>=<slug>` line can simply
///   overwrite it.
///
/// - **Atomic write**: the file is written to a
///   `.tmp` sibling and `rename`d over the original
///   so a power loss / kill mid-write can't leave a
///   half-written config (matching the
///   `write_new_entry_to_config` pattern).
///
/// Returns an error string on any I/O failure. Callers
/// surface the error to the user via the status bar; the
/// in-memory theme choice still applies for the current
/// session even if the write fails.
fn write_theme_to_config(
    scheme: crate::tui::theme::ColorScheme,
    new_value: &str,
) -> Result<(), String> {
    let config_path = crate::config_path().ok_or_else(|| {
        "no config file found — set $XDG_CONFIG_HOME/smarthistory/config \
         or ~/.config/smarthistory/config"
            .to_string()
    })?;
    let contents = std::fs::read_to_string(&config_path).map_err(|e| {
        format!(
            "failed to read {}: {}",
            config_path.display(),
            e
        )
    })?;
    // Pick the canonical key (`theme.light` / `theme.dark`).
    let key = match scheme {
        crate::tui::theme::ColorScheme::Light => "theme.light",
        crate::tui::theme::ColorScheme::Dark => "theme.dark",
    };
    // Walk the existing file line by line. We replace
    // the FIRST occurrence of `theme.<scheme>=` (the
    // parser allows only one value per scheme, so a
    // duplicate would be a typo) and accumulate any
    // remaining lines untouched.
    let mut new_contents = String::with_capacity(contents.len() + 64);
    let mut replaced = false;
    for line in contents.lines() {
        let trimmed = line.trim_start();
        if !replaced && trimmed.starts_with(&format!("{}=", key)) {
            // Replace this line with the new value.
            new_contents.push_str(&format!("{}={}\n", key, new_value));
            replaced = true;
        } else {
            new_contents.push_str(line);
            new_contents.push('\n');
        }
    }
    if !replaced {
        // No existing `theme.<scheme>=` line —
        // append a new one. Use a blank line
        // separator if the file has existing
        // content so the new key is visually
        // separated.
        if !new_contents.is_empty() && !new_contents.ends_with("\n\n") {
            new_contents.push('\n');
        }
        new_contents.push_str(&format!("{}={}\n", key, new_value));
    }
    // Atomic write — same pattern as
    // `write_new_entry_to_config`.
    let tmp_path = config_path.with_extension("tmp");
    std::fs::write(&tmp_path, new_contents.as_bytes())
        .map_err(|e| format!("failed to write {}: {}", tmp_path.display(), e))?;
    std::fs::rename(&tmp_path, &config_path).map_err(|e| {
        format!(
            "failed to rename {} to {}: {}",
            tmp_path.display(),
            config_path.display(),
            e
        )
    })?;
    Ok(())
}

fn query_mode_char(query: &str, prefixes: &crate::QueryPrefixes) -> char {
    let Some(c) = query.chars().next() else {
        return MODE_NONE;
    };
    if prefixes.all_chars().contains(&c) {
        c
    } else {
        MODE_NONE
    }
}

impl App {
    /// A background job is running whose result `run_loop` will collect
    /// and show. The host monitor isn't one: it never finishes, so
    /// `process_host_reachability` reports its changes instead.
    fn background_work_pending(&self) -> bool {
        self.llm_request.is_some()
            || self.jira_request.is_some()
            || self.jira_comments_request.is_some()
            || self.jira_add_comment_request.is_some()
            || self.create_jira_issue_request.is_some()
            || self.jira_prefill_fetch_request.is_some()
            || self.jira_template_fetch_request.is_some()
            || self.files_state.request.is_some()
            || self.paperless_state.request.is_some()
            || self.browser_state.request.is_some()
            || self.ag_state.request.is_some()
            || self.segments_state.request.is_some()
            || self.similar_state.request.is_some()
            || self.source_job.is_some()
            || self.pane_cmdlines_request.is_some()
            || self.live_panes_request.is_some()
            || !self.pane_preview_inflight.is_empty()
            || self
                .worktree_listing
                .as_ref()
                .is_some_and(|l| l.loading || l.updates.is_some())
    }

    /// True if the active match algorithm is Regex.
    /// A background `*`-view pane snapshot is still running (the
    /// status bar shows a spinner).
    pub(crate) fn live_panes_loading(&self) -> bool {
        self.live_panes_request.is_some()
    }

    /// One-line prompt, auto-collapsed empty Output pane, width-aware
    /// mode strip and the relaxed pane cutoff are now the only display
    /// there is — the boxed/`classic` layout and `tui.compact` were
    /// removed with it. Kept as a named predicate so the many layout
    /// call sites keep reading as a decision rather than a literal.
    pub(crate) fn compact_display(&self) -> bool {
        true
    }

    fn is_regex_query(&self) -> bool {
        self.match_algorithm == MatchAlgorithm::Regex
    }

    /// True if the active match algorithm is Fuzzy.
    fn is_fuzzy_query(&self) -> bool {
        self.match_algorithm == MatchAlgorithm::Fuzzy
    }

    /// Whether the active prefix mode actually supports the match
    /// algorithm (Fuzzy / Regex) — i.e. whether `refresh()`'s
    /// algorithm-aware post-filter is meaningful for it.
    ///
    /// Only the modes whose `fetch` DEFERS to the algorithm qualify:
    /// the modes whose SQL/`self.query` filter is skipped when the
    /// algorithm isn't Substring, leaving the post-filter to do the
    /// matching (`history` + its `output` / `llm` / `question` variants,
    /// `directories`, `panes`, `files`). Every other mode runs its own
    /// search first — the `note_search` library's query parser (notes /
    /// todos / project picker / segments / similar), JIRA's JQL, the
    /// ag / codegraph FTS, or its own substring filter (tags, zoxide,
    /// processes, worktree, pass, browser, paperless). For those, the
    /// algorithm is NOT available: their `fetch` has already narrowed
    /// the rows, so a fuzzy/regex post-filter on top can only *drop*
    /// valid matches — e.g. a project note matched via its body text
    /// would be discarded because its `command`/`comment` don't contain
    /// the typed words. In that case the normal search stands (the
    /// post-filter is skipped).
    fn match_algorithm_applies(&self) -> bool {
        use crate::tui::mode::ModeKind;
        matches!(
            crate::tui::mode::active_mode(self),
            ModeKind::History
                | ModeKind::Output
                | ModeKind::Llm
                | ModeKind::Question
                | ModeKind::Directories
                | ModeKind::Panes
                | ModeKind::Files
        )
    }

    /// True if the current query is an output-content search
    /// (prefixed with configured output prefix).
    fn is_output_query(&self) -> bool {
        crate::tui::mode::output::matches(self)
    }

    /// True if the current query is an LLM command-generation
    /// request (prefixed with configured LLM prefix).
    /// Only returns true if there's actual description text after
    /// the prefix (not just the prefix alone or with only whitespace).
    fn is_llm_query(&self) -> bool {
        crate::tui::mode::llm::matches(self)
    }


    /// The regex pattern. Returns the query body (the
    /// text after any prefix-mode char like `#` or `*`,
    /// or the full query if there's no prefix mode).
    #[allow(dead_code)]
    fn regex_pattern(&self) -> &str {
        self.search_body()
    }

    /// The fuzzy pattern. Returns the query body.
    #[allow(dead_code)]
    fn fuzzy_pattern(&self) -> &str {
        self.search_body()
    }

    /// The search body: the part of the query that's
    /// actually used for matching. This is the full query
    /// with the leading prefix-mode character stripped
    /// (e.g. `#ls -la` → `ls -la`, `*vim` → `vim`).
    /// For the default history mode (no prefix), it's the
    /// full query. For output mode (`+...`), it's the text
    /// after the `+`. For LLM/question modes, it's the text
    /// after the `=`/`?`. This is the canonical body that
    /// `query_matches_text` and `recompile_regex` operate
    /// on regardless of the active match algorithm.
    ///
    /// The prefix set comes from `QueryPrefixes::all_chars`, never a
    /// hand-written list: the old version enumerated 11 of the 23
    /// prefixes by hand, so `&`, `:`, `"`, `^`, `~`, `%`, `.`, `` ` ``,
    /// `|` and `<` leaked into the body. A newly added mode silently
    /// joined that leak, and the symptom (the prefix character shown
    /// as the query, and match highlighting welded onto the first
    /// word) pointed at the mode rather than at this function.
    fn search_body(&self) -> &str {
        if self.query.is_empty() {
            return "";
        }
        let c = self.query.chars().next().unwrap_or('\0');
        if self.query_prefixes.all_chars().contains(&c) {
            &self.query[c.len_utf8()..]
        } else {
            self.query.as_str()
        }
    }

    /// Whether the current query body (the search text
    /// after stripping the prefix character) contains
    /// any uppercase ASCII characters. When `true`, the
    /// search should be case-sensitive; when `false`, the
    /// search should be case-insensitive (the historical
    /// default).
    ///
    /// This is a heuristic: the user types `git` →
    /// case-insensitive (matches `GIT`, `Git`, etc.);
    /// the user types `Git` → case-sensitive (matches only
    /// `Git`, not `git` or `GIT`). The rule is intuirive
    /// and matches what most IDE / editor search toggles
    /// (the "smart case" mode) do.
    ///
    /// The check looks at the body AFTER prefix stripping
    /// so prefix characters like `+` or `=` (which are
    /// not uppercase) don't interfere.
    fn is_case_sensitive(&self) -> bool {
        self.search_body().chars().any(|c| c.is_ascii_uppercase())
    }

    /// The output-search body, i.e. everything after the
    /// leading output prefix.
    fn output_pattern(&self) -> &str {
        crate::tui::mode::output::pattern(self)
    }

    /// The LLM query body, i.e. everything after the
    /// leading LLM prefix.
    fn llm_pattern(&self) -> &str {
        crate::tui::mode::llm::pattern(self)
    }

    /// The question body, i.e. everything after the
    /// leading question prefix.
    fn question_pattern(&self) -> &str {
        crate::tui::mode::question::pattern(self)
    }




    /// The session-panes filter body, i.e. everything
    /// after the leading `*` prefix. Empty when not in
    /// panes mode.
    fn panes_pattern(&self) -> &str {
        crate::tui::mode::panes::pattern(self)
    }




    /// The segment-search body, i.e. everything after the
    /// leading segments prefix. Empty string when not in
    /// segments mode.
    #[allow(dead_code)]
    fn segments_pattern(&self) -> &str {
        crate::tui::mode::segments::pattern(self)
    }


    /// The similar-phrase search body, i.e. everything after the
    /// leading similar prefix. Empty string when not in similar
    /// mode.
    #[allow(dead_code)]
    fn similar_pattern(&self) -> &str {
        crate::tui::mode::similar::pattern(self)
    }

    /// The ag-search body, i.e. everything after the
    /// leading ag prefix. Empty string when not in
    /// ag mode.
    #[allow(dead_code)]
    fn ag_pattern(&self) -> &str {
        crate::tui::mode::ag::pattern(self)
    }


    // `codegraph_pattern` was inlined into
    // `crate::tui::mode::codegraph::fetch` — the only
    // caller is now the per-mode free function, so the
    // 1-line shim is removed. The `App::codegraph_pattern`
    // method body was identical to the per-mode
    // `pattern()` function; the call-site change
    // was a rename from `self.codegraph_pattern()`
    // to `crate::tui::mode::codegraph::pattern(self)`.



    /// The paperless search body, i.e. everything after the
    /// leading `<` prefix. Empty string when not in paperless
    /// mode.
    #[allow(dead_code)] // convention API, matching every other `<mode>_pattern` accessor
    fn paperless_pattern(&self) -> &str {
        crate::tui::mode::paperless::pattern(self)
    }


    /// The browser-mode search body, i.e. everything after the
    /// leading `^` prefix. Empty string when not in browser mode.
    #[allow(dead_code)] // convention API, matching every other `<mode>_pattern` accessor
    fn browser_pattern(&self) -> &str {
        crate::tui::mode::browser::pattern(self)
    }

    /// Whether the query is a meta-prefix-mode request: the query
    /// starts with the meta prefix (`'` by default). Not a real
    /// search mode — see `meta_tab_complete_at_cursor`.
    fn is_meta_query(&self) -> bool {
        self.query.starts_with(self.query_prefixes.meta)
    }

    /// The todo search body, i.e. everything
    /// after the leading todo prefix. Same
    /// contract as `notes_pattern`: empty string
    /// when not in todo mode. The body's
    /// whitespace-separated tokens are matched
    /// against each candidate todo line.
    fn todo_pattern(&self) -> &str {
        if self.is_todo_query() {
            let p = self.query_prefixes.todo;
            &self.query[p.len_utf8()..]
        } else {
            ""
        }
    }

    /// The highlighted first `SOURCE_CONTEXT_LINES` lines of `path`,
    /// or `None` if there is nothing to show (missing, empty or
    /// binary file).
    ///
    /// Previews are looked up before every frame, so both outcomes
    /// are remembered until the file or the light/dark theme changes.
    pub(crate) fn file_head_preview(&mut self, path: &std::path::Path) -> Option<&str> {
        /// Plenty for browsing; keeps a long session from growing.
        const MAX_CACHED: usize = 256;

        let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
        let stamp = (meta.modified().ok(), meta.len());
        let key = (path.to_path_buf(), crate::highlight::is_light_theme());
        if self.file_head_cache.get(&key).is_none_or(|head| head.stamp != stamp) {
            let preview = crate::files::read_preview_bytes(path).map(|text| {
                let head = text
                    .lines()
                    .take(SOURCE_CONTEXT_LINES)
                    .collect::<Vec<_>>()
                    .join("\n");
                crate::highlight::highlight_with_bat_auto(&head, &path.to_string_lossy())
                    .unwrap_or(head)
            });
            if self.file_head_cache.len() >= MAX_CACHED {
                self.file_head_cache.clear();
            }
            self.file_head_cache.insert(key.clone(), FileHead { stamp, preview });
        }
        self.file_head_cache.get(&key)?.preview.as_deref()
    }

    /// Show the first lines of `path` as the output of row `idx`.
    /// Leaves the row alone if there is no preview.
    pub(crate) fn show_file_head(&mut self, idx: usize, path: &std::path::Path) {
        let Some(preview) = self.file_head_preview(path).map(str::to_string) else {
            return;
        };
        if let Some(row) = self.merged_rows.get_mut(idx)
            && row.output != preview
        {
            row.output = preview;
        }
    }

    /// Read a whole note file.
    fn read_note_preview(&self, filename: &str) -> String {
        let Some(ref notes_dir) = self.notes_dir else {
            return String::new();
        };
        let path = notes_dir.join(filename);
        if !path.exists() || !path.is_file() {
            return String::new();
        }
        std::fs::read_to_string(&path).unwrap_or_default()
    }

    // `fetch_todos` was extracted to
    // `crate::tui::mode::todo::fetch` (the note_search
    // `search_todos` query + per-row file-mtime enrichment
    // + date-filter post-sort for the `!` mode).
    // The two `App` fields it writes
    // (`notes_date_filter`, status messages via
    // `set_status_message`) are read back by the
    // renderer / status bar; the per-mode free
    // function mutates `app.notes_date_filter` and
    // calls `app.set_status_message` directly so the
    // existing field accessors continue to work.


    // `fetch_file_updated_timestamps` was extracted to
    // `crate::tui::mode::notes::fetch_file_updated_timestamps`
    // (a free function — it has no `self` access — used
    // by `todo::fetch` to populate the per-row `updated`
    // timestamp).


    // `fetch_directories` was extracted to
    // `crate::tui::mode::directories::fetch` (the SQL
    // `SELECT` over unique directories + sessiondirs
    // subdirs + tmux/herdr pane cwd's + substring /
    // fuzzy / regex token filter + canonicalization
    // for the `#` mode). The function is large
    // (700+ lines) but is a single coherent
    // pipeline, so it moves as a unit.


    // `fetch_session_panes` was extracted to
    // `crate::tui::mode::panes::refresh_session_panes`
    // (the lazy multiplexer snapshot that populates
    // `app.session_panes` once per TUI session; called
    // by `panes::fetch` before applying the
    // panes-filter and token filter).


    // `fetch_session_panes_impl` was extracted
    // alongside `fetch_session_panes` (the test-injectable
    // variant that takes `current_pane` directly, used
    // by `refresh_session_panes` and by the panes-mode
    // tests in `panes::tests`).


    /// Return the cached session-panes list,
    /// filtered by the `*`-body substring
    /// filter. Each whitespace-separated token
    /// in the body must appear (case-
    /// insensitive) in the pane's command OR
    /// its cwd (the short `~/x` form), so the
    /// user can narrow by either dimension
    /// (e.g. `*vim` to find panes running vim,
    /// or `*work` to find panes in a
    /// `~/work` subdir). Never touches the
    /// DB and never re-runs `tmux` — it reads
    /// the cached `session_panes` (populated
    /// by `fetch_session_panes`, which
    /// `refresh()` calls before this). An
    /// empty list (no tmux / not in a
    /// session / the only pane is the current
    /// one) is a valid result.
    /// Spawn a background thread to look up each
    /// pane's running-process command line via
    /// `multiplexer::herdr_pane_cmdline`. The
    /// thread sends `(pane_id, cmdline)` pairs
    /// over a channel; the run loop polls the
    /// channel in `process_pane_cmdlines`.
    ///
    /// Only spawned for the herdr backend (the
    /// tmux backend already has the
    /// `current_command` in its snapshot via
    /// `#{pane_current_command}`; no extra
    /// lookup is needed there).
    ///
    /// Cancels any previous in-flight request
    /// before spawning — its results would be
    /// stale (from a previous snapshot).
    ///
    /// `snapshot_id` is stashed on the request
    /// so the App can detect stale results on
    /// receipt (a snapshot that has been
    /// superseded by a newer one between spawn
    /// and receipt).
    fn spawn_pane_cmdlines(&mut self, snapshot_id: u64) {
        // Record that a lookup has been attempted for this snapshot
        // — regardless of the outcome below (non-herdr backend, no
        // pane rows, or an actual spawn) — so `process_pane_cmdlines`'s
        // lazy-spawn check doesn't fire again on every subsequent
        // tick. See the field's doc comment for the "respawned every
        // ~100ms forever" bug this prevents.
        self.pane_cmdlines_spawned_for_snapshot = Some(snapshot_id);
        // Cancel any previous in-flight request.
        if let Some(prev) = self.pane_cmdlines_request.take() {
            prev.cancelled.store(true, Ordering::Relaxed);
        }
        // Only the herdr backend needs the
        // background lookup. The tmux
        // backend's snapshot already carries
        // `current_command` via
        // `#{pane_current_command}`.
        if self.multiplexer.name() != "herdr" {
            return;
        }
        // Collect the pane ids to look up
        // (only `mode == "pane"` rows —
        // workspace headers, sessions, and
        // hosts have no running process).
        let pane_ids: Vec<String> = self
            .session_panes
            .iter()
            .filter(|r| r.mode == "pane")
            .map(|r| r.session_id.clone())
            .collect();
        if pane_ids.is_empty() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_clone = cancelled.clone();
        std::thread::spawn(move || {
            for pane_id in &pane_ids {
                if cancelled_clone.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(cmdline) = crate::multiplexer::herdr_pane_cmdline(pane_id) {
                    if cancelled_clone.load(Ordering::Relaxed) {
                        return;
                    }
                    let _ = tx.send((pane_id.clone(), cmdline));
                }
            }
        });
        self.pane_cmdlines_request = Some(PaneCmdlineRequest {
            receiver: rx,
            cancelled,
            snapshot_id,
        });
    }

    /// Drain the background pane-cmdline channel
    /// and patch the results into
    /// `self.session_panes`. Called from the
    /// run loop tick every ~100ms. Each received
    /// `(pane_id, cmdline)` pair updates the
    /// matching pane row's `command` field in
    /// place (combining the agent name and the
    /// cmdline — same logic the synchronous path
    /// used before this was moved to a
    /// background thread).
    ///
    /// Stale results (from a snapshot that has
    /// been superseded by a newer one) are
    /// discarded — the `snapshot_id` check at
    /// the top of the function guards against
    /// overwriting the new snapshot with old
    /// data.
    ///
    /// When the channel is closed (the thread
    /// finished), the request is taken out of
    /// `pane_cmdlines_request` so the next poll
    /// is a no-op.
    fn process_pane_cmdlines(&mut self) {
        // Lazy spawn: if no lookup is in flight, none has already
        // been spawned for the CURRENT snapshot, we have pane rows,
        // and the backend is herdr, spawn one now. This fires once
        // per snapshot, after the run loop has settled (the multiple
        // `fetch_session_panes_impl` calls during init have all
        // happened), so the snapshot id at spawn time matches the
        // current snapshot — the request survives long enough to
        // deliver results.
        //
        // The `pane_cmdlines_spawned_for_snapshot` check is load-
        // bearing, not just an optimization: without it, a completed
        // lookup clears `pane_cmdlines_request` back to `None`
        // (below), and the very next tick's `is_none()` check would
        // be true again — respawning a full per-pane subprocess
        // round every ~100ms, forever, since the snapshot itself
        // never changes just because the lookup finished. That's
        // what made herdr's `*` panes mode painfully slow over a
        // laggy connection.
        if self.pane_cmdlines_request.is_none()
            && self.pane_cmdlines_spawned_for_snapshot != Some(self.panes_snapshot_id)
            && self.multiplexer.name() == "herdr"
            && self.is_panes_query()
            && self.session_panes.iter().any(|r| r.mode == "pane")
        {
            if self.apply_cached_pane_cmdlines() {
                self.pane_cmdlines_spawned_for_snapshot = Some(self.panes_snapshot_id);
            } else {
                self.spawn_pane_cmdlines(self.panes_snapshot_id);
            }
        }
        let Some(request) = self.pane_cmdlines_request.as_ref() else {
            return;
        };
        // Discard stale results from a
        // superseded snapshot.
        if request.snapshot_id != self.panes_snapshot_id {
            if let Some(req) = self.pane_cmdlines_request.take() {
                req.cancelled.store(true, Ordering::Relaxed);
            }
            return;
        }
        // Drain everything that's ready.
        let mut updates: Vec<(String, String)> = Vec::new();
        loop {
            match request.receiver.try_recv() {
                Ok(pair) => updates.push(pair),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    // Thread finished — take the
                    // request so we stop polling.
                    self.pane_cmdlines_request = None;
                    break;
                }
            }
        }
        if updates.is_empty() {
            return;
        }
        // Patch each update into the matching
        // pane row. The `command` field is what
        // the renderer shows as the row's
        // primary text.
        for (pane_id, cmdline) in &updates {
            self.patch_pane_cmdline(pane_id, cmdline);
        }
        // Re-fetch the panes so the patched
        // `session_panes` values flow into
        // `self.rows` (which `build_merged_rows`
        // reads in panes mode), then rebuild
        // the merged list so the next render
        // picks up the updated `command` fields.
        // Only do this if we're actually in
        // panes mode — otherwise the rebuild
        // is wasted work (and could thrash
        // the main view).
        //
        // The new `self.rows` from `fetch()` has
        // empty `preview` fields (the fetch
        // itself doesn't load any pane
        // content). The previous `self.rows`
        // may have populated `preview` values
        // (written by `panes::ensure_selected_context`
        // when the user selected a row, or by
        // the user re-selecting after a previous
        // read). Without preservation, the
        // rebuild would wipe the previews and
        // the user would see the row's
        // `tab_id` (`row.output`) for one frame
        // (until the next `ensure_selected_context`
        // re-populated) — the "toggling" bug
        // reported alongside the cmdline
        // background-thread feature.
        //
        // Snapshot the old previews by pane_id
        // before the re-fetch, then copy them
        // back onto the matching new rows
        // afterward. Workspace and session rows
        // don't carry previews so they're
        // skipped (their pane_id is empty in
        // our snapshot map, so a `Some("")`
        // entry would be a no-op anyway).
        self.refetch_panes_rows_keep_previews();
    }

    /// How long the background reachability monitor sleeps between full
    /// rounds of pinging every configured host. Short enough that a host
    /// coming back up (or going down) is reflected within a reasonable
    /// wait; long enough that idling in `*` mode doesn't keep spawning a
    /// `ping` subprocess per host every render tick.
    /// Re-run the panes fetch so changed `session_panes` reach
    /// `self.rows` / `self.merged_rows`, keeping the pane previews
    /// already loaded (the fresh rows come back without them, which
    /// would flash the row's tab id for a frame). A no-op outside the
    /// `*` mode.
    fn refetch_panes_rows_keep_previews(&mut self) {
        if !self.is_panes_query() {
            return;
        }
        let mut old_previews: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        for row in &self.rows {
            if let Some(pane) = crate::tui::mode::panes::preview_pane_id(row)
                && !row.preview.is_empty()
            {
                old_previews.insert(pane.to_string(), row.preview.clone());
            }
        }
        self.rows = self.fetch().unwrap_or_default();
        // Restore the previews onto the
        // matching new rows.
        for row in self.rows.iter_mut() {
            if let Some(preview) = crate::tui::mode::panes::preview_pane_id(row)
                .and_then(|pane| old_previews.get(pane))
            {
                row.preview = preview.clone();
            }
        }
        // New sessions can appear above a saved destination. Keep Enter
        // pointing at the selected target, not its former screen position.
        let merged = self.build_merged_rows();
        let selected = self.selected_row().and_then(|old| {
            merged.iter().position(|row| {
                row.mode == old.mode && row.source == old.source
                    && if matches!(old.mode.as_str(), "workspace" | "pane") {
                        row.session_id == old.session_id
                    } else {
                        row.id == old.id
                    }
            })
        });
        self.merged_rows = merged;
        if selected.is_some() {
            self.list_state.select(selected);
        } else {
            self.select_initial_row();
        }
    }

    /// Patch herdr pane cmdlines from the shell server's cached
    /// snapshot into `session_panes`. Returns whether every pane row
    /// got one (then the per-pane background lookup can be skipped).
    fn apply_cached_pane_cmdlines(&mut self) -> bool {
        if self.cached_pane_cmdlines.is_empty() {
            return false;
        }
        let cmdlines = std::mem::take(&mut self.cached_pane_cmdlines);
        let ids: Vec<String> = self
            .session_panes
            .iter()
            .filter(|r| r.mode == "pane")
            .map(|r| r.session_id.clone())
            .collect();
        let mut all = true;
        for id in &ids {
            match cmdlines.get(id) {
                Some(cmd) => self.patch_pane_cmdline(id, cmd),
                None => all = false,
            }
        }
        self.cached_pane_cmdlines = cmdlines;
        self.refetch_panes_rows_keep_previews();
        all
    }

    /// Drain the background live panes fetch started when the `*`
    /// rows were built from the cached snapshot. If the live result
    /// differs, rebuild the panes list from it. Called from the run
    /// loop tick.
    fn process_live_panes(&mut self) {
        let Some(rx) = self.live_panes_request.as_ref() else {
            return;
        };
        let mut changed = false;
        let snapshot = self.pane_snapshot.get_or_insert_default();
        loop {
            match rx.try_recv() {
                Ok(update) => changed |= update.apply(snapshot),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.live_panes_request = None;
                    break;
                }
            }
        }
        if !changed {
            return;
        }
        self.session_panes.clear();
        if self.is_panes_query() {
            crate::tui::mode::panes::refresh_session_panes(self);
            self.refetch_panes_rows_keep_previews();
        }
    }

    /// Drain the background preview reads started by
    /// `panes::ensure_selected_context` and put each text on its
    /// pane's rows. Called from the run loop tick.
    fn process_pane_previews(&mut self) {
        let Some((_, rx)) = self.pane_preview_channel.as_ref() else {
            return;
        };
        let done: Vec<(String, Option<String>)> = rx.try_iter().collect();
        for (pane_id, text) in done {
            self.pane_preview_inflight.remove(&pane_id);
            // The read window counts from when the answer came, so a
            // slow host isn't asked again right away.
            self.pane_preview_cache
                .get_or_insert_with(std::collections::HashMap::new)
                .insert(pane_id.clone(), std::time::Instant::now());
            if let Some(text) = text {
                crate::tui::mode::panes::apply_pane_preview(self, &pane_id, &text);
            }
        }
    }

    const HOST_REACHABILITY_REFRESH_SECS: u64 = 20;

    /// (Re-)spawn the background host-reachability monitor. Cancels any
    /// previous monitor first (its results would belong to a stale host
    /// list). Does nothing if there are no configured hosts — a `# hosts`
    /// section with nothing to ping needs no background work.
    ///
    /// The spawned thread loops forever: ping every host in `host_defs`
    /// order, send each `(name, reachable)` result as soon as it's known,
    /// then sleep `HOST_REACHABILITY_REFRESH_SECS` before the next round.
    /// It only stops when `cancelled` is set or the receiver is dropped
    /// (the `App` itself is dropped, e.g. on exit).
    fn spawn_host_reachability_monitor(&mut self) {
        if let Some(prev) = self.host_reachability_request.take() {
            prev.cancelled.store(true, Ordering::Relaxed);
        }
        if self.host_defs.is_empty() {
            return;
        }
        let targets: Vec<(String, String)> = self
            .host_defs
            .iter()
            .map(|h| {
                let target = if !h.hostname.is_empty() {
                    h.hostname.clone()
                } else {
                    h.host.clone()
                };
                (h.name.clone(), target)
            })
            .collect();
        let names: Vec<String> = targets.iter().map(|(name, _)| name.clone()).collect();
        let (tx, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_clone = cancelled.clone();
        std::thread::spawn(move || {
            loop {
                for (name, target) in &targets {
                    if cancelled_clone.load(Ordering::Relaxed) {
                        return;
                    }
                    let reachable = crate::util::ping_reachable(target);
                    if tx.send((name.clone(), reachable)).is_err() {
                        // Receiver dropped — the App is gone.
                        return;
                    }
                }
                for _ in 0..Self::HOST_REACHABILITY_REFRESH_SECS {
                    if cancelled_clone.load(Ordering::Relaxed) {
                        return;
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            }
        });
        self.host_reachability_request = Some(HostReachabilityRequest {
            receiver: rx,
            cancelled,
            names,
        });
    }

    /// Drain the background reachability channel and (re-)start the
    /// monitor if the live `host_defs` list has changed since it was
    /// spawned (a host was added/removed via the "add entry" dialog, or a
    /// config reload changed the set). Called from the run loop every
    /// tick, same as `process_pane_cmdlines` — unconditional, not gated
    /// on being in `*` mode, so a host that goes down while the user is
    /// elsewhere is still reflected the moment they come back.
    fn process_host_reachability(&mut self) -> bool {
        let current_names: Vec<String> = self.host_defs.iter().map(|h| h.name.clone()).collect();
        let stale = match &self.host_reachability_request {
            None => !current_names.is_empty(),
            Some(req) => req.names != current_names,
        };
        if stale {
            self.spawn_host_reachability_monitor();
        }
        let Some(request) = self.host_reachability_request.as_ref() else {
            return false;
        };
        let mut changed = false;
        loop {
            match request.receiver.try_recv() {
                Ok((name, reachable)) => {
                    changed |= self.host_reachable.insert(name, reachable) != Some(reachable);
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    // Thread exited unexpectedly (it should loop
                    // forever otherwise) — drop the request so the
                    // next poll's staleness check respawns it.
                    self.host_reachability_request = None;
                    break;
                }
            }
        }
        changed
    }

    /// Patch a single `(pane_id, cmdline)`
    /// update from the herdr background
    /// thread into the matching pane row in
    /// `self.session_panes`. Extracted from
    /// `process_pane_cmdlines` so the dedup
    /// logic is unit-testable in isolation
    /// (the background-thread + channel +
    /// snapshot-id machinery is hard to set
    /// up in a test, but the dedup itself is
    /// a 4-line pure function over two
    /// strings and a row).
    ///
    /// The agent is read from
    /// `row.pane_agent` (set once by
    /// `refresh_session_panes_impl` at
    /// row-emission time) — NOT from
    /// `row.command`, which already holds
    /// the previous combined value after
    /// the first patch. Reading
    /// `row.command` was the original bug:
    /// each tick re-concatenated the
    /// previous combined value with the new
    /// cmdline, so a `ssh user@host` pane
    /// ended up showing `ssh user@host ssh
    /// user@host ssh user@host ...` after a
    /// few seconds. The `pane_agent` field
    /// is the load-bearing fix: the patch
    /// is now idempotent across ticks and
    /// only re-runs when the cmdline itself
    /// changes.
    ///
    /// When the agent and the cmdline's
    /// first token match (e.g. agent="pi"
    /// and argv0="pi"), show only the
    /// cmdline (avoids `pi pi`).
    ///
    /// No-op when the pane id doesn't
    /// match any row in `session_panes`
    /// (the row may have been re-fetched
    /// out from under the in-flight
    /// request; the snapshot-id check in
    /// `process_pane_cmdlines` should
    /// already have discarded it, but
    /// belt-and-suspenders here).
    fn patch_pane_cmdline(&mut self, pane_id: &str, cmdline: &str) {
        if let Some(row) = self
            .session_panes
            .iter_mut()
            .find(|r| r.mode == "pane" && r.session_id == pane_id)
        {
            let agent = row.pane_agent.clone();
            let combined = if agent.is_empty() {
                cmdline.to_string()
            } else {
                let cmd_first = cmdline.split_whitespace().next().unwrap_or("");
                if cmd_first.eq_ignore_ascii_case(&agent) {
                    cmdline.to_string()
                } else {
                    format!("{} {}", agent, cmdline)
                }
            };
            row.command = combined;
        }
    }

    // `fetch_panes` was extracted to
    // `crate::tui::mode::panes::fetch` (151 lines, the multiplexer
    // snapshot / panes-filter / token-filter / group-aware filter
    // pipeline). The dispatch in `App::fetch` calls the per-mode
    // function via `ModeKind::Panes`.


    // `fetch_files` was extracted to
    // `crate::tui::mode::files::fetch` (the
    // cached-rows clone is one line; the
    // interesting logic is the background walk
    // that `files_maybe_autocall` →
    // `spawn_files_walk` → `apply_files_walk_update`
    // manages).

    // `fetch_tags` was extracted to
    // `crate::tui::mode::tags::fetch` (the TAGS-file parser +
    // `@lang` filter + token filter for the `$` mode).


    // `ensure_selected_tag_context` was extracted to
    // `crate::tui::mode::tags::ensure_selected_context` (the
    // source-context + CodeGraph-fallback callers/callees
    // overlay for the selected `$`-mode row). The dispatch
    // in the call sites uses the per-mode function directly.

    // `fetch_tags_via_codegraph` was extracted to
    // `crate::tui::mode::tags::fetch_via_codegraph` (the `$`-mode
    // fallback when no TAGS file exists: queries the CodeGraph
    // index and tags the rows with `mode: "tags"` so the
    // existing tags dispatch works unchanged).


    // `fetch_codegraph` was extracted to
    // `crate::tui::mode::codegraph::fetch` (the FTS5 search + result
    // shaping for the `&` mode).


    // `ensure_selected_codegraph_context` was extracted to
    // `crate::tui::mode::codegraph::ensure_selected_context`
    // (the source-context + callers/callees overlay
    // for the selected `&`-mode row). The dispatch
    // in the call sites uses the per-mode function
    // directly.

}

// File-mode helpers (FilesState, walk_dir, IgnoreSet,
// read_preview_bytes, spawn_walk) now live in
// `src/files.rs` and are imported via `crate::files::*`.

impl App {
    /// Look up the cached tmux
    /// window whose `path`
    /// matches `dir` (after
    /// canonicalization) and
    /// return its `pane_id`.
    /// Returns `None` when the
    /// snapshot is empty (never
    /// populated — no `#…`
    /// query yet — or populated
    /// but no window matched).
    ///
    /// Both sides are canonicalised
    /// so the macOS volume-mount
    /// case (the user's logical
    /// `/Users/har/...` vs the
    /// tmux-reported
    /// `/Volumes/HUGE/har/...`)
    /// collapses to a single
    /// match. Without this, a
    /// directory whose only
    /// representation in history
    /// was `/Users/har/Sources/...`
    /// would *never* be flagged as
    /// having an active tmux window,
    /// because tmux reports
    /// `/Volumes/HUGE/har/Sources/...`
    /// for the same physical dir.
    ///
    /// **First match wins**. The
    /// snapshot is sorted in the
    /// order tmux returns it,
    /// which on `list-windows -a`
    /// is window-id order. The
    /// user pressing Enter on a
    /// `T`-marked row goes to
    /// whichever window tmux
    /// reports first — that's
    /// predictable and consistent
    /// with the displayed mark.
    fn directory_tmux_pane_id(&self, dir: &str) -> Option<String> {
        if self.tmux_windows.is_empty() {
            return None;
        }
        // Normalize the
        // DB-side path to a
        // canonical absolute
        // form so it matches
        // the tmux-reported
        // path regardless of
        // how the row is
        // stored.
        //
        // The DB may have:
        // - `~/x` (after
        //   `smarthistory
        //   update` rewrote
        //   it), or
        // - `/Users/har/x` or
        //   `/Volumes/HUGE/har/x`
        //   (when the precmd
        //   hook captured a
        //   fresh row using
        //   the user's logical
        //   form).
        //
        // The tmux side has
        // an absolute path
        // (real filesystem
        // path), which
        // `canonicalize_directory`
        // resolves through
        // any macOS volume
        // mounts.
        //
        // To make the two
        // match, we expand
        // `~/x` using the
        // user's home list
        // (so the DB-side
        // `~/x` becomes
        // `/Users/har/x` or
        // the homemap form)
        // BEFORE calling
        // `canonicalize_directory`
        // — otherwise the
        // canonicalize would
        // fail on `~/x` and
        // fall back to the
        // un-resolved input,
        // which never matches
        // the tmux side. (The
        // homemap form (e.g.
        // `/Volumes/HUGE/har/x`)
        // gets resolved by
        // `canonicalize_directory`
        // to the same physical
        // path tmux reports.)
        let db_normalized = crate::util::normalize_for_compare(dir, &self.home_list);
        self.tmux_windows
            .iter()
            .find(|w| {
                // Both sides go through
                // `normalize_for_compare`
                // (expand `~/` +
                // canonicalize) so a
                // DB row stored as
                // `~/x` and a tmux
                // pane reported as
                // `/Users/.../x`
                // produce the same
                // string and the
                // comparison succeeds.
                // Without the homemap
                // expansion, the
                // canonicalize step
                // would fail on the
                // `~/x` form and the
                // two sides would
                // never agree.
                let tmux_normalized = crate::util::normalize_for_compare(&w.path, &self.home_list);
                tmux_normalized == db_normalized
            })
            .map(|w| w.pane_id.clone())
    }

    // `fetch_tmux_windows` was extracted to
    // `crate::tui::mode::directories::ensure_multiplexer_snapshot`
    // (the lazy population of `app.tmux_windows` from the
    // configured multiplexer backend; called once per
    // directories-mode entry).


    // `fetch_notes` was extracted to
    // `crate::tui::mode::notes::fetch` (the note_search
    // database query + date-filter / token-filter for the
    // `@` mode). The two `App` fields it writes
    // (`notes_date_filter`, `notes_query_error`) are read
    // back by the renderer; the per-mode free function
    // mutates `app.notes_date_filter` directly so the
    // existing field accessors continue to work.


    // `fetch_recent_notes_with_filter` was extracted to
    // `crate::tui::mode::notes::fetch_recent_with_filter`
    // (the no-pattern-all-notes path that the `fetch`
    // dispatch takes when the user types a bare date
    // alias like `@today`).


    /// Recompile the regex from the current query. Called whenever
    /// the query buffer changes. Failures (invalid regex) leave the
    /// previous compiled regex in place so the user can keep typing
    /// without the list flickering empty.
    ///
    /// The query is the post-slash text. Implicit `.*` anchors are
    /// added at both ends unless the user provided an explicit
    /// anchor (`^` at the start, `$` at the end), so a query like
    /// `git commit` behaves as `.*git commit.*` instead of needing
    /// to match from the very first character.
    fn recompile_regex(&mut self) {
        if self.match_algorithm != MatchAlgorithm::Regex {
            self.query_regex = None;
            return;
        }
        let pattern = build_implicit_regex(self.search_body());
        match Regex::new(&pattern) {
            Ok(re) => self.query_regex = Some(re),
            Err(_) => {
                // Leave the previous regex (if any) in place; the
                // user is mid-edit and we'll retry on the next
                // keystroke. This avoids the list briefly going
                // empty for a transient typo like an unbalanced
                // bracket.
            }
        }
    }

    /// Cycle the match algorithm:
    /// Substring → Fuzzy → Regex → Substring.
    /// The query string is NOT modified — the algorithm
    /// is a separate top-level state, not encoded in the
    /// query prefix. This is the key difference from the
    /// old `cycle_search_mode` which swapped the leading
    /// char. `C-f` (default) triggers this.
    ///
    /// JIRA mode (`-` prefix) is exempt — the JQL parser
    /// doesn't benefit from a match-algorithm overlay, and
    /// the user's `@alias` / `field=value` syntax is its
    /// own query language. We still allow the cycle in JIRA
    /// mode (the algorithm is just ignored), so the user's
    /// setting is preserved when they switch back.
    fn cycle_match_algorithm(&mut self) {
        self.match_algorithm = self.match_algorithm.next();
        self.recompile_regex();
        self.refresh();
        self.llm_touch();
    }

    /// Backward-compatibility shim: old callers (tests,
    /// action handlers) used `cycle_search_mode` to toggle
    /// via F3. We now cycle the algorithm instead. The
    /// query string is not modified (no prefix swap).
    fn cycle_search_mode(&mut self) {
        self.cycle_match_algorithm();
    }

    /// Cycle to the next prefix mode. The cycle
    /// order is:
    ///
    /// 1. **No prefix** (history) — the
    ///    default text-search mode.
    /// 2. `+` (output)
    /// 3. `=` (LLM)
    /// 4. `?` (question)
    /// 5. `@` (notes)
    /// 6. `!` (todo)
    /// 7. `#` (directories)
    /// 8. `*` (panes)
    /// 9. `-` (JIRA)
    /// 10. `/` (files)
    /// 11. `$` (tags)
    /// 12. `,` (ag)
    /// 13. **No prefix** (history) — wrap
    ///    back to the start.
    ///
    /// The body of the query (everything
    /// after the current prefix) is
    /// preserved verbatim. So `git status`
    /// → `+git status` →
    /// `=git status` → ...; the user
    /// only changes the leading char
    /// (or removes it on the wrap).
    ///
    /// Custom prefix chars (configured
    /// via `prefix.<mode>=<char>` in the
    /// config file) are honoured: the
    /// cycle walks the *fields* of
    /// `QueryPrefixes`, not the literal
    /// default chars, so a user who has
    /// rebound `prefix.jira=X` still
    /// cycles through their `X` in
    /// the JIRA slot.
    ///
    /// After the cycle, the run-loop
    /// tick sees the new prefix and
    /// fires the per-mode search on
    /// the next iteration (the LLM /
    /// JIRA / files / ag / ag debounces
    /// are all armed by the
    /// `llm_touch()` call below).
    /// The synchronous modes (history,
    /// output, directories, panes,
    /// notes, todos) get an immediate
    /// `refresh()` so the row set is
    /// up-to-date on the same frame.
    ///
    /// Outside of any prefixable state
    /// (e.g. inside the comment
    /// editor or the add-entry
    /// dialog) the action is a
    /// no-op so the key doesn't
    /// interfere with anything
    /// else. The dispatch site
    /// re-checks the state to keep
    /// the contract clear.
    /// Apply a new prefix to the query. The body
    /// (everything after the current prefix, or
    /// the whole query if there is no prefix) is
    /// preserved verbatim. Used by the prefix
    /// picker to commit the selected mode and
    /// by any future caller that needs to swap
    /// the leading char.
    fn apply_prefix(&mut self, new_prefix: Option<char>) {
        // Determine the body:
        // if the query starts with a known
        // prefix char, drop it; otherwise the
        // entire query IS the body.
        let first = self.query.chars().next();
        let has_prefix = first.is_some_and(|c| self.query_prefixes.all_chars().contains(&c));
        let body = if has_prefix {
            self.query.chars().skip(1).collect::<String>()
        } else {
            self.query.clone()
        };
        self.query = match new_prefix {
            Some(c) => format!("{}{}", c, body),
            None => body,
        };
        self.query_cursor = self.query.chars().count();
        self.query_touched = true;
        self.recompile_regex();
        self.llm_touch();
        self.refresh();
        let label = match new_prefix {
            Some(c) => format!("`{}`", c),
            None => "history (no prefix)".to_string(),
        };
        self.set_status_message(format!("prefix: {}", label));
    }

    /// Activate a new prefix, discarding any existing query text
    /// entirely (vs. `apply_prefix`, which preserves the body).
    /// Used exclusively by the meta-prefix mode (`'` + Tab): the
    /// typed `'<name>` text is meta-mode's *own* input, never a
    /// search body the user wants carried into the target mode.
    fn apply_prefix_activate_only(&mut self, new_prefix: Option<char>) {
        self.query = match new_prefix {
            Some(c) => c.to_string(),
            None => String::new(),
        };
        self.query_cursor = self.query.chars().count();
        self.query_touched = true;
        self.recompile_regex();
        self.llm_touch();
        self.refresh();
        let label = match new_prefix {
            Some(c) => format!("`{}`", c),
            None => "history (no prefix)".to_string(),
        };
        self.set_status_message(format!("prefix: {}", label));
    }

    /// Re-arm the LLM auto-call debounce and discard any
    /// in-flight preview that no longer matches the live
    /// description. Called from every user-edit path
    /// (`push_char`, `backspace`, `clear_query`,
    /// `set_search_mode_prefix`).
    ///
    /// Lifecycle:
    /// - When the query is an LLM query, we set
    ///   `llm_debounce_started = Some(Instant::now())` so
    ///   the run-loop tick can count down to a fresh
    ///   `LLM_DEBOUNCE` window. We also clear any existing
    ///   preview so the user doesn't see a stale suggestion
    ///   for a description they no longer have.
    /// - When the query is NOT an LLM query, we clear
    ///   everything: the debounce, the preview, the
    ///   in-flight flag, and the description we last
    ///   fired on. The user has left LLM mode entirely;
    ///   there's nothing for the auto-call path to do
    ///   until they return.
    ///
    /// The function is infallible and never blocks — the
    /// actual HTTP call is deferred to
    /// [`App::llm_maybe_autocall`], which runs on the
    /// run-loop tick.
    fn llm_touch(&mut self) {
        if self.is_llm_query() {
            self.llm_debounce_started = Some(std::time::Instant::now());
            // The user has just edited the description.
            // Any previously-shown preview is now stale:
            // the next auto-call will overwrite it. We
            // also discard the in-flight flag so the
            // returned preview (if any arrives after
            // this point) is checked against the new
            // description.
            if self.llm_preview.is_some() {
                self.llm_preview = None;
                self.llm_preview_description = None;
                // Re-render with the preview removed.
                self.refresh();
            }
        } else {
            // The user has left LLM mode (e.g. backspaced
            // the `=` or replaced the query entirely). Reset
            // all debounce state so the next LLM session
            // starts from a clean slate.
            self.llm_debounce_started = None;
            self.llm_in_flight = false;
            // Nobody is waiting for a pending suggestion any more.
            if let Some(request) = self
                .llm_request
                .take_if(|r| matches!(r.request_type, LlmRequestType::Preview { .. }))
            {
                request.cancelled.store(true, Ordering::Relaxed);
            }
            self.llm_preview = None;
            self.llm_preview_description = None;
        }
        // Arm/clear the JIRA search debounce on the same
        // edit edges. `jira_touch` is a no-op outside `-`
        // mode, so co-locating it here means every existing
        // `llm_touch()` call site (push_char, backspace,
        // set_search_mode_prefix, etc.) also drives JIRA
        // search-as-you-type without needing a parallel
        // pass of edits.
        self.jira_touch();
        // Same co-location for the files-mode
        // walk debounce. `files_touch` is a
        // no-op outside `/` mode, so putting
        // it here means every edit path also
        // drives files search-as-you-type.
        self.files_touch();
        // Same co-location for the ag-mode
        // search debounce. `ag_touch` is a
        // no-op outside `,` mode.
        self.ag_touch();
        // Same co-location for the segments-mode
        // search debounce. `segments_touch` is a
        // no-op outside `:` mode.
        self.segments_touch();
        // Same co-location for the similar-mode
        // search debounce. `similar_touch` is a
        // no-op outside `"` mode.
        self.similar_touch();
        // Same co-location for the paperless-mode
        // search debounce. `paperless_touch` is a
        // no-op outside `<` mode.
        self.paperless_touch();
        // Same co-location for the browser-mode
        // search debounce. `browser_touch` is a
        // no-op outside `^` mode.
        self.browser_touch();
    }

    /// Fire the per-mode search immediately on a
    /// text change. The user reported that the
    /// JIRA search "sometimes isn't executed";
    /// for non-JIRA modes, the corresponding
    /// complaint is "the search lags my
    /// typing". This helper is the
    /// non-JIRA counterpart to the JIRA
    /// debounce/idle/space-trigger paths: every
    /// text-mutating action (push_char,
    /// backspace, delete_word_backward, tab
    /// completion, etc.) calls into here so the
    /// visible result list updates on the same
    /// frame as the keystroke.
    ///
    /// Behaviour by mode:
    ///
    /// - **JIRA (`-`)**: no-op. The JIRA
    ///   mode has its own dual-timer debounce
    ///   (400ms fast + 3s idle safety-net)
    ///   and the space trigger. Those
    ///   paths are driven by
    ///   `jira_touch()` and the
    ///   space-key code in
    ///   `push_char()`; mixing in a
    ///   per-keystroke fire would
    ///   defeat the debounce and
    ///   re-introduce the JIRA-server
    ///   spam the debounce was
    ///   designed to prevent.
    ///
    /// - **LLM (`=`)**: refresh the list of
    ///   earlier LLM queries only. The
    ///   suggestion itself is requested by
    ///   `llm_maybe_autocall` once typing
    ///   pauses for `LLM_DEBOUNCE`.
    ///
    /// - **All other modes** (SESS,
    ///   DIR, GLOBAL, STATS,
    ///   panes `*`, directories
    ///   `#`, symbols `$`,
    ///   todos `!`, notes `@`,
    ///   tags `$`, ag `,`,
    ///   files `/`): call
    ///   `self.refresh()` so the
    ///   row set is re-fetched
    ///   immediately. The
    ///   fetch is a synchronous
    ///   SQL query (or in the
    ///   case of files/ag, an
    ///   in-process walk) —
    ///   fast enough that a
    ///   per-keystroke fire is
    ///   well within the TUI's
    ///   frame budget. Empty
    ///   queries bail out
    ///   without firing (no
    ///   point re-fetching
    ///   the same all-rows
    ///   result set the user
    ///   just had before
    ///   they cleared the
    ///   box).
    ///
    /// Note: this method is
    /// intentionally a no-op when
    /// the comment editor or the
    /// add-entry dialog is open
    /// (those manage their own
    /// text and have their own
    /// refresh paths). The caller
    /// — `push_char` /
    /// `backspace` etc. —
    /// already short-circuits
    /// to the comment buffer
    /// in that case, so by the
    /// time we get here the
    /// query is the live
    /// field.
    fn trigger_text_change_search(&mut self) {
        // JIRA has its own
        // debounce/idle/space
        // machinery. But on the
        // FIRST entry into JIRA
        // mode (no search has
        // ever fired AND the query
        // body is empty — the user
        // just typed `-`), fire
        // immediately so the user
        // sees a results list the
        // moment they enter `-`
        // mode, not after the 400ms
        // debounce. Subsequent
        // keystrokes (which add a
        // non-empty body) use the
        // normal debounce.
        if self.is_jira_query() {
            if self.jira_last_jql.is_none()
                && self.jira_pattern().trim().is_empty()
            {
                let past = std::time::Instant::now()
                    - JIRA_DEBOUNCE
                    - std::time::Duration::from_millis(50);
                self.jira_debounce_started = Some(past);
                self.jira_idle_started = Some(past);
                self.jira_maybe_autocall();
            }
            return;
        }
        // No query -> no search
        // (an empty body in
        // most modes just
        // shows the all-rows
        // list, which is
        // already the visible
        // state).
        if self.query.is_empty() {
            return;
        }
        // Pasted text: one search for the whole batch. Not in the
        // panes view, where a typed character can be a shortcut that
        // acts on the rows as filtered so far.
        if self.more_input_queued && !self.is_panes_query() {
            self.search_deferred = true;
            return;
        }
        // Synchronous modes
        // (SESS, DIR, GLOBAL,
        // STATS, panes,
        // directories,
        // symbols, todos,
        // notes, tags, ag,
        // files): refresh
        // immediately.
        //
        // `refresh()` is a
        // no-op on the
        // result set when the
        // query hasn't
        // changed in a way
        // that affects the
        // fetch; calling it
        // on every keystroke
        // is therefore
        // cheap (the SQL
        // query plan is
        // cached) and
        // gives the user
        // instant feedback.
        self.refresh();
    }

    /// Run the search `trigger_text_change_search` put off, if any.
    fn run_deferred_search(&mut self) {
        if std::mem::take(&mut self.search_deferred) {
            self.refresh();
        }
    }

    /// Refresh after a deletion in the cases where the
    /// `trigger_text_change_search` that follows doesn't: an empty
    /// query and JIRA mode. Refreshing in both places would fetch
    /// the rows twice per key.
    fn refresh_unless_search_follows(&mut self) {
        if self.query.is_empty() || self.is_jira_query() {
            self.refresh();
        }
    }

    /// Construct the virtual preview row used to display the
    /// most-recent auto-call result. Returns `None` when no
    /// preview is active. Called from
    /// [`App::build_merged_rows`] so the preview appears at
    /// the top of the merged list (newest-first) while the
    /// user is composing the LLM query.
    ///
    /// The synthetic row uses:
    /// - `id = -1` (real history ids are positive — the
    ///   negative value lets render code mark the row as a
    ///   preview without a separate boolean field).
    /// - `command = "=" + <user's description>` (the query text).
    /// - `output = <LLM response>` (the generated command).
    /// - `comment = <LLM response>` so the preview is
    ///   self-documenting.
    /// - `exit_code = -1` (the same sentinel used for
    ///   newly-inserted LLM-generated rows; signals
    ///   "never executed" to render code).
    /// - `timestamp = now` so the preview sorts at the very
    ///   top of the merged list.
    fn llm_preview_row(&self) -> Option<HistoryRow> {
        self.llm_preview.clone()
    }

    /// Spawn a background thread to make an LLM request.
    /// Returns immediately; the result is processed by the
    /// run loop when it arrives. Sets `llm_in_flight` and
    /// stores the `LlmRequest` so the run loop can poll it
    /// and the user can cancel it.
    fn spawn_llm_request(&mut self, request_type: LlmRequestType, prompt: String) {
        // If we have an LLM client but no config (e.g. in tests with FakeLlm),
        // process the request synchronously using the appropriate method.
        if self.llm_config.is_none() {
            if let Some(ref llm) = self.llm {
                let result = match &request_type {
                    LlmRequestType::Generate { .. } | LlmRequestType::Preview { .. } => {
                        llm.generate(&prompt)
                    }
                    LlmRequestType::Describe { command } => llm.describe(command),
                    LlmRequestType::Correct { original_command } => llm.correct(original_command),
                    LlmRequestType::Question { question, context } => {
                        llm.question(question, context.as_ref())
                    }
                };
                let request = LlmRequest {
                    request_type,
                    receiver: mpsc::channel().1,
                    cancelled: Arc::new(AtomicBool::new(false)),
                };
                self.process_llm_result(request, result);
            } else {
                self.set_status_message(crate::llm::LlmError::NotConfigured.to_string());
            }
            return;
        }

        let Some(ref cfg) = self.llm_config else {
            self.set_status_message(crate::llm::LlmError::NotConfigured.to_string());
            return;
        };
        let cfg = cfg.clone();
        let (tx, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_clone = cancelled.clone();

        std::thread::spawn(move || {
            let client = crate::llm::OllamaClient::new(&cfg);
            let result = client.prompt(&prompt);
            // Check if cancelled before sending the result
            if !cancelled_clone.load(Ordering::Relaxed) {
                let _ = tx.send(result);
            }
        });

        self.llm_in_flight = true;
        // Nobody asked for a preview, so don't announce it.
        if !matches!(request_type, LlmRequestType::Preview { .. }) {
            self.set_status_message("LLM request in progress…".to_string());
        }
        self.llm_request = Some(LlmRequest {
            request_type,
            receiver: rx,
            cancelled,
        });
    }

    /// Drive the LLM auto-call debounce. Called from the
    /// run-loop tick (every ~100ms when no input is
    /// available). Fires a single LLM call when all of the
    /// following are true:
    ///
    /// 1. The query is an LLM query (`=` prefix).
    /// 2. The description is non-empty (no point calling
    ///    the model for "=").
    /// 3. A debounce timer is armed and at least
    ///    [`LLM_DEBOUNCE`] has elapsed since the last
    ///    `llm_touch`.
    /// 4. No LLM call is currently in flight.
    /// 5. The LLM client is configured.
    /// 6. The live description differs from the
    ///    description the last preview was generated for
    ///    (avoids re-firing the same call repeatedly when
    ///    the user pauses but the suggestion is already on
    ///    screen).
    ///
    /// Returns immediately when the conditions aren't met.
    /// The HTTP call runs on a background thread; the run loop
    /// hands its result to `show_llm_preview`. At most one
    /// preview request runs at a time: if the description
    /// changes meanwhile, the next one starts when it returns.
    fn llm_maybe_autocall(&mut self) {
        if !self.is_llm_query() {
            return;
        }
        let prefix = self.query_prefixes.llm;
        let description = self.query[prefix.len_utf8()..].trim().to_string();
        if description.is_empty() {
            return;
        }
        // No client configured. The user is composing an
        // LLM query without having set `ollama.url` /
        // `ollama.model` — we silently do nothing on the
        // auto-call path. The status-message they get when
        // they press Enter (via `run_llm_query`) is
        // sufficient feedback.
        if self.llm.is_none() {
            return;
        }
        // Already firing; let the current call complete.
        if self.llm_in_flight || self.llm_request.is_some() {
            return;
        }
        // Debounce window hasn't elapsed yet.
        let Some(started) = self.llm_debounce_started else {
            return;
        };
        if started.elapsed() < LLM_DEBOUNCE {
            return;
        }
        // Already have a fresh preview for this exact
        // description — don't fire a second call until
        // the user actually changes something.
        if self.llm_preview_description.as_deref() == Some(&description) {
            return;
        }
        // Disarm, so a failed call isn't repeated until the next
        // edit arms the debounce again.
        self.llm_debounce_started = None;
        let prompt = crate::llm::build_prompt(&description);
        self.spawn_llm_request(LlmRequestType::Preview { description }, prompt);
    }

    /// Show a finished automatic suggestion as the preview row.
    /// Failures and results for a description the user has since
    /// edited are dropped without a message.
    fn show_llm_preview(
        &mut self,
        fired_description: String,
        result: Result<String, crate::llm::LlmError>,
    ) {
        if !self.is_llm_query() || self.llm_pattern().trim() != fired_description {
            return;
        }
        let Some(command) = result.ok().and_then(|raw| crate::llm::sanitize_command(&raw)) else {
            return;
        };
        // Build the synthetic preview row. The id is a
        // negative sentinel so render code can mark it.
        // The command is the user's description (with = prefix),
        // and the output is the LLM-generated command.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let preview = HistoryRow {
            id: -1,
            command: format!("{}{}", self.query_prefixes.llm, fired_description),
            directory: std::env::var("PWD").unwrap_or_default(),
            session_id: std::env::var("SMART_HISTORY_SESSION").unwrap_or_default(),
            exit_code: -1,
            timestamp: now,
            comment: command.clone(),
            output: command,
            mode: "llm".to_string(),
            source: String::new(),

            ..Default::default()
        };
        self.llm_preview = Some(preview);
        self.llm_preview_description = Some(fired_description);
        // `run_llm_query` reuses the preview for a while from here.
        self.llm_debounce_started = Some(std::time::Instant::now());
        // The preview is inserted above the other rows. Someone who
        // has moved to an older row meanwhile must stay on it.
        let selected_id = match self.list_state.selected() {
            Some(idx) if idx > 0 => self.merged_rows.get(idx).map(|row| row.id),
            _ => None,
        };
        self.refresh();
        if let Some(idx) =
            selected_id.and_then(|id| self.merged_rows.iter().position(|row| row.id == id))
        {
            self.list_state.select(Some(idx));
            crate::tui::mode::ensure_selected_context(self);
        }
    }

    /// Cancel the LLM request in flight, if any. Returns whether the
    /// user knows about it. An automatic suggestion is dropped without
    /// a word, and the key that cancelled it still does its own job.
    fn cancel_llm_request(&mut self) -> bool {
        let Some(request) = self.llm_request.take() else {
            return false;
        };
        request.cancelled.store(true, Ordering::Relaxed);
        self.llm_in_flight = false;
        // Otherwise the next tick would ask for the preview again.
        self.llm_debounce_started = None;
        if matches!(request.request_type, LlmRequestType::Preview { .. }) {
            return false;
        }
        self.set_status_message("LLM request cancelled".to_string());
        true
    }

    /// Toggle between the active color scheme
    /// (light / dark) and the OTHER one. The
    /// "active" scheme defaults to `Dark` and
    /// carries over from the previous TUI
    /// invocation via the session file's
    /// `colorscheme=` line; the "other" scheme is
    /// its complement. After toggling, the TUI
    /// re-resolves the theme from the config file
    /// (`theme.<scheme>=<slug>` first, then
    /// `theme.<other-scheme>=<slug>`, then the
    /// session file's `theme=` line, then
    /// `SelectedTheme::None`) and re-installs the
    /// palette so the change is visible on the next
    /// frame.
    ///
    /// Behaviour:
    ///
    /// - The toggle re-reads the config file via
    ///   `Config::load()` so the just-toggled
    ///   scheme's `theme.<scheme>=<slug>` value
    ///   is picked up. A user with
    ///   `theme.light=catppuccin-latte
    ///   theme.dark=dracula` on the dark default
    ///   starts with `dracula`; pressing `C-l`
    ///   swaps the active scheme to `Light`,
    ///   re-resolves to `catppuccin-latte`, and
    ///   installs it. Pressing `C-l` again swaps
    ///   back to `Dark` and re-resolves to
    ///   `dracula`.
    /// - A status message confirms the swap so
    ///   the user always knows which scheme is
    ///   now active (the status bar also shows
    ///   the active scheme next to the theme
    ///   name; both update in lockstep).
    /// - The new active scheme is persisted to
    ///   the session file's `colorscheme=` line
    ///   on exit, so it carries over to the next
    ///   TUI launch. This does NOT write to the
    ///   config file: the `theme.<scheme>=<slug>`
    ///   values are set when the user picks a
    ///   specific theme from the in-TUI picker
    ///   (see `App::close_theme_picker_commit`).
    ///   `ToggleColorScheme` is a faster
    ///   "swap the active scheme" shortcut for
    ///   users who already have both schemes
    ///   configured; the picker is the right
    ///   tool for picking a new theme.
    fn toggle_color_scheme(&mut self) {
        let new_scheme = self.detected_scheme.other();
        self.detected_scheme = new_scheme;
        // Re-resolve the theme against the new
        // scheme. The lookup chain is the same as
        // `run_tui_to_stdout`'s startup path:
        // `theme.<new>=` first, then
        // `theme.<other>=` as a fallback, then
        // the session file's `theme=`, then
        // `SelectedTheme::None`.
        let cfg = crate::Config::load();
        let new_theme = cfg
            .theme_for(new_scheme)
            .map(crate::tui::theme::SelectedTheme::from_slug)
            .or_else(|| {
                // The session file is the
                // next-priority hint. The
                // run_loop saves it on exit
                // and reloads it on the next
                // TUI launch — but it's
                // not loaded at this point in
                // the run, so we fall back
                // to the current `self.theme`
                // (the user's in-memory pick)
                // if there's no per-scheme
                // value. This is the same
                // policy as the startup
                // loader.
                crate::tui::TuiSession::load_or_default()
                    .theme
                    .as_deref()
                    .map(crate::tui::theme::SelectedTheme::from_slug)
            })
            .unwrap_or(self.theme);
        self.theme = new_theme;
        install_palette(self.theme);
        self.set_status_message(format!(
            "switched to {} scheme (theme: {})",
            new_scheme.label(),
            self.theme.display_name()
        ));
    }

    /// Return true if the given text matches the current query:
    /// either the plain-text substring search (multi-word, AND),
    /// the compiled regex when the query starts with `/`, a
    /// fuzzy subsequence match (multi-word, AND) when the query
    /// starts with `?`, or a plain substring search against the
    /// output body when the query starts with `+`.
    fn query_matches_text(&self, text: &str) -> bool {
        let body = self.search_body();
        if body.is_empty() {
            return true;
        }
        let case_sensitive = self.is_case_sensitive();
        match self.match_algorithm {
            MatchAlgorithm::Regex => {
                if let Some(ref re) = self.query_regex {
                    return re.is_match(text);
                }
                // Regex mode but no valid compiled regex yet — treat
                // the body as a literal pattern so the user sees at
                // least the matches that contain it.
                if case_sensitive {
                    text.contains(body)
                } else {
                    text.to_lowercase().contains(&body.to_lowercase())
                }
            }
            MatchAlgorithm::Fuzzy => {
                // Fuzzy search: every whitespace-separated word in the
                // body must be a fuzzy subsequence of the text.
                if case_sensitive {
                    body.split_whitespace().all(|term| fuzzy_match(term, text))
                } else {
                    // Case-insensitive: lower-case both sides
                    // before the subsequence check.
                    let lc_text = text.to_lowercase();
                    body.split_whitespace()
                        .all(|term| fuzzy_match(&term.to_lowercase(), &lc_text))
                }
            }
            MatchAlgorithm::Substring => {
                // Plain text: every whitespace-separated word must
                // appear. Case-sensitive when the body has
                // uppercase, case-insensitive otherwise.
                if case_sensitive {
                    text.split_whitespace().all(|_| true) // handled below
                        && body
                            .split_whitespace()
                            .all(|w| text.contains(w))
                } else {
                    let lower = text.to_lowercase();
                    body.split_whitespace()
                        .all(|w| lower.contains(&w.to_lowercase()))
                }
            }
        }
    }
}

/// Wrap `pattern` with implicit `.*` anchors unless the user
/// already provided an explicit anchor (`^` at the start, `$` at
/// the end). This means `/git commit/` matches any command that
/// contains `git commit` (i.e. behaves as `/.*git commit.*/`),
/// while `/^git commit/` still only matches commands that start
/// with `git commit`, and `/git commit$/` only matches commands
/// that end with `git commit`.
fn build_implicit_regex(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len() + 4);
    if !pattern.starts_with('^') {
        out.push_str(".*");
    }
    out.push_str(pattern);
    if !pattern.ends_with('$') {
        out.push_str(".*");
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ConfirmMode {
    DeleteSelected,
    DeleteMatching,
    /// Delete ALL history entries in the selected
    /// directory (directory mode only). The count is
    /// pre-computed when the dialog opens so the
    /// confirmation message can show it.
    DeleteDirectory {
        directory: String,
        count: usize,
    },
    /// Remove a `|` (source) row from the list. The directory itself
    /// and its command history are left alone.
    DeleteSource {
        path: String,
    },
    /// Delete every marked row (`Action::BulkDeleteMarked`). The
    /// count is pre-computed when the dialog opens (same pattern
    /// as `DeleteDirectory`) so the confirmation message can show
    /// it without re-reading `app.marked_ids` at render time.
    DeleteMarked {
        count: usize,
    },
    /// Remove a `;` (worktree) row via `git worktree remove`
    /// (`Action::DisposeWorktree`). `dirty`/`unpushed` are
    /// pre-computed when the dialog opens (same pattern as
    /// `DeleteDirectory`'s `count`) so the confirmation message can
    /// warn about them without re-running `git` at render time.
    DisposeWorktree {
        repo_root: std::path::PathBuf,
        path: String,
        label: String,
        dirty: bool,
        unpushed: crate::tui::mode::worktree::WorktreeUnpushedStatus,
    },
}

/// The small, fixed set of signals the `%` (processes) mode
/// confirmation dialog cycles through — deliberately NOT
/// `sysinfo::Signal` (32 variants, most meaningless here); this
/// keeps Tab/Shift-Tab cycling through exactly the 4 signals the
/// feature asked for, in a fixed order, defaulting to `Term`
/// (SIGTERM).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProcessSignal {
    Term,
    Kill,
    Hup,
    Int,
}

impl ProcessSignal {
    fn label(self) -> &'static str {
        match self {
            ProcessSignal::Term => "SIGTERM",
            ProcessSignal::Kill => "SIGKILL",
            ProcessSignal::Hup => "SIGHUP",
            ProcessSignal::Int => "SIGINT",
        }
    }

    fn next(self) -> Self {
        match self {
            ProcessSignal::Term => ProcessSignal::Kill,
            ProcessSignal::Kill => ProcessSignal::Hup,
            ProcessSignal::Hup => ProcessSignal::Int,
            ProcessSignal::Int => ProcessSignal::Term,
        }
    }

    fn prev(self) -> Self {
        match self {
            ProcessSignal::Term => ProcessSignal::Int,
            ProcessSignal::Int => ProcessSignal::Hup,
            ProcessSignal::Hup => ProcessSignal::Kill,
            ProcessSignal::Kill => ProcessSignal::Term,
        }
    }

    fn to_sysinfo(self) -> sysinfo::Signal {
        match self {
            ProcessSignal::Term => sysinfo::Signal::Term,
            ProcessSignal::Kill => sysinfo::Signal::Kill,
            ProcessSignal::Hup => sysinfo::Signal::Hangup,
            ProcessSignal::Int => sysinfo::Signal::Interrupt,
        }
    }
}

/// State for the `%` (processes) mode signal-confirmation dialog,
/// opened by `App::stage_process_signal_prompt` (`src/tui/actions.rs`)
/// when Enter is pressed on a process row. A parallel field to
/// `confirm_delete` rather than a `ConfirmMode` variant — see the
/// design note on `App::confirm_signal` for why.
pub(crate) struct SignalConfirm {
    pub(crate) pid: i64,
    /// Display name of the process (`row.command`), frozen at
    /// dialog-open time so it doesn't change if the row list
    /// refreshes while the dialog is open.
    pub(crate) name: String,
    /// The signal to send if confirmed. Defaults to `Term`;
    /// Tab/Shift-Tab cycle it in `handle_confirm_signal_key`.
    pub(crate) signal: ProcessSignal,
}

/// State for the captured-output overlay: the captured text plus a
/// scroll offset (number of lines scrolled past the top).
struct OutputView {
    text: String,
    scroll: usize,
}

/// State for the LLM "describe what this command does"
/// overlay. Mirrors the captured-output overlay in
/// shape (a piece of text + a scroll offset) but is
/// driven by an LLM call rather than by the captured
/// stdout of a history row.
///
/// `command` is the row's command — kept here so the
/// overlay title can show "Describe: <command>" even
/// after the user has navigated away from the row in
/// the history list (and so the LLM prompt that
/// generated `text` is reconstructable from the
/// overlay's own state).
///
/// `text` is the LLM's raw response. We don't run it
/// through any sanitizer the way `run_llm_query` does
/// (the `sanitize_command` step would be wrong here —
/// the response is *prose*, not a command) — but we
/// still trim leading/trailing whitespace so the
/// rendered text doesn't have stray newlines around
/// it.
struct DescribeView {
    /// The command that was described.
    command: String,
    /// The LLM's response (a short prose description).
    text: String,
    /// Scroll offset (lines past the top of the
    /// rendered text). Most responses are at most
    /// four sentences and fit on a single screen,
    /// but the scroll handles longer outputs and
    /// small terminal heights.
    scroll: usize,
}

/// State for the LLM "correct this command" modal
/// overlay. Shown after the LLM has returned a
/// candidate corrected command; the user reviews
/// and either accepts (Enter) or cancels (Esc).
///
/// The shape is similar to `DescribeView` but the
/// two fields (`original_command` and
/// `corrected_command`) have different roles:
/// `original` is read-only (it's the row the user
/// had selected), and `corrected` is what the LLM
/// produced. Pressing Enter stages `corrected` as
/// the next selection (and writes it to the
/// history table with `original` as the comment
/// for traceability), pressing Esc just closes the
/// overlay.
///
/// We don't store a "loading" flag here the way we
/// could: the LLM call happens synchronously
/// inside `start_correct`, and the overlay only
/// exists once the response is in hand. This
/// matches the `start_describe` design.
struct CorrectView {
    /// The original (possibly malformed) command
    /// the user had selected. Shown for context so
    /// the user can see what was being fixed.
    original_command: String,
    /// The LLM's corrected version of the command.
    /// The user reviews this and presses Enter to
    /// stage it for execution, or Esc to cancel.
    corrected_command: String,
}

/// State for the general question overlay (prefixed with `?`).
/// Mirrors the describe overlay in shape (a piece of text +
/// a scroll offset) but is driven by the user's question.
///
/// `question` is the user's original question — kept here so the
/// overlay title can show "Question: <question>".
///
/// `text` is the LLM's answer (at most 4 sentences). We don't
/// run it through any sanitizer — the response is *prose*,
/// not a command — but we still trim leading/trailing whitespace.
struct QuestionView {
    /// The question that was asked (prefixed with `?`).
    question: String,
    /// The LLM's answer (at most 4 sentences of plain prose).
    text: String,
    /// Scroll offset (lines past the top of the rendered text).
    scroll: usize,
}

/// The type of LLM request that is currently in flight.
/// Each variant carries the data needed to process the
/// response once it arrives.
enum LlmRequestType {
    /// A `=...` command generation request.
    Generate { description: String },
    /// The automatic suggestion for a `=...` query, requested
    /// when typing pauses. Shown as a preview row, never run or
    /// stored, and its errors stay silent.
    Preview { description: String },
    /// A `Ctrl-K` describe request.
    Describe { command: String },
    /// A `Ctrl-T` correct request.
    Correct { original_command: String },
    /// A `%...` general question request. `context` is the
    /// last command run in the session, if any (see
    /// `crate::llm::LastCommandContext`) — carried on the
    /// request so the synchronous fallback path (used by
    /// `FakeLlm` in tests, and whenever no real ollama
    /// config is present) can rebuild the same
    /// context-aware prompt the threaded path already
    /// baked into `prompt` at spawn time.
    Question {
        question: String,
        context: Option<crate::llm::LastCommandContext>,
    },
}

/// A cached file preview, valid while the file's modification time
/// and size stay the same.
struct FileHead {
    stamp: (Option<std::time::SystemTime>, u64),
    /// `None` when the file has nothing to preview.
    preview: Option<String>,
}

/// An in-flight LLM request. The receiver is polled by the
/// run loop; when a result arrives, it is processed according
/// to `request_type`. The `cancelled` flag is set by the
/// run loop when the user presses Ctrl+C (or the Cancel action)
/// while a request is in flight.
struct LlmRequest {
    request_type: LlmRequestType,
    receiver: mpsc::Receiver<Result<String, crate::llm::LlmError>>,
    cancelled: Arc<AtomicBool>,
}

/// An in-flight pane-cmdline lookup request.
/// Spawned by `App::spawn_pane_cmdlines` when
/// the `*`-mode panes view is populated. The
/// background thread calls
/// `multiplexer::herdr_pane_cmdline` for each
/// pane in the snapshot and streams results
/// back over the channel; the run loop polls
/// them in `process_pane_cmdlines`.
///
/// The result is `Vec<(pane_id, cmdline)>` —
/// one entry per pane whose cmdline was
/// successfully looked up. Panes whose lookup
/// fails (or whose `process-info` returns no
/// foreground process) are simply absent
/// from the result; the row keeps its initial
/// agent-name display.
///
/// The `snapshot_id` tracks which snapshot
/// the request belongs to, so a stale result
/// from a superseded snapshot (the user
/// refreshed the panes view while a previous
/// lookup was in flight) is discarded rather
/// than overwriting the new snapshot.
struct PaneCmdlineRequest {
    receiver: mpsc::Receiver<(String, String)>,
    cancelled: Arc<AtomicBool>,
    /// Monotonic counter incremented on each
    /// `fetch_session_panes_impl` call. The
    /// spawned thread stashes the counter at
    /// spawn time; the App checks it on
    /// receipt to detect stale results.
    snapshot_id: u64,
}

/// The background ICMP reachability monitor for configured hosts. Spawned
/// by `App::spawn_host_reachability_monitor` and polled by the run loop
/// in `process_host_reachability`.
///
/// Unlike `PaneCmdlineRequest` (a one-shot lookup per snapshot), this
/// thread loops forever: it pings every host in `names`' order, sends
/// each `(name, reachable)` result over the channel as soon as it's
/// known, then sleeps before starting the next round. `process_host_
/// reachability` restarts the monitor (cancelling this one) whenever the
/// live `host_defs` list no longer matches `names` — e.g. after the user
/// adds a host via the "add entry" dialog.
struct HostReachabilityRequest {
    receiver: mpsc::Receiver<(String, bool)>,
    cancelled: Arc<AtomicBool>,
    /// The host names (`HostDef::name`) this monitor is covering, in
    /// ping order. Compared against the live `host_defs` list on each
    /// poll to detect a stale monitor.
    names: Vec<String>,
}



/// State for the help overlay. Just a scroll offset; the help text
/// is computed from the live app state on each render so the
/// "current settings" section is always accurate.
struct HelpView {
    scroll: usize,
}

/// State for the prefix query-syntax help overlay
/// ([`Action::PrefixHelp`], default `F3`) — a sibling of `HelpView`
/// covering QUERY SYNTAX (`#tag`, `[[link]]`, `!!type`, ...) rather
/// than keyboard shortcuts.
struct PrefixHelpView {
    scroll: usize,
    /// `None` = the general overview (one line per prefix, shown
    /// when no prefix mode is active and the picker isn't open).
    mode: Option<crate::tui::mode::ModeKind>,
}

/// State for the command-palette overlay. The user types into
/// `query` to filter the action list; `selected` is the index of
/// the currently-highlighted action (relative to the filtered
/// list). Pressing Enter runs the highlighted action; Esc closes
/// the overlay; arrows navigate.
struct CommandMenu {
    query: String,
    selected: usize,
    /// The full ordered list of actions shown in the palette. We
    /// snapshot this when the menu opens so the displayed order
    /// stays stable while the user types.
    actions: Vec<Action>,
    /// Whether the user has typed anything. Once true, the first
    /// character no longer replaces a cached query — same
    /// behavior as the main search box.
    touched: bool,
}

impl CommandMenu {
    /// `recent` is `App::command_menu_recent` — actions previously run
    /// from THIS palette, most-recent-first (deduplicated). The
    /// displayed list starts with `recent` in that order, then every
    /// other action in `ALL_ACTIONS`' declaration order — so an action
    /// you've picked before rises to the top, and everything else keeps
    /// a stable, predictable fallback order instead of jumping around.
    /// `command_menu_always_last` actions sink to the bottom of the list
    /// regardless of recency — they're the palette's own housekeeping
    /// keys (`Cancel`, `ClearQuery`, `Run`) and raw query-cursor editing
    /// (`MoveCursorLeft`/`Home`/`Backspace`/etc.), not things anyone
    /// browses the palette looking for.
    fn new(recent: &[Action]) -> Self {
        let mut actions: Vec<Action> = recent.to_vec();
        for action in ALL_ACTIONS {
            if !actions.contains(action) {
                actions.push(*action);
            }
        }
        let (normal, always_last): (Vec<Action>, Vec<Action>) =
            actions.into_iter().partition(|a| !command_menu_always_last(*a));
        let actions: Vec<Action> = normal.into_iter().chain(always_last).collect();
        CommandMenu {
            query: String::new(),
            selected: 0,
            actions,
            touched: false,
        }
    }

    /// Return the indices (into `self.actions`) of the actions that
    /// match `query`. Matching is case-insensitive substring AND
    /// across words, against either the action's display name or
    /// its `config_key`. Empty query returns every action.
    fn filtered_indices(&self) -> Vec<usize> {
        if self.query.is_empty() {
            return (0..self.actions.len()).collect();
        }
        let q = self.query.to_lowercase();
        let words: Vec<&str> = q.split_whitespace().collect();
        self.actions
            .iter()
            .enumerate()
            .filter(|(_, a)| {
                let name = a.display_name().to_lowercase();
                let key = a.config_key().to_lowercase();
                words.iter().all(|w| name.contains(w) || key.contains(w))
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Clamp `self.selected` so it remains a valid index into the
    /// filtered list (which may shrink as the user types).
    fn clamp_selection(&mut self) {
        let n = self.filtered_indices().len();
        if n == 0 {
            self.selected = 0;
        } else if self.selected >= n {
            self.selected = n - 1;
        }
    }
}

/// Actions that always sink to the bottom of the command palette,
/// regardless of recency: the palette's own housekeeping keys
/// (`Cancel`/`ClearQuery`/`Run` — closing, clearing, and running are
/// already bound to dedicated always-available keys, not things worth
/// hunting for by name) and raw query-cursor editing (`EditStart`/
/// `EditEnd`/`MoveCursorLeft`/`MoveCursorRight`/`Home`/`End`/
/// `Backspace`/`DeleteWordBackward` — text-cursor bookkeeping, not
/// something a user browses the palette looking for).
fn command_menu_always_last(action: Action) -> bool {
    matches!(
        action,
        Action::Cancel
            | Action::ClearQuery
            | Action::Run
            | Action::EditStart
            | Action::EditEnd
            | Action::MoveCursorLeft
            | Action::MoveCursorRight
            | Action::Home
            | Action::End
            | Action::Backspace
            | Action::DeleteWordBackward
    )
}

/// The prefix picker — a centred list of every
/// configured prefix mode. Modelled on
/// [`CommandMenu`] but smaller: there's no
/// filter query (the list has 12 entries),
/// every entry is a `(label, prefix_char,
/// description)` triple, and the user
/// navigates with Up/Down (or `j`/`k` /
/// `Ctrl-N` / `Ctrl-P`) and commits with
/// Enter. The picker pre-selects the row
/// matching the current query's leading
/// char (or the "no prefix" row for a
/// bare text query), so Enter with no
/// navigation is a no-op.
struct PrefixPicker {
    /// The full ordered list of prefix
    /// options. `None` represents the
    /// "no prefix" (history) entry at
    /// the top of the picker. The
    /// remaining entries carry the
    /// literal `char` from the user's
    /// `QueryPrefixes` config (so
    /// `prefix.jira=X` rebinds show up
    /// as `X` here, not `-`).
    options: Vec<PrefixOption>,
    /// Index into `self.options` of the
    /// currently-highlighted entry.
    /// Clamped to `0..options.len()`
    /// whenever the picker is opened so
    /// the user can never navigate past
    /// the last entry.
    selected: usize,
    /// Modes used this session, newest first — the same ordering
    /// `Action::CycleRecentPrefixes` cycles through. The picker shows
    /// a `recent` marker on these and sorts them first (after
    /// History), so the twenty-odd single-character prefixes stop
    /// being a memory test: the modes you actually use float to the
    /// top of the list.
    recent: Vec<crate::tui::mode::ModeKind>,
    /// `true` when this picker was opened by the meta-prefix mode
    /// (`'` + Tab, ambiguous match) rather than by `PickPrefix`
    /// (F1). Read by `handle_prefix_picker_key`'s `Enter` arm to
    /// decide whether committing should preserve the query body
    /// (`App::apply_prefix`, the F1 behavior) or discard it and
    /// activate just the bare prefix character
    /// (`App::apply_prefix_activate_only`, the meta-mode behavior
    /// — the typed `'<name>` text was never a body the user wanted
    /// to search with).
    activate_only: bool,
}

/// One row in the prefix picker. The
/// `prefix` is `None` for the "no
/// prefix" (history) entry at the top
/// of the list; every other entry
/// carries the literal `char` the user
/// would type to enter that mode.
#[derive(Clone, Copy)]
struct PrefixOption {
    /// `None` = the "no prefix"
    /// (history) entry. `Some(c)` =
    /// the literal prefix char the
    /// user would type.
    prefix: Option<char>,
    /// Canonical lowercase identifier for this mode, matching
    /// `ModeKind::display_name()` exactly (e.g. `"jira"`, `"ag"`,
    /// `"history"`). Used by the meta-prefix mode
    /// (`PrefixPicker::new_filtered`) to match a user-typed partial
    /// name against a mode — `label` can't be used for this since
    /// it isn't reliably lowercase/single-word (e.g. `"LLM
    /// command"`, `"ag search"`).
    name: &'static str,
    /// Short human-readable label
    /// for the row, e.g.
    /// "Output", "LLM command",
    /// "JIRA search". The renderer
    /// uses this for the left
    /// column.
    label: &'static str,
    /// One-line description
    /// shown in the second
    /// column. Helps the user
    /// remember which prefix
    /// does what without
    /// flipping to the help
    /// overlay.
    description: &'static str,
}

/// Section a CodeGraph relations-picker entry belongs to. The
/// picker renders two sections in one flat navigable list:
/// callers (who calls the selected symbol) and callees (what the
/// selected symbol calls). Each section gets a header row.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CodegraphRelationSection {
    Caller,
    Callee,
}

impl CodegraphRelationSection {
    fn header(self) -> &'static str {
        match self {
            CodegraphRelationSection::Caller => "── callers ──",
            CodegraphRelationSection::Callee => "── callees ──",
        }
    }
}

/// One navigable entry in the CodeGraph relations picker. The
/// `section` tag lets the renderer insert a section header row
/// when the section changes between consecutive entries; the
/// `node` carries the symbol's qualified name, file path, and
/// line for both display and the Enter action (open in $EDITOR).
struct CodegraphRelationEntry {
    section: CodegraphRelationSection,
    node: crate::codegraph::CodeGraphNode,
}

/// Overlay picker for CodeGraph callers / callees. Opened by the
/// `CodegraphRelations` action (`C-r` by default) when the
/// selected `&` / `$` row carries a CodeGraph node id. Up/Down
/// navigate, Enter opens the highlighted relation's source file
/// in `$EDITOR +LINE path` (and exits the TUI so the parent shell
/// runs it, mirroring the main list's tags/codegraph selection),
/// Esc / Cancel closes without opening anything.
struct CodeGraphRelationsPicker {
    /// Flat list with section tags; the renderer emits a header row
    /// whenever an entry's section differs from the previous one's.
    /// Callers come first, then callees.
    entries: Vec<CodegraphRelationEntry>,
    /// Index into `entries` of the highlighted row. Header rows
    /// are not entries — they're synthesized at render time — so
    /// this index always points at a real, selectable node.
    selected: usize,
    /// The symbol whose relations are shown, for the title bar.
    symbol: String,
    /// The repo root (the directory containing `.codegraph/`),
    /// captured at open time so the Enter action can resolve a
    /// relation's relative `file_path` to an absolute editor-
    /// openable path without re-touching the CodeGraph client.
    repo_root: std::path::PathBuf,
}

impl PrefixPicker {
    /// Build the picker from the user's
    /// configured `QueryPrefixes`. The
    /// order matches the
    /// `QueryPrefixes` field-declaration
    /// order, with a "no prefix" entry
    /// at the top so the user can
    /// always cycle back to a plain
    /// text search with one Up press.
    ///
    /// `current_prefix` is the leading
    /// char of the user's current
    /// query (or `None` for a bare
    /// text query). The picker
    /// pre-selects the matching row
    /// (or the "no prefix" row if
    /// the leading char isn't one
    /// of the configured prefixes).
    /// Build the full, unfiltered option list from the user's
    /// configured `QueryPrefixes`, in `QueryPrefixes`
    /// field-declaration order with a "no prefix" entry at the top.
    /// Shared by `new` (F1, unfiltered) and `new_filtered`
    /// (meta-prefix mode, name-filtered).
    fn build_options(prefixes: &QueryPrefixes) -> Vec<PrefixOption> {
        vec![
            PrefixOption {
                prefix: None,
                name: "history",
                label: "History",
                description: "search shell history (no prefix)",
            },
            PrefixOption {
                prefix: Some(prefixes.output),
                name: "output",
                label: "Output",
                description: "search captured command output",
            },
            PrefixOption {
                prefix: Some(prefixes.llm),
                name: "llm",
                label: "LLM command",
                description: "ask the LLM to generate a shell command",
            },
            PrefixOption {
                prefix: Some(prefixes.question),
                name: "question",
                label: "Question",
                description: "ask the LLM a short factual question",
            },
            PrefixOption {
                prefix: Some(prefixes.notes),
                name: "notes",
                label: "Notes",
                description: "search the note_search SQLite database",
            },
            PrefixOption {
                prefix: Some(prefixes.todo),
                name: "todo",
                label: "Todos",
                description: "list open markdown todo items",
            },
            PrefixOption {
                prefix: Some(prefixes.directories),
                name: "directories",
                label: "Directories",
                description: "list every directory in the global history",
            },
            PrefixOption {
                prefix: Some(prefixes.panes),
                name: "panes",
                label: "Panes",
                description: "list every pane across tmux / herdr sessions",
            },
            PrefixOption {
                prefix: Some(prefixes.jira),
                name: "jira",
                label: "JIRA",
                description: "search JIRA issues via the REST API",
            },
            PrefixOption {
                prefix: Some(prefixes.files),
                name: "files",
                label: "Files",
                description: "list every file under the current directory",
            },
            PrefixOption {
                prefix: Some(prefixes.tags),
                name: "tags",
                label: "Tags",
                description: "list every symbol in the local ctags `tags` file",
            },
            PrefixOption {
                prefix: Some(prefixes.codegraph),
                name: "codegraph",
                label: "CodeGraph",
                description: "search symbols in the local .codegraph index (callers/callees)",
            },
            PrefixOption {
                prefix: Some(prefixes.ag),
                name: "ag",
                label: "ag search",
                description: "search file contents (in-process, gitignore-aware)",
            },
            PrefixOption {
                prefix: Some(prefixes.segments),
                name: "segments",
                label: "Segments",
                description: "search note segments (header-anchored sections) individually",
            },
            PrefixOption {
                prefix: Some(prefixes.similar),
                name: "similar",
                label: "Similar",
                description: "rank note segments by similarity to a phrase (embedding search)",
            },
            PrefixOption {
                prefix: Some(prefixes.paperless),
                name: "paperless",
                label: "Paperless",
                description: "search documents on a Paperless-ngx backend by title/tag/author",
            },
            PrefixOption {
                prefix: Some(prefixes.browser),
                name: "browser",
                label: "Browser",
                description: "search browser bookmarks + history (Chrome, Firefox, Safari); Enter opens the URL",
            },
            PrefixOption {
                prefix: Some(prefixes.zoxide),
                name: "zoxide",
                label: "Zoxide",
                description: "list zoxide directories; Enter opens a new tmux session / herdr workspace there",
            },
            PrefixOption {
                prefix: Some(prefixes.processes),
                name: "processes",
                label: "Processes",
                description: "list running processes (all users); Enter opens a signal-confirmation dialog",
            },
            PrefixOption {
                prefix: Some(prefixes.pass),
                name: "pass",
                label: "Pass",
                description: "search pass entries; Enter stages `pass show --clip <entry>` to copy the password",
            },
            PrefixOption {
                prefix: Some(prefixes.project_pick),
                name: "project",
                label: "Project",
                description: "pick the current project (`type: project` notes); Enter stages `smarthistory project select <slug>`",
            },
            PrefixOption {
                prefix: Some(prefixes.worktree),
                name: "worktree",
                label: "Worktree",
                description: "switch git worktrees, most recently used first; Enter opens or reuses the session",
            },
            PrefixOption {
                prefix: Some(prefixes.source),
                name: "source",
                label: "Source",
                description: "search visited source directories (.git or build.xml); Enter picks a worktree and opens a tmux session / herdr workspace",
            },
        ]
    }

    fn new(
        prefixes: &QueryPrefixes,
        current_prefix: Option<char>,
        recent: &[crate::tui::mode::ModeKind],
    ) -> Self {
        let mut options = Self::build_options(prefixes);
        // Stable reorder: History (no prefix) stays pinned first,
        // then the modes in most-recently-used order, then the rest
        // in their declared order.
        let rank = |o: &PrefixOption| -> usize {
            if o.prefix.is_none() {
                return 0;
            }
            crate::tui::mode::mode_kind_by_display_name(o.name)
                .and_then(|m| recent.iter().position(|r| *r == m))
                .map_or(usize::MAX, |i| i + 1)
        };
        options.sort_by_key(rank);
        // Pre-select the row
        // matching the current
        // prefix. If the current
        // prefix is unknown (e.g.
        // the user typed a
        // custom rebind that
        // isn't a real `QueryPrefixes`
        // field, or the query
        // is empty) fall back to
        // the "no prefix" row at
        // index 0.
        let selected = current_prefix
            .and_then(|c| options.iter().position(|o| o.prefix == Some(c)))
            .unwrap_or(0);
        PrefixPicker {
            options,
            selected,
            recent: recent.to_vec(),
            activate_only: false,
        }
    }

    /// Build a picker pre-filtered to entries whose `name` starts
    /// with `name_filter` (case-insensitive) — the meta-prefix
    /// mode's ambiguous-match case. An empty `name_filter` (the
    /// bare `'` + Tab case) matches every entry. `selected` always
    /// starts at 0 (there's no "current mode" concept mid-typing a
    /// meta-prefix name). `activate_only` is set so
    /// `handle_prefix_picker_key`'s `Enter` arm discards the typed
    /// `'<name>` body instead of preserving it.
    fn new_filtered(prefixes: &QueryPrefixes, name_filter: &str) -> Self {
        let filter = name_filter.to_ascii_lowercase();
        let options: Vec<PrefixOption> = Self::build_options(prefixes)
            .into_iter()
            .filter(|o| filter.is_empty() || o.name.starts_with(filter.as_str()))
            .collect();
        PrefixPicker {
            options,
            selected: 0,
            recent: Vec::new(),
            activate_only: true,
        }
    }

    /// Highlighted entry, or `None` if the
    /// list is empty (defensive — should
    /// never happen because the
    /// `PrefixPicker::new` constructor
    /// always populates the list).
    fn selected(&self) -> Option<&PrefixOption> {
        self.options.get(self.selected)
    }
}

impl CodeGraphRelationsPicker {
    /// The highlighted entry, or `None` when the list is empty
    /// (defensive — the opener only constructs the picker when at
    /// least one caller or callee exists).
    fn selected(&self) -> Option<&CodegraphRelationEntry> {
        self.entries.get(self.selected)
    }
}

/// The completion menu — a popup that
/// shows all matching tab-completion
/// candidates when the user presses
/// `Tab` and the completion is
/// ambiguous (multiple matches).
/// Modelled on `CommandMenu` /
/// `ThemePicker` / `PrefixPicker` so
/// muscle memory transfers across
/// overlays. Unlike those pickers,
/// this one does NOT filter as the
/// user types — it's a fixed list of
/// candidates collected at the moment
/// the menu opened. The user navigates
/// with `Up`/`Down` (or `Ctrl-N`/
/// `Ctrl-P` / `j`/`k`), commits with
/// `Enter`, and dismisses with `Esc` or
/// the user's `Cancel` binding.
#[derive(Debug, Clone)]
pub(crate) struct CompletionMenu {
    /// The full list of candidates
    /// (the raw match names, e.g.
    /// `"NeovimNote"` for a link, or
    /// `"assignee"` for a JIRA
    /// field). The completion menu
    /// applies the appropriate
    /// prefix (`#` / `@` / `[[...]]`)
    /// and suffix (` ` / `=`) when the
    /// user commits a selection.
    candidates: Vec<String>,
    /// Index into `candidates` of
    /// the currently-highlighted
    /// entry. Clamped to
    /// `0..candidates.len()`
    /// whenever the menu is opened.
    selected: usize,
    /// The byte range in `self.query`
    /// that the original prefix
    /// occupied. When the user
    /// commits a candidate, the menu
    /// replaces this range with the
    /// formatted completion (the
    /// raw match name + the
    /// appropriate prefix and
    /// suffix). Stored as
    /// `(start_byte, end_byte)` so the
    /// replacement is exact
    /// regardless of how many
    /// characters the prefix spans.
    replace_start_byte: usize,
    /// End byte of the original
    /// prefix in `self.query`.
    replace_end_byte: usize,
    /// Start character index of the
    /// original prefix in
    /// `self.query`. Used to
    /// position the cursor after the
    /// replacement.
    replace_start_char: usize,
    /// What kind of completion this
    /// is. Determines how the
    /// selected candidate is
    /// formatted when applied:
    /// `JiraField` adds `=`,
    /// `JiraAlias` / `NotesTag` add
    /// ` `, `NotesLink` wraps in
    /// `[[...]]` (with quotes for
    /// spaced names).
    kind: CompletionKind,
}

/// What kind of completion the menu
/// represents. The kind determines how
/// the selected candidate is formatted
/// when the user commits it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompletionKind {
    /// JIRA field name (e.g.
    /// `assignee`). The selected
    /// candidate is applied with a
    /// trailing `=` so the user
    /// can immediately type the
    /// value.
    JiraField,
    /// JIRA `@` alias or fragment
    /// (e.g. `me`, `today`, or a
    /// user-defined `jira.search.*`
    /// name). Applied with a
    /// leading `@` and trailing
    /// space.
    JiraAlias,
    /// Note tag (e.g. `feature`).
    /// Applied with a leading `#`
    /// and trailing space.
    NotesTag,
    /// Note wiki-link (e.g.
    /// `NeovimNote`). Applied
    /// wrapped in `[[...]]` with a
    /// trailing space. Link names
    /// containing a space are
    /// additionally wrapped in
    /// double quotes inside the
    /// brackets.
    NotesLink,
    /// Attribute key, the `attr` half of
    /// `[attr:value]` (e.g. `assignee`).
    /// Applied with a trailing `:` so the
    /// cursor is ready for the value —
    /// same convention as `JiraField`'s
    /// trailing `=`.
    AttrKey,
    /// Attribute value, the `value` half
    /// of `[attr:value]` (e.g. `sarah`).
    /// Applied with a trailing space, same
    /// convention as `NotesTag`. The
    /// closing `]` is left for the user to
    /// type.
    AttrValue,
    /// Paperless-ngx tag (e.g. `invoice`).
    /// Applied with a leading `#` and
    /// trailing space, same convention as
    /// `NotesTag`.
    PaperlessTag,
    /// Paperless-ngx correspondent name
    /// (e.g. `Acme Corp`). Applied with a
    /// leading `@` and trailing space, same
    /// convention as `JiraAlias`.
    PaperlessCorrespondent,
}

/// The half of `[attr:value]` a Tab press targets, plus the
/// byte/char range in `App::query` that a completion replaces.
/// Built by `App::attr_completion_context_at_cursor`.
struct AttrCompletionContext {
    replace_start_byte: usize,
    replace_end_byte: usize,
    replace_start_char: usize,
    kind: AttrCompletionKind,
}

enum AttrCompletionKind {
    /// No `:` typed yet between `[` and the cursor —
    /// `prefix` is the attribute key typed so far.
    Key { prefix: String },
    /// A `:` was found between `[` and the cursor —
    /// `key` is the (already-typed) attribute name and
    /// `prefix` is the value typed so far.
    Value { key: String, prefix: String },
}

impl CompletionMenu {
    /// Build the menu from a list of
    /// candidates. The first entry
    /// is pre-selected so Enter
    /// with no navigation picks the
    /// top match (the same
    /// behaviour as the command
    /// palette and theme picker).
    fn new(
        candidates: Vec<String>,
        replace_start_byte: usize,
        replace_end_byte: usize,
        replace_start_char: usize,
        kind: CompletionKind,
    ) -> Self {
        CompletionMenu {
            candidates,
            selected: 0,
            replace_start_byte,
            replace_end_byte,
            replace_start_char,
            kind,
        }
    }

    /// Highlighted candidate, or
    /// `None` if the list is empty
    /// (defensive — should never
    /// happen because we only
    /// open the menu when there
    /// are 2+ candidates).
    fn selected(&self) -> Option<&str> {
        self.candidates.get(self.selected).map(|s| s.as_str())
    }

    /// Format the selected candidate
    /// for insertion into the
    /// query. The formatting matches
    /// the single-match behaviour of
    /// the corresponding completion
    /// function: JIRA fields get a
    /// trailing `=`, aliases and
    /// tags get a leading prefix
    /// char and trailing space,
    /// links get wrapped in
    /// `[[...]]` and a trailing
    /// space. The brackets
    /// unambiguously delimit the
    /// link target even when it
    /// contains a space, so no
    /// additional quoting is
    /// needed.
    fn format_selected(&self) -> String {
        let Some(name) = self.selected() else {
            return String::new();
        };
        match self.kind {
            CompletionKind::JiraField => format!("{}=", name),
            CompletionKind::JiraAlias => format!("@{} ", name),
            CompletionKind::NotesTag => format!("#{} ", name),
            CompletionKind::NotesLink => format!("[[{}]] ", name),
            CompletionKind::AttrKey => format!("{}:", name),
            CompletionKind::AttrValue => format!("{} ", name),
            CompletionKind::PaperlessTag => format!("#{} ", name),
            CompletionKind::PaperlessCorrespondent => format!("@{} ", name),
        }
    }
}

impl App {
    fn new(
        conn: Connection,
        initial_mode: Mode,
        initial_query: String,
        duplicate_filter: bool,
        exit_filter: ExitFilter,
        sort_order: SortOrder,
        query_prefilled: bool,
        theme: SelectedTheme,
        detected_scheme: crate::tui::theme::ColorScheme,
        bindings: KeyBindings,
        llm: Option<Box<dyn crate::llm::LlmClient>>,
        llm_config: Option<crate::llm::LlmConfig>,
        paperless_config: Option<crate::paperless::PaperlessConfig>,
        query_prefixes: crate::QueryPrefixes,
        notes_database: Option<std::path::PathBuf>,
        notes_dir: Option<std::path::PathBuf>,
        worktree_basedir: Option<std::path::PathBuf>,
        worktree_default_branch: Option<String>,
        _todo_line_option: String,
        jira_fragments: std::collections::HashMap<String, String>,
        files_ignores: Vec<String>,
        smart_open_file_commands: std::collections::HashMap<String, String>,
        multiplexer: Box<dyn crate::multiplexer::MultiplexerBackend>,
        pane_visibility: crate::tui::state::PaneVisibility,
        pane_height: crate::tui::state::PaneHeight,
        // `home_list` / `session_subdirs` are computed by the
        // caller (`build_home_list` / `build_session_subdirs`,
        // fed by an already-loaded `Config`) rather than inside
        // this constructor — see those functions' doc comments
        // for why: reading `Config::load()` and walking
        // `sessiondirs=` from inside `App::new` meant every test
        // that builds an `App` (i.e. nearly the whole suite)
        // silently depended on the developer machine's real
        // config file and filesystem. Test callers pass empty
        // `Vec`s by default.
        home_list: Vec<String>,
        session_subdirs: Vec<std::path::PathBuf>,
    ) -> Self {
        // Capture the character-aligned initial cursor
        // position BEFORE moving `initial_query` into the
        // struct. We use the character count (not the byte
        // length) so the index is stable for multi-byte UTF-8
        // input.
        let initial_cursor = initial_query.chars().count();
        let list_state = ListState::default();
        // Deliberately not constructor parameters (unlike
        // `files_ignores` etc. above) — both default to a value
        // every caller wants (`current_dir()` / no lock) and are
        // overridden in-place by `run_tui_to_stdout` only for the
        // one `--root`/`--glob-complete` CLI path, so the hundreds
        // of existing `App::new(...)` call sites across the test
        // suite don't all need a new positional argument.
        let files_root = std::env::current_dir().unwrap_or_default();
        let mut app = App {
            conn,
            mode: initial_mode,
            duplicate_filter,
            exit_filter,
            sort_order,
            query: initial_query,
            rows: Vec::new(),
            list_state,
            selection: None,
            list_area: ratatui::layout::Rect::default(),
            detail_area: ratatui::layout::Rect::default(),
            pick_mode: None,
            cancelled: false,
            comment_edit: None,
            output_view: None,
            describe_view: None,
            correct_view: None,
            question_view: None,
            help_view: None,
            prefix_help_view: None,
            command_menu: None,
            command_menu_recent: Vec::new(),
            prefix_picker: None,
            codegraph_relations_picker: None,
            theme_picker: None,
            key_bindings_editor: None,
            completion_menu: None,
            confirm_delete: None,
            confirm_signal: None,
            labeled_rows: Vec::new(),
            labeled_list_state: ListState::default(),
            // Refreshed by `refresh()`; initialized empty so a
            // `selected_row()` call before the first refresh
            // returns `None` cleanly.
            merged_rows: Vec::new(),
            marked_ids: std::collections::HashSet::new(),
            // `None` so the first `refresh()` call always primes
            // it (rather than special-casing `ModeKind::History`
            // as the implicit starting mode).
            marked_mode_kind: None,
            mode_use_generation: std::collections::HashMap::new(),
            mode_use_counter: 0,
            suppress_mode_recency_touch: false,
            query_prefilled,
            query_touched: false,
            // Start the cursor at the end of the query so the
            // initial character appends naturally. The user can
            // re-position it with Left/Right once the query is
            // in LLM mode; for non-LLM modes the cursor is
            // ignored by the input loop and stays at the end.
            query_cursor: initial_cursor,
            query_regex: None,
            match_algorithm: MatchAlgorithm::default(),
            pane_visibility,
            pane_height,
            // Seeded from `panes.layout=` / the session file by
            // `run_tui_to_stdout` right after construction (same
            // "constructor sets a safe default, the real entry point
            // overwrites it" pattern as `session_dirs_roots`).
            pane_layout: crate::tui::state::PaneLayout::default(),
            // Seeded from the session file by `run_tui_to_stdout`
            // right after construction, like `pane_layout` above.
            pane_width: crate::tui::state::PaneWidth::default(),
            theme,
            detected_scheme,
            bindings,
            status_message: None,
            llm,
            llm_config,
            paperless_config,
            paperless_state: crate::paperless::PaperlessState::new(),
            browser_state: crate::browser::BrowserState::new(),
            query_prefixes,
            notes_database,
            notes_dir,
            worktree_basedir,
            worktree_default_branch,
            worktree_create_flow: None,
            source_picker: None,
            source_job: None,
            worktree_listing: None,
            todo_line_option: String::from("+$LINE"),
            notes_query_error: false,
            notes_date_filter: NotesDateFilter::All,
            // First-time entry into
            // directories mode
            // triggers a one-shot
            // `tmux list-panes` call
            // to populate this; the
            // snapshot is then
            // cached until the TUI
            // exits. See
            // `fetch_directories`'s
            // "tmux-pane indicator"
            // doc comment for the
            // rationale.
            tmux_windows: Vec::new(),
            session_panes: Vec::new(),
            panes_directory_rows: None,
            sessions: Vec::new(),
            session_shortcuts: Vec::new(),
            session_shortcut_prefix: " ".to_string(),
            hosts: Vec::new(),
            host_defs: Vec::new(),
            host_reachable: std::collections::HashMap::new(),
            host_reachability_request: None,
            add_entry_dialog: None,
            zoxide_save_prompt: None,
            project_since_prompt: None,
            note_compose: None,
            note_create: None,
            panes_filter: PanesFilter::default(),
            collapsed_pane_groups: std::collections::HashSet::new(),
            pane_cmdlines_request: None,
            live_panes_request: None,
            more_input_queued: false,
            search_deferred: false,
            pane_snapshot: None,
            cached_pane_cmdlines: std::collections::HashMap::new(),
            panes_visible: (0, usize::MAX),
            panes_snapshot_id: 0,
            pane_cmdlines_spawned_for_snapshot: None,
            // Lazy pane-preview memoization: maps pane_id
            // → `Instant` of last read. The map itself
            // is `Option` so we don't pay the
            // allocation until the first `*`-mode
            // preview is actually requested.
            pane_preview_cache: None,
            pane_preview_channel: None,
            pane_preview_inflight: std::collections::HashSet::new(),
            // Multiplexer backend
            // (tmux / herdr).
            // The staging layer
            // calls into this
            // for snapshot and
            // focus / create /
            // send-in-pane
            // commands. The
            // concrete backend
            // is selected by
            // `run_tui_to_stdout`
            // from
            // `Config::multiplexer()`.
            multiplexer,
            // Cached home-prefix list and recursive
            // `sessiondirs=...` walk — computed by the caller
            // (see the parameter doc comments above) and just
            // stored here.
            home_list,
            session_subdirs,
            // See the field doc comments: `run_tui_to_stdout`
            // overwrites both of these right after construction
            // when it actually has `sessiondirs=` roots to walk
            // lazily; every other caller (tests, `run_tui_check`)
            // wants the no-op defaults.
            session_dirs_roots: Vec::new(),
            session_subdirs_walked: true,
            // Default to
            // `All` so first-time
            // users see
            // everything. The
            // session file can
            // override (read in
            // `run_tui_to_stdout`).
            directory_source: crate::tui::state::DirectorySource::All,
            // LLM debounce state. The user hasn't typed
            // anything yet (we're at construction time), so
            // the debounce is satisfied and no preview is
            // active. The run-loop tick will arm the
            // debounce on the first keystroke in LLM mode.
            llm_debounce_started: None,
            llm_preview: None,
            llm_preview_description: None,
            llm_in_flight: false,
            llm_request: None,
            ag_state: crate::ag::AgState::new(),
            segments_state: crate::tui::mode::segments::SegmentsState::new(),
            segments_min_words: 5,
            similar_state: crate::tui::mode::similar::SimilarState::new(),
            files_state: crate::files::FilesState::new(),
            files_ignores,
            files_root,
            file_picker_lock: None,
            process_picker_lock: None,
            jira_rows: Vec::new(),
            jira_issue_types: std::collections::HashMap::new(),
            jira_request: None,
            jira_in_flight: false,
            jira_debounce_started: None,
            jira_idle_started: None,
            jira_last_jql: None,
            jira_client: None,
            url_opener: None,
            jira_fragments,
            jira_undefined_fragments: Vec::new(),
            jira_last_undefined_message: None,
            jira_comments_request: None,
            jira_comments_in_flight: false,
            jira_add_comment_target: None,
            jira_add_comment_request: None,
            jira_add_comment_in_flight: false,
            create_jira_issue_dialog: None,
            create_jira_issue_request: None,
            create_jira_issue_in_flight: false,
            jira_prefill_fetch_request: None,
            jira_prefill_fetch_in_flight: false,
            jira_template_picker: None,
            template_name_prompt: None,
            jira_template_fetch_request: None,
            jira_template_fetch_in_flight: false,
            pending_jira_template_name: None,
            smart_open_file_commands,
            tags_source_cache: std::collections::HashMap::new(),
            file_head_cache: std::collections::HashMap::new(),
            // Per-pane `last_touched` map.
            // Populated by the
            // `App::new` caller's
            // post-construction block
            // (which loads it from
            // the session file). For
            // the App-struct
            // initializer we start
            // empty — the run loop
            // constructs a fresh map
            // on each launch and the
            // session-merge happens
            // immediately after
            // `App::new` returns.
            pane_last_touched: std::collections::HashMap::new(),
            codegraph_client: None,
            mode_query_history: std::collections::HashMap::new(),
            mode_query_drafts: std::collections::HashMap::new(),
            mode_query_history_index: std::collections::HashMap::new(),
            global_query_history: Vec::new(),
            global_query_draft: None,
            global_query_history_index: None,
            last_fetch_key: None,
            // `false`/empty by default for every caller (tests,
            // `run_tui_check`, and any other `App::new` call site
            // that isn't the one real production entry point) —
            // `run_tui_to_stdout` overwrites `tui_highlight_enabled`
            // right after construction from `Config::tui.highlight`,
            // same "the caller sets the real value, the constructor
            // just needs a safe default" pattern
            // `session_dirs_roots`/`session_subdirs_walked` above
            // already use. Keyed by `(is_light_theme, cmd_display)`
            // rather than just `cmd_display` so a color-scheme
            // toggle naturally produces fresh cache misses for the
            // new scheme instead of needing to be explicitly
            // invalidated at every `install_palette` call site.
            tui_highlight_enabled: false,
            hover_row: None,
            list_row_map: Vec::new(),
            command_highlight_cache: std::collections::HashMap::new(),
        };
        app.recompile_regex();
        app.refresh();
        app.refresh_labeled();
        // If the restored query is a JIRA query, arm the
        // debounce and fire the search immediately so the
        // user sees results on the first frame rather than
        // an empty list. This mirrors what happens when the
        // user types `-` in the run loop (jira_touch arms
        // the debounce, the next no-input tick fires it).
        // Both timers (fast debounce and idle safety-net)
        // are armed in lock-step so the bookkeeping
        // stays consistent regardless of which one fires
        // first.
        if app.is_jira_query() {
            // Set the debounce to the past so
            // `jira_maybe_autocall` fires the
            // initial search on the first frame
            // rather than waiting `JIRA_DEBOUNCE`.
            // The user expects to see a results list
            // the moment they enter `-` mode, not
            // after 400ms of quiet staring.
            //
            // NB: `spawn_jira_request` sets
            // `jira_last_jql` when the search
            // actually fires. We must NOT set it
            // here — the old code did
            // `app.jira_last_jql = Some(jql)` before
            // the search fired, which tripped the
            // "already have results for this JQL"
            // guard in `jira_maybe_autocall` and
            // the first search NEVER fired.
            let past = std::time::Instant::now()
                - JIRA_DEBOUNCE
                - std::time::Duration::from_millis(50);
            app.jira_debounce_started = Some(past);
            app.jira_idle_started = Some(past);
            app.jira_maybe_autocall();
            // Eagerly build the JQL so the input
            // border title shows it on the first
            // frame. `spawn_jira_request` will
            // overwrite this with the same value
            // when the search actually fires.
            let jql = app.jira_build_query();
            if app.jira_last_jql.is_none() {
                // `jira_maybe_autocall` may have
                // already set this (when the search
                // fired synchronously via the test
                // client path). Only set it when
                // it's still `None` (the search is
                // running in the background and
                // hasn't completed yet — the JQL
                // for display is the same).
                app.jira_last_jql = Some(jql);
            }
        }
        // If the restored query is an ag query, arm the
        // debounce and fire the search immediately so the
        // user sees results on the first frame rather than
        // an empty list. This mirrors the JIRA path above.
        if app.is_ag_query() {
            app.ag_state.debounce_started = Some(std::time::Instant::now());
            app.ag_maybe_autocall();
        }
        // Same priming for a restored segments query.
        if app.is_segments_query() {
            app.segments_state.debounce_started = Some(std::time::Instant::now());
            app.segments_maybe_autocall();
        }
        // Same priming for a restored similar-phrase query.
        if app.is_similar_query() {
            app.similar_state.debounce_started = Some(std::time::Instant::now());
            app.similar_maybe_autocall();
        }
        // Rows are ordered newest first; index 0 is the newest entry.
        // Keep the selection on the newest match so it appears at the
        // bottom of the bottom-aligned list.
        if !app.rows.is_empty() {
            app.list_state.select(Some(0));
        }
        if !app.labeled_rows.is_empty() {
            app.labeled_list_state.select(Some(0));
        }
        // Clear the fetch cache so the first user-triggered
        // `refresh()` always re-queries (tests insert rows
        // after `App::new` and expect them to appear).
        app.last_fetch_key = None;
        app
    }

    /// Re-query the database with the current mode + query.
    /// After re-querying, land on the newest match (index 0 in the
    /// merged list, which is the bottom of the bottom-aligned render).
    /// When the query is a regex, post-filter the SQL results using
    /// `query_matches_text` so the regex can match anywhere in the
    /// command or comment text.
    fn refresh(&mut self) {
        // Clear multi-select marks on a prefix-mode switch (e.g.
        // `!` todo mode -> `-` JIRA mode). Synthetic
        // `HistoryRow::id` values are only meaningfully unique
        // within one mode's row source (see `marked_ids` doc
        // comment), so carrying marks across a mode switch risks
        // a bulk action acting on the wrong row. Marks survive
        // plain query-text edits within the same mode — this
        // check is independent of (broader than) the SQL cache
        // key below, and runs on every `refresh()` call so it
        // takes effect on both the cache-hit and cache-miss paths.
        let current_mode_kind = crate::tui::mode::active_mode(self);
        if self.marked_mode_kind != Some(current_mode_kind) {
            self.marked_ids.clear();
            self.marked_mode_kind = Some(current_mode_kind);
            // Record "last used" for `Action::CycleRecentPrefixes`.
            // `History` (no prefix) and `Panes` are excluded — neither
            // is ever a candidate in that cycle (see
            // `cycle_recent_prefix_modes`), so there's no reason to
            // grow the map with entries that can never matter.
            // `suppress_mode_recency_touch` is set while that same
            // cycle action is landing on a mode — see its own doc
            // comment for why that transition must NOT count as a use.
            if !self.suppress_mode_recency_touch
                && !matches!(
                    current_mode_kind,
                    crate::tui::mode::ModeKind::History | crate::tui::mode::ModeKind::Panes
                )
            {
                self.touch_mode_recency(current_mode_kind);
            }
        }
        // Short-circuit: if the query text, mode, match
        // algorithm, exit filter, sort order, and directory
        // source are all unchanged since the last `fetch()`, the
        // SQL rows are still valid and there's no point
        // re-querying. This saves one SQLite `prepare()` +
        // `query_map()` round-trip on every keystroke that
        // doesn't actually change the query (e.g. cursor
        // movement, overlay open/close, comment edits).
        //
        // The cache key is a simple tuple of everything that
        // affects the SQL result: the query text, the scope
        // mode, the exit filter, the match algorithm
        // (Regex/Fuzzy skip the SQL filter, so the result
        // differs), and the directory source (read inside
        // `directories::fetch` — see `src/tui/mode/directories.rs`
        // — so a change here must also invalidate the cache; an
        // earlier version omitted it, so cycling the directory
        // source without touching the query left `self.rows`
        // pinned to the previous source). We don't include the
        // `duplicate_filter` or `sort_order` because both are
        // applied in `build_merged_rows`, not in `fetch()`, and
        // `build_merged_rows` runs unconditionally on every
        // `refresh()` call regardless of the cache short-circuit.
        // Segments/Similar/Paperless/Browser mode's `fetch()`
        // doesn't read `self.query` at all — it just clones
        // whatever the debounced background thread last posted to
        // `{segments,similar,paperless,browser}_state.rows` (see
        // each mode's `fetch()`). Keying the cache on `self.query`
        // was therefore *always* a cache miss while typing in
        // these modes (the query text changes every keystroke even
        // though `fetch()`'s actual output doesn't), forcing a full
        // `Vec<HistoryRow>` clone of segment/document text — twice,
        // once here and again in `build_merged_rows`'s passthrough
        // early return for these modes — on every single keystroke.
        // For a large notes vault this is what actually froze the
        // UI while typing a segments-mode query, not the
        // (correctly backgrounded) search itself. Use each mode's
        // own `rows_version` counter instead, which only changes
        // when the background thread actually replaces `rows`.
        //
        // Restricted to the default Substring match algorithm:
        // Regex/Fuzzy mode re-filters `self.rows` against the
        // typed body below on every fetch, which does need to
        // re-run on every keystroke. `match_algorithm` is already
        // its own cache-key field, so switching into Regex/Fuzzy
        // still correctly invalidates the cache on its own.
        let passthrough_rows_mode = matches!(self.match_algorithm, MatchAlgorithm::Substring)
            && (self.is_segments_query()
                || self.is_similar_query()
                || self.is_paperless_query()
                || self.is_browser_query());
        let query_key = if passthrough_rows_mode {
            let version = if self.is_segments_query() {
                self.segments_state.rows_version
            } else if self.is_similar_query() {
                self.similar_state.rows_version
            } else if self.is_paperless_query() {
                self.paperless_state.rows_version
            } else {
                self.browser_state.rows_version
            };
            format!("\0v{version}")
        } else {
            self.query.clone()
        };
        let cache_key = (
            query_key,
            self.mode,
            self.exit_filter,
            self.match_algorithm,
            self.directory_source,
        );
        if self.last_fetch_key.as_ref() == Some(&cache_key) {
            // Still need to rebuild the merged rows (the
            // duplicate filter may have been toggled) — except
            // for a passthrough mode, where `merged_rows` is
            // always an unmodified clone of `rows` (see
            // `build_merged_rows`'s early return for each) and
            // `rows` hasn't changed since last time (that's what
            // the cache hit means here): nothing to rebuild.
            if !passthrough_rows_mode {
                self.merged_rows = self.build_merged_rows();
            }
            // Re-select if the current selection was lost
            // (e.g. the previous fetch returned 0 rows but
            // this one has rows). Use the same
            // mode-aware logic as the fresh-fetch path so
            // a panes-mode query that previously returned 0
            // rows now selects the matching pane.
            if self.list_state.selected().is_none() {
                self.select_initial_row();
            }
            // Still need to load the lazy context.
            crate::tui::mode::ensure_selected_context(self);
            return;
        }
        // First-time entry into
        // directories mode (i.e.
        // the user just typed `#`):
        // populate the tmux-pane
        // snapshot used to mark
        // rows whose directory has
        // an active tmux pane. The
        // helper is idempotent —
        // it returns immediately if
        // the snapshot is already
        // populated, so subsequent
        // refreshes in directories
        // mode don't re-spawn `tmux`.
        // We do this BEFORE
        // `fetch()` so the first
        // frame after the user types
        // `#` already has the marker
        // resolved; otherwise the
        // marker would only appear
        // on the *second* refresh,
        // which is a single-frame
        // flicker that's noticeable
        // but not catastrophic.
        if self.is_directories_query() {
            crate::tui::mode::directories::ensure_multiplexer_snapshot(self);
            crate::tui::mode::directories::ensure_session_subdirs(self);
        }
        // Zoxide mode (`~`) rows are also plain directory rows
        // (`mode == "directory"`) and get the same `T`-marked
        // "jump to an already-active pane there" treatment as `#`
        // Directories mode — needs the same tmux/herdr snapshot
        // primed before `fetch()` reads it. Reuses the exact same
        // helper (it's mode-agnostic; it just populates
        // `app.tmux_windows`). NOT priming `session_subdirs` here
        // deliberately: zoxide's own row list never reads it (it
        // queries the real `zoxide` database instead), so a
        // zoxide-only session still gets the full benefit of never
        // walking `sessiondirs=` at all.
        if self.is_zoxide_query() {
            crate::tui::mode::directories::ensure_multiplexer_snapshot(self);
        }
        // Worktree mode (`;`) keeps its listing only while it is active,
        // so entering it again shows the current state.
        if !self.is_worktree_query() {
            self.worktree_listing = None;
        }
        // Same one-shot cache priming for the
        // `*`-prefix panes view: populate the
        // session-panes snapshot before `fetch()`
        // reads it, so the first frame after the
        // user types `*` already shows the list.
        if self.is_panes_query() {
            crate::tui::mode::panes::refresh_session_panes(self);
            // The `zoxide` / `worktrees` sections' rows are plain
            // directory rows that get the `T`-marked treatment too.
            crate::tui::mode::directories::ensure_multiplexer_snapshot(self);
        }
        let fetch_start = std::time::Instant::now();
        // Only the history SQL fetch records a fresh
        // `last_fetch_key`. Drop the old one first, or a mode
        // that doesn't record one (`#`, `@`, …) would leave the
        // previous history key in place, and backspacing back to
        // that same history query would hit the cache and keep
        // showing this mode's rows under the History title.
        self.last_fetch_key = None;
        self.rows = self.fetch().unwrap_or_default();
        let fetch_elapsed = fetch_start.elapsed();
        // Apply the algorithm-aware post-filter only for modes that
        // actually support the algorithm. Modes that run their own
        // search (`note_search` parser, JQL, ag/codegraph FTS, their own
        // substring filter) fall back to that normal search rather than
        // having fuzzy/regex drop rows it has already filtered — see
        // `match_algorithm_applies`.
        if self.match_algorithm != MatchAlgorithm::Substring && self.match_algorithm_applies() {
            // Two-phase borrow: copy the rows out, then post-filter.
            // Avoids the borrow checker complaining about
            // simultaneously borrowing `self.rows` and `self`.
            let body = self.search_body().to_string();
            let regex = self.query_regex.clone();
            let is_regex = self.match_algorithm == MatchAlgorithm::Regex;
            let is_fuzzy = self.match_algorithm == MatchAlgorithm::Fuzzy;
            let case_sensitive = self.is_case_sensitive();
            self.rows.retain(|r| {
                if body.is_empty() {
                    true
                } else if is_regex {
                    if let Some(ref re) = regex {
                        re.is_match(&r.command) || re.is_match(&r.comment)
                    } else {
                        // No valid regex yet (in-progress typo) — fall
                        // back to a literal substring match.
                        // Respect the case-sensitivity heuristic:
                        // if the body has uppercase, match
                        // case-sensitively; otherwise,
                        // case-insensitively.
                        if case_sensitive {
                            r.command.contains(&body) || r.comment.contains(&body)
                        } else {
                            r.command.to_lowercase().contains(&body.to_lowercase())
                                || r.comment.to_lowercase().contains(&body.to_lowercase())
                        }
                    }
                } else if is_fuzzy {
                    body.split_whitespace()
                        .all(|term| fuzzy_match(term, &r.command) || fuzzy_match(term, &r.comment))
                } else {
                    true
                }
            });
        }
        // NOT calling `self.refresh_labeled()` here (unlike the
        // rest of this function, which re-fetches on every real
        // keystroke): `labeled_rows` holds every commented row,
        // completely independent of `self.query` — the query-
        // dependent filtering happens in-memory inside
        // `build_merged_rows` below, not in the SQL. Its DB
        // contents only change when `command_comments` is
        // mutated (comment edit, or a delete action), and every
        // call site that does that already calls
        // `refresh_labeled()` explicitly right after `refresh()`
        // (see e.g. `save_comment_edit`, `delete_selected`).
        // Re-running the identical "every commented row" query on
        // every keystroke here was pure repeated waste.
        // Rebuild the merged list once per refresh so subsequent
        // `selected_row()` lookups are O(1). The previous design
        // re-allocated this on every action dispatch (and three
        // times per render frame); caching is a measurable win
        // for long lists and also gives us a stable borrow for
        // `selected_row()`.
        let merge_start = std::time::Instant::now();
        self.merged_rows = self.build_merged_rows();
        let merge_elapsed = merge_start.elapsed();
        if fetch_elapsed.as_millis() >= PERF_LOG_THRESHOLD_MS
            || merge_elapsed.as_millis() >= PERF_LOG_THRESHOLD_MS
        {
            perf_debug_log(&format!(
                "refresh (miss path): fetch={}ms build_merged_rows={}ms mode={:?} rows={} query_len={}",
                fetch_elapsed.as_millis(),
                merge_elapsed.as_millis(),
                self.mode,
                self.rows.len(),
                self.query.chars().count(),
            ));
        }
        self.select_initial_row();
        // Load the lazy preview context (source lines for
        // tags/codegraph, note/todo/file previews, herdr pane
        // output) for whichever mode is active, now that the
        // selection is known.
        crate::tui::mode::ensure_selected_context(self);
    }

    /// Prefer an actionable destination over a collapsible heading.
    /// A pane search should still land directly on the matching child.
    fn select_initial_row(&mut self) {
        let selected = if self.is_panes_query() {
            // Search the header-first tree, then locate the same destination
            // in the bottom-first list. An empty filter needs no search.
            self.initial_pane_row()
                .and_then(|target| {
                    self.merged_rows.iter().position(|row| {
                        row.id == target.id && row.source == target.source && row.mode == target.mode
                    })
                })
                .or_else(|| self.merged_rows.iter().position(|r| !is_pane_group(r)))
                .or_else(|| (!self.merged_rows.is_empty()).then_some(0))
        } else {
            (!self.merged_rows.is_empty()).then_some(0)
        };
        self.list_state.select(selected);
    }

    fn initial_pane_row(&self) -> Option<&HistoryRow> {
        use crate::tui::mode::panes;
        let query = self.panes_pattern().trim();
        if query.is_empty() {
            return None;
        }
        let rows = &self.rows;
        if self.match_algorithm != MatchAlgorithm::Substring {
            return rows.iter().find(|r| {
                matches!(r.mode.as_str(), "pane" | "session" | "host" | "directory")
                    && self.query_matches_text(&r.command)
            });
        }

        let case_sensitive = self.is_case_sensitive();
        if let Some(exact) = rows.iter().find(|r| {
            matches!(r.mode.as_str(), "workspace" | "session" | "host")
                && !is_pane_group(r)
                && if case_sensitive { r.command == query } else { r.command.eq_ignore_ascii_case(query) }
        }) {
            return Some(exact);
        }

        // A scope alone selects its heading; with content, select the
        // first matching child in a scoped group (e.g. `*note claude`).
        let groups = panes::compute_groups(rows);
        let (tokens, scoped) = panes::classify_pattern_tokens(query, case_sensitive, &groups);
        let matches = |r: &&HistoryRow| {
            r.mode != "workspace" && panes::row_matches_content_tokens(r, &tokens, case_sensitive)
        };
        if let Some(indices) = scoped {
            for (i, group) in groups.iter().enumerate() {
                if !indices.contains(&i) {
                    continue;
                }
                if tokens.is_empty() {
                    return Some(&rows[group.start]);
                }
                if let Some(row) = rows[group.start..group.end].iter().find(matches) {
                    return Some(row);
                }
            }
        } else if let Some(row) = rows.iter().find(matches) {
            return Some(row);
        }
        None
    }

    /// Compute the merged view: primary list + labeled rows
    /// (filtered by the current query, deduped by id, sorted by
    /// timestamp). Extracted from `merged_rows()` so we can
    /// compute it once per `refresh()` and cache the result.
    fn build_merged_rows(&self) -> Vec<HistoryRow> {
        // Directories mode (`#`)
        // is a completely
        // different view: it
        // shows *directories*
        // (from SQL history,
        // sessiondirs, and/or
        // active tmux panes,
        // filtered by
        // `directory_source`).
        // It must NOT interleave
        // labeled history rows
        // (entries with a
        // comment that aren't in
        // the primary fetch) —
        // those are a
        // history-list concept.
        // The user reported a
        // labeled row
        // (`tmux list-windows -a
        // ...`) leaking into
        // `DIR:TMUX` mode: it
        // had a comment, so
        // `build_merged_rows`
        // appended it to the
        // directory list. Skip
        // the labeled/preview
        // merge entirely in
        // directories mode.
        // Directories mode (`#`) AND panes mode
        // (`*`) are both completely different
        // views that must NOT interleave labeled
        // history rows. See the directories-mode
        // block above for the full rationale; the
        // Panes mode (`*`) is its own
        // case: each row is a unique
        // object (a real pane with its
        // own pane_id, or a workspace
        // header with its own
        // workspace id). The user
        // explicitly asked to see
        // **every** pane in the
        // tree layout — deduping by
        // `command` (the agent name or
        // empty for plain shells) would
        // collapse multiple real panes
        // into a single visible row,
        // which would defeat the entire
        // point of the tree. The
        // duplicate filter is
        // meaningful for the directory
        // list (where the same directory
        // appears in many history rows
        // and collapses to a single
        // entry) but NOT for panes mode.
        // The Frequency sort is also
        // not meaningful here. Preserve the snapshot's priorities.
        if self.is_panes_query() {
            return crate::tui::mode::panes::bottom_up_rows(&self.rows);
        }
        // Segments mode (`:`) rows come from `note_search`'s
        // `segments` table, not command history — "labeled"
        // (starred/commented) rows are a command-history concept
        // that has no meaning here, and results are already
        // ordered server-side (`run_segments_search` requests
        // `SortOrder::Modified`). Falling through to the
        // labeled-row merge + `sort_partition` below would scan
        // every labeled row AND re-sort the full segment result
        // set on every keystroke (`build_merged_rows` runs
        // unconditionally in `refresh()`), which is exactly the
        // kind of per-keystroke main-thread work the background
        // search thread was introduced to get off the typing
        // path — for a large notes vault this dwarfed the actual
        // debounced search cost. Return the already-sorted rows
        // as-is, same shape as the panes-mode early return above.
        if self.is_segments_query() {
            return self.rows.clone();
        }
        // Same reasoning for similar-phrase mode (`"`) — results
        // are already ranked by similarity score, not by timestamp,
        // so re-sorting would scramble the ranking.
        if self.is_similar_query() {
            return self.rows.clone();
        }
        // Paperless mode (`<`) rows are always sorted by the
        // document's `added` (inserted) timestamp, newest first —
        // see `paperless::spawn_search`. Falling through to the
        // generic sort below would let the Age/Frequency toggle
        // (`F4`) override that with a per-command-string frequency
        // sort, which has no meaning for documents; "labeled" rows
        // are a command-history concept that doesn't apply here
        // either. Same early-return shape as segments/similar above.
        if self.is_paperless_query() {
            return self.rows.clone();
        }
        // Browser mode (`^`) rows are always sorted by visit /
        // date-added timestamp, newest first — see
        // `browser::spawn_fetch`. Same reasoning as paperless
        // above: the Age/Frequency toggle and the labeled-row
        // merge are command-history concepts that don't apply to
        // a merged bookmarks/history list.
        if self.is_browser_query() {
            return self.rows.clone();
        }
        // Processes mode (`%`) rows are each a unique, live OS
        // process (keyed by PID) — there's nothing to dedup by
        // command (many processes legitimately share a name) and no
        // "labeled row" concept, same reasoning as Panes mode above.
        if self.is_processes_query() {
            return self.rows.clone();
        }
        // Worktree mode (`;`) puts the previous worktree first and the
        // current one last. Sorting by age would undo that.
        if self.is_worktree_query() {
            return self.rows.clone();
        }
        // Pass mode (`)`) rows are password-store entries — each
        // entry has a unique name (the relative path without `.gpg`),
        // so there's nothing to dedup and no labeled-row concept.
        if self.is_pass_query() {
            return self.rows.clone();
        }
        // Project-picker mode (`.`) rows are each a unique note
        // filename (a `type: project` note) — same reasoning as
        // Pass mode above, nothing to dedup.
        if self.is_project_pick_query() {
            return self.rows.clone();
        }
        // Directories / JIRA / files
        // modes are completely
        // different views that must NOT
        // interleave labeled history
        // rows. The dedup-by-command
        // (collapsed directories with
        // the same path; collapsed
        // JIRA issues with the same key;
        // collapsed file rows with the
        // same path) is still meaningful
        // here and is gate-checked by
        // `duplicate_filter` (default
        // on).
        if crate::tui::mode::active_mode(self).dedup_eligible() {
            let mut merged = self.rows.clone();
            if self.duplicate_filter || self.sort_order == SortOrder::Frequency {
                let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
                merged.retain(|r| seen.insert(r.command.clone()));
            }
            return merged;
        }
        // Two-partition merge: rows that came from
        // the primary fetch (`self.rows`) and rows
        // that came from the labeled set but are
        // NOT in the primary fetch. The user-visible
        // contract is that labeled rows that were
        // *already* part of the active filter sit
        // with their natural sort, and labeled rows
        // that are *not* part of the active filter
        // (i.e. only visible because they're
        // labeled) are pushed to the end of the
        // list. This makes the labeled "sticky
        // note" rows visually separable from the
        // main history — the user can see at a
        // glance which rows are "actually here"
        // vs. "here because they have a comment".
        //
        // We compute the partition before sorting
        // so each part can be sorted with its own
        // key. Sorting within each partition then
        // concatenating produces the same final
        // order as mixing them together with a
        // partition-stable sort, but is clearer
        // to read and avoids the subtle
        // interaction between the sort comparator
        // and the partition key.
        let mut main_part = self.rows.clone();
        let existing_ids: std::collections::HashSet<i64> = main_part.iter().map(|r| r.id).collect();
        // Labeled rows that are NOT already in the
        // primary list. These are the "moved to
        // the end" group. We still apply the
        // query filter here so a labeled row
        // whose command/comment/output doesn't
        // match the typed query is excluded
        // (consistent with the previous behavior,
        // where labeled rows were filtered through
        // `query_matches_text` before being added).
        let mut labeled_only_part: Vec<HistoryRow> = Vec::new();
        for row in &self.labeled_rows {
            if !existing_ids.contains(&row.id) {
                if !self.query.is_empty() {
                    let in_command = self.query_matches_text(&row.command);
                    let in_comment = self.query_matches_text(&row.comment);
                    // Output mode (`+...`) targets the
                    // `history_output.output` column. The
                    // labeled-row filter is the secondary
                    // path (the primary list already
                    // includes output matches via the
                    // `LIKE` clause in `build_where`),
                    // so we also check the labeled row's
                    // output text here. This makes a
                    // labeled entry that has no command/
                    // comment match visible if its
                    // captured output does match. Empty
                    // output rows are correctly excluded
                    // because `query_matches_text` won't
                    // find anything in an empty string.
                    let in_output = self.is_output_query() && self.query_matches_text(&row.output);
                    if !in_command && !in_comment && !in_output {
                        continue;
                    }
                }
                labeled_only_part.push(row.clone());
            }
        }
        // The LLM preview row, when active, is
        // inserted at the very front of the merged
        // list — before the main partition, before
        // the labeled-only partition. We only
        // show it in LLM mode — the user's typing
        // a description and the suggestion is the
        // most relevant thing to look at. The
        // synthetic `id = -1` is excluded from the
        // dedup pass below so the duplicate filter
        // doesn't accidentally keep only the
        // preview (or worse, drop it) when a real
        // row shares the command.
        //
        // We push the preview at the end and let the
        // timestamp-DESC sort (below) bring it to the top;
        // its `timestamp` is set to `now` in
        // `llm_maybe_autocall`, so it always sorts first.
        // In Stats mode the sort is suppressed, but stats
        // mode never sees the LLM preview (the user
        // wouldn't be composing a description there), and
        // we already gate this on `is_llm_query()`.
        let mut preview_part: Vec<HistoryRow> = Vec::new();
        if self.is_llm_query()
            && let Some(preview) = self.llm_preview_row()
        {
            preview_part.push(preview);
        }
        // Sort each partition independently.
        //
        // Stats mode always uses a frequency-aware
        // ordering from `fetch_stats` that we
        // must preserve; it overrides whatever the
        // user picked for sort order. The Stats
        // ranking is already a count-based sort
        // (successor frequency) so the user's
        // "frequency" choice would just duplicate
        // it; the user's "age" choice would
        // re-sort the Stats output by timestamp and
        // lose the prediction signal. In both cases
        // the Stats ordering is the "right" answer.
        // We don't sort the labeled-only partition
        // in Stats mode either — preserving
        // whatever order `fetch_labeled` produced
        // is fine because it's the same SQL
        // ordering the labeled view uses.
        if !matches!(self.mode, Mode::Stats) {
            self.sort_partition(&mut main_part);
            self.sort_partition(&mut labeled_only_part);
        }
        // Concatenate: preview, main, labeled-only.
        // The labeled-only group is at the end by
        // construction; the user's request is
        // that labeled-only rows are visually
        // separated from the primary history.
        let mut merged = preview_part;
        merged.append(&mut main_part);
        merged.append(&mut labeled_only_part);
        // The duplicate filter collapses every group of
        // identical commands down to a single row. It
        // runs when the user has the duplicate filter on
        // (the historical behavior) AND, implicitly,
        // when the user is in frequency sort mode.
        //
        // In frequency mode, "show me my most-run
        // commands" only makes sense if each command
        // appears exactly once — otherwise the same
        // command would dominate the list with its own
        // repeat instances, drowning out everything
        // else. The dedup keeps the newest instance of
        // each command (which is the first in the
        // frequency-sorted list, because the per-row
        // tie-breaker is `timestamp DESC`).
        //
        // The user-facing `duplicate_filter` setting is
        // therefore the union of "user toggled it on"
        // and "user picked frequency sort": either way,
        // we dedup. This means turning on frequency sort
        // will collapse the list to one row per command
        // regardless of the duplicate-filter setting.
        // The reverse isn't true: the duplicate filter
        // works in `Age` mode too (it's been the default
        // for years and we don't want to break that).
        if self.duplicate_filter || self.sort_order == SortOrder::Frequency {
            let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
            merged.retain(|r| seen.insert(r.command.clone()));
        }
        merged
    }

    /// Apply the user's chosen `sort_order` to a
    /// single partition. The two partitions
    /// (`main_part` from the primary fetch and
    /// `labeled_only_part` from the labeled set)
    /// are sorted independently and then
    /// concatenated — see `build_merged_rows` for
    /// the rationale.
    ///
    /// In `SortOrder::Age` mode both partitions
    /// sort the same way (timestamp DESC), so the
    /// final concatenated order is "newest first
    /// overall, labeled-only group appended at the
    /// end". In `SortOrder::Frequency` mode each
    /// partition gets its own count map, so the
    /// labeled-only group's internal ordering is
    /// driven by the counts *within that
    /// partition* rather than the counts of the
    /// entire merged set. This is the correct
    /// behavior: a labeled row counts as one
    /// occurrence in its own partition, not in
    /// the main partition, and the labeled-only
    /// group's ranking is independent of how
    /// often the same command appears in the main
    /// history.
    #[cfg(test)]
    pub(crate) fn sort_partition_for_test(&self, partition: &mut Vec<HistoryRow>) {
        self.sort_partition(partition);
    }

    fn sort_partition(&self, partition: &mut Vec<HistoryRow>) {
        match self.sort_order {
            SortOrder::Age => {
                partition.sort_by_key(|b| std::cmp::Reverse(b.timestamp));
            }
            SortOrder::Frequency => {
                let mut counts: std::collections::HashMap<String, usize> =
                    std::collections::HashMap::new();
                let mut newest: std::collections::HashMap<String, i64> =
                    std::collections::HashMap::new();
                for r in partition.iter() {
                    *counts.entry(r.command.clone()).or_insert(0) += 1;
                    let n = newest.entry(r.command.clone()).or_insert(i64::MIN);
                    if r.timestamp > *n {
                        *n = r.timestamp;
                    }
                }
                partition.sort_by(|a, b| {
                    let ca = counts.get(&a.command).copied().unwrap_or(0);
                    let cb = counts.get(&b.command).copied().unwrap_or(0);
                    let na = newest.get(&a.command).copied().unwrap_or(i64::MIN);
                    let nb = newest.get(&b.command).copied().unwrap_or(i64::MIN);
                    // Primary: count DESC.
                    // Secondary: per-command newest
                    // timestamp DESC. Tertiary:
                    // per-row timestamp DESC
                    // (newer instances of the same
                    // command come first).
                    cb.cmp(&ca)
                        .then_with(|| nb.cmp(&na))
                        .then_with(|| b.timestamp.cmp(&a.timestamp))
                });
            }
        }
    }

    fn fetch(&mut self) -> Result<Vec<HistoryRow>> {
        if matches!(self.mode, Mode::Stats) {
            return crate::tui::stats::fetch(self);
        }
        // The per-mode fetch dispatch. The modes are
        // mutually exclusive (the first char of the
        // query determines the active mode) so a flat
        // `match` on `ModeKind` is the canonical form;
        // each per-mode `fetch_*` orchestration is
        // free to read / mutate any `App` state it
        // needs because the match arm is the only
        // borrow of `self` in that arm. The history /
        // no-prefix fall-through runs the SQL
        // `SELECT` below.
        match crate::tui::mode::active_mode(self) {
            crate::tui::mode::ModeKind::Todo => return crate::tui::mode::todo::fetch(self),
            crate::tui::mode::ModeKind::Notes => return crate::tui::mode::notes::fetch(self),
            crate::tui::mode::ModeKind::Directories => return crate::tui::mode::directories::fetch(self),
            crate::tui::mode::ModeKind::Panes => return crate::tui::mode::panes::fetch(self),
            crate::tui::mode::ModeKind::Jira => return crate::tui::mode::jira::fetch(self),
            crate::tui::mode::ModeKind::Files => return crate::tui::mode::files::fetch(self),
            crate::tui::mode::ModeKind::Tags => return crate::tui::mode::tags::fetch(self),
            crate::tui::mode::ModeKind::Codegraph => return crate::tui::mode::codegraph::fetch(self),
            crate::tui::mode::ModeKind::Ag => return crate::tui::mode::ag::fetch(self),
            crate::tui::mode::ModeKind::Segments => return crate::tui::mode::segments::fetch(self),
            crate::tui::mode::ModeKind::Similar => return crate::tui::mode::similar::fetch(self),
            crate::tui::mode::ModeKind::Paperless => return crate::tui::mode::paperless::fetch(self),
            crate::tui::mode::ModeKind::Browser => return crate::tui::mode::browser::fetch(self),
            crate::tui::mode::ModeKind::Zoxide => return crate::tui::mode::zoxide::fetch(self),
            crate::tui::mode::ModeKind::Processes => return crate::tui::mode::processes::fetch(self),
            crate::tui::mode::ModeKind::Pass => return crate::tui::mode::pass::fetch(self),
            crate::tui::mode::ModeKind::ProjectPick => {
                return crate::tui::mode::project_pick::fetch(self);
            }
            crate::tui::mode::ModeKind::Worktree => return crate::tui::mode::worktree::fetch(self),
            crate::tui::mode::ModeKind::Source => return crate::tui::mode::source::fetch(self),
            // Output, LLM, Question, History: all
            // fall through to the SQL `SELECT` below.
            _ => {}
        }
        let (where_clause, params) = self.build_where();
        let sql = format!(
            "SELECT h.id, h.command, h.directory, h.session_id, h.exit_code, h.timestamp, c.comment, o.output, h.mode, h.duration_ms \
             FROM history h \
             LEFT JOIN command_comments c ON h.command = c.command \
             LEFT JOIN history_output o ON h.id = o.history_id{} \
             ORDER BY h.timestamp DESC LIMIT 1000",
            where_clause
        );
        let params_ref: Vec<&dyn rusqlite::ToSql> = params.iter().map(|p| p.as_ref()).collect();
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map(&params_ref[..], |row| {
                Ok(HistoryRow {
                    id: row.get(0)?,
                    command: row.get(1)?,
                    directory: row.get(2)?,
                    session_id: row.get(3)?,
                    exit_code: row.get(4)?,
                    timestamp: row.get(5)?,
                    comment: row.get(6).unwrap_or_default(),
                    output: row.get(7).unwrap_or_default(),
                    mode: row.get(8).unwrap_or_default(),
                    duration_ms: row.get(9).unwrap_or_default(),
                    source: String::new(),

                    ..Default::default()
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        // Record the cache key so the next `refresh()` can
        // short-circuit when the query hasn't changed.
        self.last_fetch_key = Some((
            self.query.clone(),
            self.mode,
            self.exit_filter,
            self.match_algorithm,
            self.directory_source,
        ));
        Ok(rows)
    }

    // `fetch_stats` was extracted to
    // `crate::tui::stats::fetch` (the successor-frequency
    // SQL query for `Mode::Stats` — not a prefix mode but
    // a scope mode, so the per-prefix `ModeKind` dispatch
    // doesn't apply; the caller branches on `Mode::Stats`
    // before the per-mode match in `App::fetch`).


    /// Merge `labeled_rows` (entries with a comment that are NOT already
    /// in `rows`) into a single list ordered by timestamp. Labeled
    /// entries that are already present keep their position from the
    /// primary list so their highlighted search state is preserved.
    /// When the user has typed a query, labeled entries are filtered to
    /// only those whose command or comment matches the query (plain
    /// text or regex, depending on whether the query starts with `/`).
    /// When the duplicate filter is on, only the newest instance of each
    /// command is kept.
    ///
    /// **Stats mode is special**: the primary list arrives already
    /// sorted by (successor-frequency DESC, timestamp DESC). We
    /// preserve that ordering instead of re-sorting, so the
    /// ranking the user sees in the SQL query survives into the
    /// rendered list.
    /// The merged view of the history list: `self.rows` plus
    /// labeled rows (deduped by id, filtered by the current
    /// query, sorted by timestamp).
    ///
    /// Returns a slice into the cache; the cache is rebuilt by
    /// `refresh()`. Callers that need an owned list (rare) can
    /// clone via `.to_vec()`.
    fn merged_rows(&self) -> &[HistoryRow] {
        &self.merged_rows
    }

    fn build_where(&self) -> (String, Vec<Box<dyn rusqlite::ToSql>>) {
        let mut clause = String::from(" WHERE 1=1");
        let mut params: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        // When the query is a regex (prefixed with `/`) we skip the
        // SQL `LIKE` clause entirely and post-filter the rows in
        // `refresh()` via `query_matches_text`. Same for fuzzy
        // (`?`) — those are modes that have a post-filter step.
        // LLM (`=`) is special: we filter to commands starting with
        // `=` and search the command/output text.
        if !self.query.is_empty() && !self.is_regex_query() && !self.is_fuzzy_query() {
            if self.is_llm_query() {
                // LLM mode: only show entries with mode='llm'.
                // Also allow filtering by the body of the query
                // against the command and output.
                clause.push_str(" AND h.mode = 'llm'");
                // Search the body in command and output
                for word in self.llm_pattern().split_whitespace() {
                    if !word.is_empty() {
                        let escaped = crate::util::escape_like(word);
                        clause.push_str(
                            " AND (h.command LIKE ? ESCAPE '\\' OR o.output LIKE ? ESCAPE '\\')",
                        );
                        params.push(Box::new(format!("%{}%", escaped)));
                        params.push(Box::new(format!("%{}%", escaped)));
                    }
                }
            } else if self.is_question_query() {
                // Question mode: only show entries with mode='question'.
                // Also allow filtering by the body of the query
                // against the command and output.
                clause.push_str(" AND h.mode = 'question'");
                // Search the body in command and output
                for word in self.question_pattern().split_whitespace() {
                    if !word.is_empty() {
                        let escaped = crate::util::escape_like(word);
                        clause.push_str(
                            " AND (h.command LIKE ? ESCAPE '\\' OR o.output LIKE ? ESCAPE '\\')",
                        );
                        params.push(Box::new(format!("%{}%", escaped)));
                        params.push(Box::new(format!("%{}%", escaped)));
                    }
                }
            } else if self.is_output_query() {
                // Output mode (`+...`) searches the
                // `history_output.output` column instead of
                // `h.command` / `c.comment`. We restrict the
                // `LIKE` to the output text and also require
                // the row to have a `history_output` row at
                // all (the `IS NOT NULL` guard is technically
                // redundant with the `LIKE` against the
                // LEFT-JOINed column, but it makes the SQL
                // self-documenting and matches the user's
                // intent: "find me the command that produced
                // *this output*"). The rest of the conditions
                // (session, directory, exit filter) still
                // apply.
                // Always require a `history_output` row
                // for output-mode queries. The `LIKE`
                // clause below already implies this (a
                // NULL value can't match a substring),
                // but the empty-body case has no
                // `LIKE` clauses to do that work for
                // it, so we need the guard separately.
                // Without it, a bare `+` would list
                // every row, including the ones with no
                // captured output — which is the
                // opposite of what the user asked for
                // (they want to find commands by what
                // they produced).
                clause.push_str(" AND o.output IS NOT NULL");
                for word in self.output_pattern().split_whitespace() {
                    let escaped = crate::util::escape_like(word);
                    clause.push_str(" AND o.output LIKE ? ESCAPE '\\'");
                    params.push(Box::new(format!("%{}%", escaped)));
                }
            } else {
                let case_sensitive = self.is_case_sensitive();
                for word in self.query.split_whitespace() {
                    let escaped = if case_sensitive {
                        // GLOB uses `*` and `?`
                        // as wildcards; escape
                        // them so the user's
                        // literal text is
                        // matched.
                        crate::util::escape_glob(word)
                    } else {
                        crate::util::escape_like(word)
                    };
                    if case_sensitive {
                        clause.push_str(" AND (h.command GLOB ? OR c.comment GLOB ?)");
                    } else {
                        clause.push_str(
                            " AND (h.command LIKE ? ESCAPE '\\' OR c.comment LIKE ? ESCAPE '\\')",
                        );
                    }
                    if case_sensitive {
                        params.push(Box::new(format!("*{}*", escaped)));
                        params.push(Box::new(format!("*{}*", escaped)));
                    } else {
                        params.push(Box::new(format!("%{}%", escaped)));
                        params.push(Box::new(format!("%{}%", escaped)));
                    }
                }
            }
        }
        match self.mode {
            Mode::Sess => {
                if let Ok(s) = std::env::var("SMART_HISTORY_SESSION")
                    && !s.is_empty()
                {
                    clause.push_str(" AND h.session_id = ?");
                    params.push(Box::new(s));
                }
            }
            Mode::Dir => {
                // Canonicalize the same
                // way the insert side
                // does (see
                // `canonicalize_directory`
                // and the various
                // `env::current_dir()`
                // call sites in
                // `main.rs` / `tui.rs`).
                // Without this, the
                // user's logical `$PWD`
                // (e.g.
                // `/Users/har/Sources/...`)
                // would never match the
                // canonical path the
                // `preexec` hook stored
                // (e.g.
                // `/Volumes/HUGE/har/Sources/...`)
                // on macOS where the
                // user's home is on an
                // external volume.
                if let Ok(pwd) = std::env::var("PWD")
                    && !pwd.is_empty()
                {
                    let canonical = crate::util::canonicalize_directory(&pwd);
                    clause.push_str(" AND h.directory = ?");
                    params.push(Box::new(canonical));
                }
            }
            Mode::Global => {}
            // Stats mode always uses the global history regardless of
            // session or directory; the only filter is the user's
            // typed query (handled above).
            Mode::Stats => {}
        }
        // Exit-code filter. Applies to every mode — including
        // Stats — so the user can flip between "all history",
        // "only green commands", and "only red commands" without
        // having to leave the Stats view. `All` is a no-op (no
        // clause added) so the SQL plan stays as simple as
        // possible for the common case.
        match self.exit_filter {
            ExitFilter::All => {}
            ExitFilter::Success => clause.push_str(" AND h.exit_code = 0"),
            ExitFilter::Failed => clause.push_str(" AND h.exit_code != 0"),
        }
        (clause, params)
    }

    fn cycle_mode(&mut self) {
        self.mode = self.mode.next();
        self.refresh();
    }

    /// Cycle directly between the three navigation prefix modes —
    /// `*` (panes), `#` (directories), `~` (zoxide) — in that fixed
    /// order, reading the actual configured chars from
    /// `query_prefixes` (not hardcoded, since `prefix.<name>=` can
    /// remap any of them). From any OTHER mode (plain history,
    /// another prefix, or no query yet), jumps straight to panes —
    /// the first of the three — rather than no-op-ing. Delegates to
    /// `apply_prefix`, the same query-mutation logic the `PickPrefix`
    /// picker uses, so the typed body (if any) is preserved across
    /// the switch exactly like picking a mode from that picker would.
    fn cycle_nav_prefix(&mut self) {
        let seq = [
            self.query_prefixes.panes,
            self.query_prefixes.directories,
            self.query_prefixes.zoxide,
        ];
        let current = self.query.chars().next();
        let next = match current.and_then(|c| seq.iter().position(|&p| p == c)) {
            Some(idx) => seq[(idx + 1) % seq.len()],
            None => seq[0],
        };
        self.apply_prefix(Some(next));
    }

    /// Record that `mode` is the one just switched into, for
    /// `cycle_recent_prefix_modes`'s most-recently-used ordering.
    /// Called from `refresh()`'s mode-change detection, so this runs
    /// once per mode *entry*, not once per keystroke.
    fn touch_mode_recency(&mut self, mode: crate::tui::mode::ModeKind) {
        self.mode_use_counter += 1;
        self.mode_use_generation.insert(mode, self.mode_use_counter);
    }

    /// `Action::CycleRecentPrefixes` (`F12`): cycle through every
    /// prefix mode EXCEPT `*` panes, most-recently-used first. Unlike
    /// `cycle_nav_prefix`'s fixed 3-mode sequence, the order here is
    /// dynamic — `mode_use_generation`, bumped on every mode switch —
    /// with modes never used this session falling back to
    /// `ALL_MODE_KINDS`'s declared order (a stable sort keeps ties in
    /// that order). Delegates to `apply_prefix`, so the typed query
    /// body survives the switch exactly like `cycle_nav_prefix`/the
    /// `PickPrefix` picker.
    fn cycle_recent_prefix_modes(&mut self) {
        use crate::tui::mode::ModeKind;
        let mut candidates: Vec<ModeKind> = crate::tui::mode::ALL_MODE_KINDS
            .iter()
            .copied()
            .filter(|m| *m != ModeKind::History && *m != ModeKind::Panes)
            .collect();
        candidates.sort_by_key(|m| {
            std::cmp::Reverse(self.mode_use_generation.get(m).copied().unwrap_or(0))
        });
        let current = crate::tui::mode::active_mode(self);
        let next = match candidates.iter().position(|m| *m == current) {
            Some(idx) => candidates[(idx + 1) % candidates.len()],
            // Currently in History, Panes, or no query yet: jump
            // straight to the single most-recently-used mode.
            None => candidates[0],
        };
        self.suppress_mode_recency_touch = true;
        self.apply_prefix(Some(next.prefix(&self.query_prefixes)));
        self.suppress_mode_recency_touch = false;
    }

    /// Cycle the exit-code filter (All → Success → Failed → All).
    /// The current filter is also reflected in the badge rendered
    /// in the mode strip, so the user can see at a glance whether
    /// they're looking at the full history, only the green
    /// commands, or only the red ones.
    ///
    /// Persistence: the new value is written to the session file
    /// in `~.cache/smarthistory/session` when the TUI exits, and
    /// restored on the next launch.
    fn cycle_exit_filter(&mut self) {
        self.exit_filter = self.exit_filter.next();
        // `refresh` resets `list_state` to a valid index (or
        // `None` when the new filter is empty), so we don't need
        // to clamp the selection ourselves.
        self.refresh();
    }

    /// Cycle the sort order of the history list (Age ↔
    /// Frequency). The new value is also persisted in
    /// the session file and restored on the next TUI
    /// invocation, so the user always lands back on the
    /// sort they last picked.
    ///
    /// The sort is applied inside `build_merged_rows` (see
    /// `App::sort_order` for the contract), so a single
    /// `refresh()` call is enough to repaint the list
    /// with the new ordering. The cursor lands on the
    /// newest entry (index 0 of the merged list), which
    /// is the same behaviour as every other mode reset.
    fn cycle_sort_order(&mut self) {
        self.sort_order = self.sort_order.next();
        self.refresh();
    }

    /// Cycle the
    /// directory-source
    /// filter for the
    /// `#`-mode list:
    /// ALL → TMUX → CFG
    /// → ALL. Persists in
    /// the session file
    /// (the
    /// `directory_source`
    /// field is read in
    /// `run_tui_to_stdout`
    /// on startup).
    ///
    /// If pressed while NOT
    /// already in directories
    /// mode (`#`), the mode is
    /// switched to directories
    /// first — the query gains
    /// the `#` prefix (any
    /// existing search-mode
    /// prefix like `?`,
    /// `+`, `=`, `@`, `!`
    /// is stripped), the body
    /// is preserved so the user
    /// can keep narrowing by
    /// path substring. Then the
    /// source is cycled. This
    /// makes the binding useful
    /// from any mode — the user
    /// can be in plain history,
    /// press it, and land in
    /// `DIR:TMUX` directly.
    fn cycle_directory_source(&mut self) {
        if !self.is_directories_query() {
            self.enter_directories_mode();
        }
        self.directory_source = self.directory_source.next();
        self.refresh();
    }


    /// Toggle the duplicate filter on or off. When on (default), only
    /// the newest instance of each command is shown. When off, every
    /// history row is shown as-is.
    fn toggle_duplicate_filter(&mut self) {
        self.duplicate_filter = !self.duplicate_filter;
        // Adjust the selection so it stays on a valid index even after
        // the list shrinks (when turning the filter on).
        let target = self.list_state.selected().unwrap_or(0);
        self.refresh();
        let n = self.rows.len();
        if n == 0 {
            self.list_state.select(None);
        } else {
            self.list_state.select(Some(target.min(n - 1)));
        }
    }

    /// Move the selection by `delta` rows within the visible list.
    /// The visible list is the union of `rows` (current search results)
    /// and `labeled_rows` (entries with comments not already in `rows`),
    /// filtered by `duplicate_filter` and the user's `query` on labels.
    /// We compute the merged list here so that navigation matches the
    /// rendered order exactly, and clamp to the merged length.
    fn move_selection(&mut self, delta: isize) {
        let merged_len = self.merged_rows().len();
        if merged_len == 0 {
            return;
        }
        // Every prefix renders data index zero at the bottom. Up and
        // PageUp therefore move toward larger indices.
        let cur = self.list_state.selected().unwrap_or(0) as isize;
        let next = (cur + delta).clamp(0, merged_len as isize - 1) as usize;
        self.list_state.select(Some(next));
        // The selected row changed; load its preview context on
        // demand for the active mode without re-fetching the
        // whole list.
        crate::tui::mode::ensure_selected_context(self);
    }

    fn select_for_run(&mut self) {
        // Record the current query (with its leading prefix
        // char) into the active mode's history before
        // dispatching. Run is the natural "the user is done
        // with this query, remember it" moment: the in-memory
        // history is persisted to disk at TUI exit, so the
        // entry survives across sessions. Empty queries
        // are skipped inside `record_to_mode_history`.
        //
        // We extract the mode char + query up front so the
        // immutable borrow of `self` (needed to read
        // `self.query` and compute the mode) is released
        // before the `&mut self` call into
        // `record_to_mode_history`. (Same borrow-ordering
        // pattern as `open_codegraph_relations`: the
        // borrow checker disallows the chained immutable/
        // mutable borrow of the same `self`.)
        let (mode_char, query_snapshot) = (self.current_mode_char(), self.query.clone());
        self.record_to_mode_history(mode_char, &query_snapshot);
        self.record_to_global_history(&query_snapshot);
        self.select_for_run_dispatch()
    }

    /// Dispatcher: routes to the per-mode handler based
    /// on the current query prefix. Each handler is a
    /// separate method so the code is easier to navigate.
    fn select_for_run_dispatch(&mut self) {
        if self.is_llm_query() {
            self.run_llm_query();
            return;
        }
        if self.is_question_query() {
            self.run_question_query();
            return;
        }
        if self.is_todo_query() {
            self.select_for_run_impl();
            return;
        }
        if self.is_notes_query() {
            self.select_for_run_impl();
            return;
        }
        if self.is_files_query() {
            self.select_for_run_impl();
            return;
        }
        if self.is_tags_query() {
            self.select_for_run_impl();
            return;
        }
        if self.is_codegraph_query() {
            self.select_for_run_impl();
            return;
        }
        if self.is_directories_query() {
            self.select_for_run_impl();
            return;
        }
        if self.is_panes_query() {
            self.select_for_run_impl();
            return;
        }
        if self.is_jira_query() {
            self.select_for_run_impl();
            return;
        }
        if self.is_ag_query() {
            self.select_for_run_impl();
            return;
        }
        if self.is_segments_query() {
            self.select_for_run_impl();
            return;
        }
        if self.is_similar_query() {
            self.select_for_run_impl();
            return;
        }
        if self.is_paperless_query() {
            self.select_for_run_impl();
            return;
        }
        if self.is_browser_query() {
            self.select_for_run_impl();
            return;
        }
        if self.is_zoxide_query() {
            self.select_for_run_impl();
            return;
        }
        if self.is_processes_query() {
            self.select_for_run_impl();
            return;
        }
        if self.is_pass_query() {
            self.select_for_run_impl();
            return;
        }
        if self.is_project_pick_query() {
            self.select_for_run_impl();
            return;
        }
        if self.is_worktree_query() {
            self.select_for_run_impl();
            return;
        }
        if self.is_source_query() {
            self.select_for_run_impl();
            return;
        }
        // Default: history mode.
        if let Some(row) = self.selected_row() {
            if row.mode == "llm" && !row.output.is_empty() {
                self.selection = Some(row.output.clone());
                self.pick_mode = Some(PickMode::Run);
            } else if row.mode == "question" && !row.output.is_empty() {
                self.question_view = Some(QuestionView {
                    question: row.command.clone(),
                    text: row.output.clone(),
                    scroll: 0,
                });
            } else {
                self.selection = Some(row.command.clone());
                self.pick_mode = Some(PickMode::Run);
            }
        }
    }

    /// Handle a `=...` query by sending the natural-language
    /// description to the configured ollama instance, sanitizing
    /// the response, and staging the resulting command for
    /// execution. The new command is also written to the
    /// `history` table so it shows up in subsequent searches;
    /// the user's original description is stored as the
    /// row's comment so the row is self-documenting.
    ///
    /// This blocks the TUI's main loop for the duration of the
    /// HTTP call (typically 1-5 seconds for a local 7B model,
    /// bounded by a 30-second timeout in `OllamaClient`). The
    /// user explicitly asked for this mode and accepted the
    /// freeze; a future async refactor could keep the TUI
    /// responsive while the call is in flight.
    /// Process the result of an in-flight LLM request.
    /// Called from the run loop when a result arrives on
    /// the channel. Handles each request type differently.
    fn process_llm_result(
        &mut self,
        request: LlmRequest,
        result: Result<String, crate::llm::LlmError>,
    ) {
        self.llm_in_flight = false;
        self.llm_request = None;

        // If the request was cancelled, discard the result.
        if request.cancelled.load(Ordering::Relaxed) {
            self.set_status_message("LLM request cancelled".to_string());
            return;
        }

        if let LlmRequestType::Preview { description } = request.request_type {
            self.show_llm_preview(description, result);
            return;
        }

        let raw = match result {
            Ok(s) => s,
            Err(e) => {
                self.set_status_message(e.to_string());
                return;
            }
        };

        match request.request_type {
            LlmRequestType::Preview { .. } => {} // handled above
            LlmRequestType::Generate { description } => {
                let command = match crate::llm::sanitize_command(&raw) {
                    Some(c) => c,
                    None => {
                        self.set_status_message(crate::llm::LlmError::NoCommand.to_string());
                        return;
                    }
                };
                self.stage_llm_command(command, description);
            }
            LlmRequestType::Describe { command } => {
                self.describe_view = Some(DescribeView {
                    command,
                    text: raw.trim().to_string(),
                    scroll: 0,
                });
            }
            LlmRequestType::Correct { original_command } => {
                let corrected_command = match crate::llm::sanitize_command(&raw) {
                    Some(c) => c,
                    None => {
                        self.set_status_message(crate::llm::LlmError::NoCommand.to_string());
                        return;
                    }
                };
                self.correct_view = Some(CorrectView {
                    original_command,
                    corrected_command,
                });
            }
            LlmRequestType::Question { question, .. } => {
                let answer = raw.trim().to_string();
                self.stage_question(question.clone(), answer.clone());
                self.question_view = Some(QuestionView {
                    question: format!("{}{}", self.query_prefixes.question, question),
                    text: answer,
                    scroll: 0,
                });
            }
        }
    }

    /// Process any pending LLM request synchronously.
    /// Used by tests that expect the result to be available
    /// immediately after calling an LLM action method.
    #[cfg(test)]
    fn process_pending_llm_request(&mut self) {
        if let Some(request) = self.llm_request.take()
            && let Ok(result) = request.receiver.recv()
        {
            self.process_llm_result(request, result);
        }
    }

    fn run_llm_query(&mut self) {
        // Step 1: extract the description (everything after the
        // leading LLM prefix).
        let prefix = self.query_prefixes.llm;
        let description = self.query[prefix.len_utf8()..].trim();
        if description.is_empty() {
            self.set_status_message("LLM: provide a description after the LLM prefix".to_string());
            return;
        }
        // Step 2: bail out cleanly if the LLM isn't configured.
        if self.llm.is_none() {
            self.set_status_message(crate::llm::LlmError::NotConfigured.to_string());
            return;
        }
        // Step 2.5: fast-path. The auto-call debounce may
        // have already generated a preview for this exact
        // description (`llm_maybe_autocall`). Reuse the
        // preview's command directly — no second HTTP
        // round-trip needed, no second 1–5s freeze of the
        // TUI.
        if let (Some(preview), Some(preview_desc), Some(started)) = (
            self.llm_preview.as_ref(),
            self.llm_preview_description.as_ref(),
            self.llm_debounce_started,
        ) && preview_desc.as_str() == description
            && started.elapsed() < LLM_DEBOUNCE * 5
        {
            self.stage_llm_command(preview.output.clone(), description.to_string());
            return;
        }
        // Step 2.6: a suggestion for this very description is
        // already on its way. Run that one when it arrives rather
        // than asking twice.
        if let Some(request) = self.llm_request.as_mut()
            && matches!(&request.request_type,
                LlmRequestType::Preview { description: d } if d == description)
        {
            request.request_type = LlmRequestType::Generate {
                description: description.to_string(),
            };
            self.set_status_message("LLM request in progress…".to_string());
            return;
        }
        // Step 3: spawn a background thread for the LLM call.
        // The run loop will process the result when it arrives.
        let prompt = crate::llm::build_prompt(description);
        self.spawn_llm_request(
            LlmRequestType::Generate {
                description: description.to_string(),
            },
            prompt,
        );
    }

    /// Persist `command` to the history table (with
    /// `description` as the comment) and stage it as the
    /// next "selection" the parent shell will run. Shared
    /// between the slow path (explicit LLM call from
    /// `run_llm_query`) and the fast path (preview reuse
    /// from the same method).
    ///
    /// On any DB error we surface a status message and
    /// leave the selection unset so the TUI doesn't exit
    /// with a half-staged command.
    /// Persist the LLM query to the history table with
    /// `description` (prefixed with `=`) as the command and
    /// `generated_command` stored as the output. This allows
    /// users to search for old LLM queries with `=` and
    /// re-execute the generated command.
    fn stage_llm_command(&mut self, generated_command: String, description: String) {
        // Store the description with the configured LLM prefix as the command,
        // and the generated command in the output column.
        // This way users can search for old LLM queries and
        // the generated command is replayed when selected.
        // The directory is canonicalized
        // (resolves symlinks / macOS
        // volume mounts) so the row
        // matches the same path the
        // DIR-mode filter uses later.
        let directory =
            crate::util::canonicalize_directory(&std::env::var("PWD").unwrap_or_default());
        let session_id = std::env::var("SMART_HISTORY_SESSION").unwrap_or_default();
        let query_command = format!("{}{}", self.query_prefixes.llm, description);
        let insert_result: anyhow::Result<i64> = (|| {
            self.conn.execute(
                "INSERT INTO history (command, directory, session_id, exit_code, mode) \
                 VALUES (?1, ?2, ?3, -1, 'llm') \
                 ON CONFLICT (command, directory, session_id) DO UPDATE \
                 SET timestamp = (strftime('%s', 'now')), mode = 'llm'",
                params![&query_command, directory, session_id],
            )?;
            let id: i64 = self.conn.query_row(
                "SELECT id FROM history WHERE command = ?1 AND directory = ?2 AND session_id = ?3",
                params![&query_command, directory, session_id],
                |row| row.get(0),
            )?;
            // Store the generated command as a comment for visibility
            self.conn.execute(
                "INSERT INTO command_comments (command, comment) VALUES (?1, ?2) \
                 ON CONFLICT (command) DO UPDATE SET comment = excluded.comment",
                params![&query_command, &generated_command],
            )?;
            Ok(id)
        })();
        let history_id = match insert_result {
            Ok(id) => id,
            Err(e) => {
                self.set_status_message(format!("LLM: history insert failed: {}", e));
                return;
            }
        };
        // Also store the generated command as output
        let output_result: anyhow::Result<()> = (|| {
            self.conn.execute(
                "INSERT INTO history_output (history_id, output) VALUES (?1, ?2) \
                 ON CONFLICT (history_id) DO UPDATE SET output = excluded.output, captured_at = (strftime('%s', 'now'))",
                params![history_id, &generated_command],
            )?;
            Ok(())
        })();
        if let Err(e) = output_result {
            self.set_status_message(format!("LLM: output store failed: {}", e));
            // Continue anyway - we can still stage the command
        }
        // Stage the generated command for the parent shell to run
        self.selection = Some(generated_command.clone());
        self.pick_mode = Some(PickMode::Run);
        self.set_status_message(format!("LLM: {}", generated_command));
    }

    // ---- JIRA (`-`-prefix) search-as-you-type ----


    // `is_files_query`, `files_touch`, `files_maybe_autocall`,
    // `spawn_files_walk`, and `apply_files_walk_update` live in
    // `crate::tui::mode::files` (their own `impl App` block),
    // co-located with `files::fetch`.

    // ---- Paperless (`<`-prefix) document search ----
    // `is_paperless_query`, `paperless_touch`, `paperless_maybe_autocall`,
    // and `process_paperless_result` live in `crate::tui::mode::paperless`
    // (their own `impl App` block), co-located with `paperless::fetch`.

    // ---- Browser (`^`-prefix) bookmarks + history ----
    // `is_browser_query`, `browser_touch`, `browser_maybe_autocall`,
    // and `process_browser_result` live in `crate::tui::mode::browser`
    // (their own `impl App` block), co-located with `browser::fetch`.

    // ---- AG (`,`-prefix) content search ----
    // `is_ag_query`, `ag_touch`, `ag_maybe_autocall`,
    // `spawn_ag_search`, and `process_ag_result` live in
    // `crate::tui::mode::ag` (their own `impl App` block),
    // co-located with `ag::fetch` and the rest of the mode.

    // `is_segments_query`, `segments_touch`, `segments_maybe_autocall`,
    // `spawn_segments_search`, and `process_segments_result` live in
    // `crate::tui::mode::segments` (their own `impl App` block),
    // co-located with `segments::fetch`.

    // `is_similar_query`, `similar_touch`, `similar_maybe_autocall`,
    // `spawn_similar_search`, and `process_similar_result` live in
    // `crate::tui::mode::similar` (their own `impl App` block),
    // co-located with `similar::fetch`.




    // `fetch_jira` was extracted to
    // `crate::tui::mode::jira::fetch` (a one-line
    // cached-rows clone; the live fetch happens in
    // the background via `jira_maybe_autocall` →
    // `crate::jira::spawn_jira_search` →
    // `process_jira_result`).



    /// Stage an external editor invocation as the next "selection".
    /// The TUI prints the command on stdout and exits with the Run
    /// exit code, so the parent shell treats it like any other
    /// command line and runs the editor after the TUI has fully
    /// torn down. The TUI does NOT manage the terminal while the
    /// editor runs.
    fn select_for_editor(&mut self, editor_cmd: String) {
        self.selection = Some(editor_cmd);
        self.pick_mode = Some(PickMode::Run);
        self.close_output_view();
    }

    fn select_for_edit_start(&mut self) {
        // When the query is an LLM command-generation
        // request (`=...`), the Left/Right keys (which the
        // user normally binds to `EditStart`/`EditEnd`) are
        // repurposed to position the cursor inside the
        // description rather than to stage a row. The LLM
        // path doesn't have a meaningful "selected row" —
        // the user is composing a prompt, not picking from
        // history.
        //
        // Character-by-character navigation: pressing Left
        // moves the cursor one character toward the start of
        // the description (saturating at 0 so pressing Left
        // at the very beginning of the buffer is a no-op
        // rather than an underflow panic). Pressing Right
        // (see `select_for_edit_end`) moves one character
        // toward the end, saturating at the current buffer
        // length.
        if self.is_llm_query() {
            self.query_cursor = self.query_cursor.saturating_sub(1);
            return;
        }
        if let Some(i) = self.list_state.selected()
            && let Some(row) = self.rows.get(i)
        {
            self.selection = Some(row.command.clone());
            self.pick_mode = Some(PickMode::EditStart);
        }
    }

    fn select_for_edit_end(&mut self) {
        // See `select_for_edit_start` for the LLM-mode
        // branch rationale.
        if self.is_llm_query() {
            let len = self.query.chars().count();
            self.query_cursor = self.query_cursor.saturating_add(1).min(len);
            return;
        }
        if let Some(i) = self.list_state.selected()
            && let Some(row) = self.rows.get(i)
        {
            self.selection = Some(row.command.clone());
            self.pick_mode = Some(PickMode::EditEnd);
        }
    }

    fn push_char(&mut self, c: char) {
        if let Some(ref mut buf) = self.comment_edit {
            buf.push(c);
        } else {
            // If the query was prefilled from the session cache and the
            // user hasn't touched it yet, the first character should
            // replace it rather than append (so the cached query
            // doesn't accidentally end up as a prefix). Space is
            // excepted — the user expects to be able to add a space
            // and keep typing a multi-word refinement of the cached
            // query.
            if self.query_prefilled && !self.query_touched && c != ' ' {
                self.query.clear();
                // Reset the cursor to the (now-empty) end so
                // the new character lands at position 0.
                self.query_cursor = 0;
            }
            // Snapshot the query before the mutation. We use
            // it for two things: (a) commit the per-mode history
            // recall session — any keystroke that mutates the
            // query exits recall mode so the user's edits
            // become the live query; (b) record the OLD query
            // into the OLD mode's history if the leading
            // prefix char is about to change (rare, but
            // happens in LLM mode when the user inserts at
            // position 0, overwriting the leading `=`).
            let old_query = self.query.clone();
            self.history_exit_recall();
            self.global_history_exit_recall();
            self.query_touched = true;
            // Insert the new character at the current cursor
            // position rather than unconditionally appending.
            // For non-LLM query modes the cursor is always at
            // the end of the buffer, so this behaves exactly
            // like `self.query.push(c)`. For LLM modes the
            // user can move the cursor with Left/Right and
            // insert mid-buffer.
            let byte_idx = char_to_byte_index(&self.query, self.query_cursor);
            self.query.insert(byte_idx, c);
            self.query_cursor += 1;
            // Leading-char change detection. In non-LLM
            // modes the cursor is always at the end, so
            // `push_char` never changes the leading char; the
            // check is a no-op there. In LLM mode the user
            // can move the cursor anywhere, so inserting at
            // position 0 replaces the leading `=` with a new
            // character — when that happens, record the OLD
            // LLM query into LLM mode's history.
            if query_mode_char(&old_query, &self.query_prefixes)
                != query_mode_char(&self.query, &self.query_prefixes)
            {
                self.on_query_mode_change(&old_query);
            }
            self.recompile_regex();
            // Re-arm the LLM auto-call debounce (or clear
            // the preview if we just left LLM mode by
            // backspacing the `=`). The user's last
            // edit time is the new debounce anchor.
            self.llm_touch();
            // Non-JIRA modes: fire the
            // search immediately on
            // the keystroke. The user
            // reported that JIRA
            // "sometimes isn't
            // executed"; the
            // corresponding complaint
            // for the in-process
            // search modes is "the
            // list lags my typing".
            // This calls `refresh()`
            // directly. (JIRA mode
            // bails inside
            // `trigger_text_change_search`
            // — the JIRA-specific
            // timers handle it.)
            self.trigger_text_change_search();
            // Space-trigger for the JIRA
            // search-as-you-type: when
            // the user types a space
            // inside the JIRA query
            // body, fire the search
            // immediately rather
            // than waiting for the
            // 400ms debounce or the
            // 3-second idle timer.
            // This matches IDE
            // autocomplete
            // conventions (a
            // space commits the
            // current token and
            // commits the query
            // to a search) and
            // gives the user a
            // "I'm done with this
            // word" signal.
            //
            // The implementation
            // temporarily forces
            // both timers to a
            // past value so the
            // dual-timer gate
            // (`debounce_elapsed ||
            // idle_elapsed`) is
            // satisfied. The
            // `llm_touch()` call
            // above re-armed the
            // timers to "now" (so
            // neither is elapsed);
            // we override that
            // here for the duration
            // of the space-trigger
            // call only. This keeps
            // the regular
            // debounce/idle-timer
            // accounting intact
            // (the next keystroke
            // re-arms both
            // timers); the space
            // trigger is a
            // one-shot
            // "fire now" override
            // that doesn't affect
            // the user's normal
            // typing cadence.
            if c == ' ' && self.is_jira_query() {
                let past = std::time::Instant::now()
                    - JIRA_IDLE_TIMEOUT
                    - JIRA_DEBOUNCE
                    - std::time::Duration::from_millis(50);
                self.jira_debounce_started = Some(past);
                self.jira_idle_started = Some(past);
                self.jira_maybe_autocall();
            }
        }
    }

    /// Move the cursor one
    /// character to the left
    /// inside the search query.
    /// The cursor is measured in
    /// UTF-8 characters (matching
    /// the rest of the query
    /// editing logic), so
    /// multi-byte characters are
    /// stepped over as single
    /// units. Saturates at
    /// position 0 so pressing
    /// Left at the very start of
    /// the query is a no-op. The
    /// query string is unchanged;
    /// only the cursor position
    /// moves. In comment-edit mode
    /// the cursor lives on the
    /// edit buffer, not on
    /// `self.query`, so the action
    /// is a no-op there (the
    /// comment editor handles its
    /// own Left/Right).
    fn move_query_cursor_left(&mut self) {
        if self.comment_edit.is_some() {
            return;
        }
        if self.query_cursor > 0 {
            self.query_cursor -= 1;
        }
    }

    /// Move the cursor one
    /// character to the right
    /// inside the search query.
    /// Saturates at the end of
    /// the query so pressing
    /// Right past the last
    /// character is a no-op.
    /// See `move_query_cursor_left`
    /// for the comment-edit branch
    /// rationale.
    fn move_query_cursor_right(&mut self) {
        if self.comment_edit.is_some() {
            return;
        }
        let len = self.query.chars().count();
        if self.query_cursor < len {
            self.query_cursor += 1;
        }
    }

    fn backspace(&mut self) {
        if let Some(ref mut buf) = self.comment_edit {
            buf.pop();
        } else {
            // Only flag the query as user-touched once we've actually
            // removed at least one character (so a stray backspace on
            // an empty, prefilled query still leaves the prefilled
            // value alone until the user starts typing).
            if self.query_cursor > 0 {
                // Snapshot the query BEFORE the mutation so we
                // can (a) record it into its old mode's history
                // if the leading prefix char is about to change,
                // and (b) commit the per-mode history recall
                // session if the user is currently navigating
                // with C-p / C-n. Any keystroke that mutates
                // the query should commit the recall (the
                // user's edits become the "live" query).
                let old_query = self.query.clone();
                self.history_exit_recall();
                self.global_history_exit_recall();
                self.query_touched = true;
                // Delete the character to the LEFT of the
                // cursor. The cursor is always >= 1 here (the
                // guard above) so there's always a character
                // to delete. This respects the user's mid-buffer
                // position for LLM mode and matches the
                // historical "delete at end" behaviour when the
                // cursor is at the end.
                let byte_idx = char_to_byte_index(&self.query, self.query_cursor - 1);
                self.query.remove(byte_idx);
                self.query_cursor -= 1;
                // If the leading char changed (e.g. the user
                // backspaced through their prefix `&` and is
                // now in plain mode, or backspaced the entire
                // query down to a different prefix char), record
                // the OLD query into the OLD mode's history
                // and reset the new mode's recall state. The
                // `on_query_mode_change` helper handles both
                // sides: it records `old_query` and clears the
                // recall state for the mode we're now in.
                if query_mode_char(&old_query, &self.query_prefixes)
                    != query_mode_char(&self.query, &self.query_prefixes)
                {
                    self.on_query_mode_change(&old_query);
                }
                self.recompile_regex();
                self.refresh_unless_search_follows();
                // Mirror of `push_char`: re-arm the LLM
                // debounce (or clear preview state if we
                // just backspaced out of LLM mode).
                self.llm_touch();
                // Fire the per-mode search
                // immediately on the
                // deletion. Same
                // rationale as
                // `push_char`:
                // non-JIRA modes
                // should reflect
                // the user's edit
                // on the same
                // frame.
                self.trigger_text_change_search();
            }
        }
    }


    /// What half of `[attr:value]` a Tab press at the
    /// cursor targets, plus the byte/char range that
    /// gets replaced when a completion is applied.
    /// Built by `attr_completion_context_at_cursor` and
    /// consumed by `attr_tab_complete`.
    fn attr_completion_context_at_cursor(
        &self,
        prefix_len: usize,
    ) -> Option<AttrCompletionContext> {
        let cursor_char = self.query_cursor;
        // Scan backward (char indices) for the nearest
        // unmatched `[`. Hitting a `]` first means the
        // bracket immediately containing that position
        // already closed before the cursor — we're not
        // inside brackets at all.
        let mut i = cursor_char;
        let bracket_char = loop {
            if i <= prefix_len {
                return None;
            }
            i -= 1;
            let byte_start = char_to_byte_index(&self.query, i);
            let byte_end = char_to_byte_index(&self.query, i + 1);
            let ch = self.query[byte_start..byte_end]
                .chars()
                .next()
                .expect("non-empty slice between char indices");
            match ch {
                ']' => return None,
                '[' => break i,
                _ => {}
            }
        };
        // Reject `[[link]]` syntax: the char immediately
        // before or after the found `[` must not also be
        // `[`, otherwise this is one bracket of a `[[...]]`
        // pair, not an attribute token.
        if bracket_char > 0 {
            let byte_start = char_to_byte_index(&self.query, bracket_char - 1);
            let byte_end = char_to_byte_index(&self.query, bracket_char);
            if &self.query[byte_start..byte_end] == "[" {
                return None;
            }
        }
        let total_chars = self.query.chars().count();
        if bracket_char + 1 < total_chars {
            let byte_start = char_to_byte_index(&self.query, bracket_char + 1);
            let byte_end = char_to_byte_index(&self.query, bracket_char + 2);
            if &self.query[byte_start..byte_end] == "[" {
                return None;
            }
        }
        // Everything between the bracket and the cursor is
        // either the attribute key (no `:` typed yet) or
        // `key:value-so-far` (split on the first `:`).
        let body_start_char = bracket_char + 1;
        let body_start_byte = char_to_byte_index(&self.query, body_start_char);
        let cursor_byte = char_to_byte_index(&self.query, cursor_char);
        let body = &self.query[body_start_byte..cursor_byte];
        if let Some(colon_byte) = body.find(':') {
            let key = body[..colon_byte].trim().to_string();
            if key.is_empty() {
                return None;
            }
            let value_prefix = body[colon_byte + 1..].to_string();
            let value_start_char = body_start_char + body[..=colon_byte].chars().count();
            let value_start_byte = char_to_byte_index(&self.query, value_start_char);
            Some(AttrCompletionContext {
                replace_start_byte: value_start_byte,
                replace_end_byte: cursor_byte,
                replace_start_char: value_start_char,
                kind: AttrCompletionKind::Value {
                    key,
                    prefix: value_prefix,
                },
            })
        } else {
            Some(AttrCompletionContext {
                replace_start_byte: body_start_byte,
                replace_end_byte: cursor_byte,
                replace_start_char: body_start_char,
                kind: AttrCompletionKind::Key {
                    prefix: body.to_string(),
                },
            })
        }
    }

    /// Apply (or open the ambiguous-match menu for) the
    /// attribute key/value completion at `ctx`. Shares the
    /// same debounce-rearm / refresh / status-message tail
    /// as `notes_tab_complete_at_cursor`'s `#`/`@` paths,
    /// just with a `:` (key) or ` ` (value) trailing
    /// convention instead of a single hard-coded space.
    fn attr_tab_complete(&mut self, ctx: AttrCompletionContext) {
        let Some(db_path) = self.notes_database.clone() else {
            self.set_status_message(
                "notes-tab-complete: notes.database is not configured".to_string(),
            );
            return;
        };
        let (completion, kind_label, show_message) = match &ctx.kind {
            AttrCompletionKind::Key { prefix } => {
                if prefix.is_empty() {
                    self.set_status_message(
                        "notes-tab-complete: no attribute name to expand".to_string(),
                    );
                    return;
                }
                let matches = crate::jira::notes_attr_key_matches(&db_path, prefix);
                if matches.len() >= 2 {
                    self.open_completion_menu(
                        matches,
                        ctx.replace_start_byte,
                        ctx.replace_end_byte,
                        ctx.replace_start_char,
                        CompletionKind::AttrKey,
                    );
                    return;
                }
                let result = match crate::jira::notes_attr_key_complete(&db_path, prefix) {
                    Some(r) => r,
                    None => {
                        self.set_status_message(format!(
                            "notes-tab-complete: no attribute starts with `{}`",
                            prefix
                        ));
                        return;
                    }
                };
                let show_message = result.ends_with(':');
                (result, "attribute", show_message)
            }
            AttrCompletionKind::Value { key, prefix } => {
                if prefix.is_empty() {
                    self.set_status_message(
                        "notes-tab-complete: no attribute value to expand".to_string(),
                    );
                    return;
                }
                let matches = crate::jira::notes_attr_value_matches(&db_path, key, prefix);
                if matches.len() >= 2 {
                    self.open_completion_menu(
                        matches,
                        ctx.replace_start_byte,
                        ctx.replace_end_byte,
                        ctx.replace_start_char,
                        CompletionKind::AttrValue,
                    );
                    return;
                }
                let result = match crate::jira::notes_attr_value_complete(&db_path, key, prefix) {
                    Some(r) => r,
                    None => {
                        self.set_status_message(format!(
                            "notes-tab-complete: no value for `{}` starts with `{}`",
                            key, prefix
                        ));
                        return;
                    }
                };
                let show_message = result.ends_with(' ');
                (result, "attribute value", show_message)
            }
        };
        self.query
            .replace_range(ctx.replace_start_byte..ctx.replace_end_byte, &completion);
        let completion_chars = completion.chars().count();
        self.query_cursor = ctx.replace_start_char + completion_chars;
        self.llm_touch();
        self.recompile_regex();
        self.refresh();
        if show_message {
            self.set_status_message(format!(
                "expanded {} `{}`",
                kind_label,
                completion.trim_end()
            ));
        }
    }


    /// Tab-completion of tag (`#`) and correspondent (`@`) names
    /// inside paperless (`<`) mode. Mirrors
    /// `notes_tab_complete_at_cursor`'s word-boundary walk and
    /// single/ambiguous-match handling, but the candidate source
    /// is `self.paperless_state.tag_names` /
    /// `.correspondent_names` (refreshed from the Paperless-ngx
    /// API on every search — see `PaperlessSearchResult`) rather
    /// than a local SQLite database. No `[attr:value]` handling
    /// (paperless mode has no such syntax) and only a single-char
    /// prefix, so this is simpler than the notes/todo/segments/
    /// similar version.
    fn paperless_tab_complete_at_cursor(&mut self) {
        let prefix_len: usize = 1;
        if self.query_cursor < prefix_len {
            return;
        }
        // Walk left from the cursor, stopping at the first
        // character that is NOT alphanumeric or underscore. Same
        // walk as `notes_tab_complete_at_cursor`.
        let mut start_char = self.query_cursor;
        while start_char > prefix_len {
            let prev = start_char - 1;
            let ch = self.query[char_to_byte_index(&self.query, prev)
                ..char_to_byte_index(&self.query, start_char)]
                .chars()
                .next()
                .expect("non-empty slice between char indices");
            if ch == '_' || ch.is_ascii_alphanumeric() {
                start_char = prev;
            } else {
                break;
            }
        }
        // Include a leading `#` or `@` in the word (the walk
        // above stops before it, since neither is alphanumeric).
        if start_char > prefix_len {
            let prev_char_byte = char_to_byte_index(&self.query, start_char - 1);
            let curr_char_byte = char_to_byte_index(&self.query, start_char);
            let prev_ch = self.query[prev_char_byte..curr_char_byte]
                .chars()
                .next()
                .expect("non-empty slice between char indices");
            if prev_ch == '#' || prev_ch == '@' {
                start_char -= 1;
            }
        }
        let start_byte = char_to_byte_index(&self.query, start_char);
        let cursor_byte = char_to_byte_index(&self.query, self.query_cursor);
        let word = &self.query[start_byte..cursor_byte];
        if word.is_empty() {
            self.set_status_message(
                "paperless-tab-complete: no tag or correspondent name to expand".to_string(),
            );
            return;
        }
        let first_char_of_word = word
            .chars()
            .next()
            .expect("word is non-empty, checked above");
        let (names, name, kind, what): (&[String], &str, CompletionKind, &str) =
            match first_char_of_word {
                '#' => (
                    &self.paperless_state.tag_names,
                    &word[1..],
                    CompletionKind::PaperlessTag,
                    "tag",
                ),
                '@' => (
                    &self.paperless_state.correspondent_names,
                    &word[1..],
                    CompletionKind::PaperlessCorrespondent,
                    "correspondent",
                ),
                _ => {
                    // Plain text (title search) — no completion
                    // candidates to offer; Tab is a no-op.
                    return;
                }
            };
        if names.is_empty() {
            self.set_status_message(
                "paperless-tab-complete: no tags/correspondents loaded yet (run a search first)"
                    .to_string(),
            );
            return;
        }
        let lower = name.to_ascii_lowercase();
        let matches: Vec<String> = names
            .iter()
            .filter(|n| n.to_ascii_lowercase().starts_with(&lower))
            .cloned()
            .collect();
        if matches.len() >= 2 {
            self.open_completion_menu(matches, start_byte, cursor_byte, start_char, kind);
            return;
        }
        let Some(completion) = crate::jira::notes_complete_inner(names, name) else {
            self.set_status_message(format!(
                "paperless-tab-complete: no {} starts with `{}`",
                what, name
            ));
            return;
        };
        let prefix_char = first_char_of_word;
        let mut with_prefix = String::from(prefix_char);
        with_prefix.push_str(&completion);
        self.query.replace_range(start_byte..cursor_byte, &with_prefix);
        let completion_chars = with_prefix.chars().count();
        self.query_cursor = start_char + completion_chars;
        self.paperless_touch();
        self.recompile_regex();
        self.refresh();
        if with_prefix.ends_with(' ') {
            self.set_status_message(format!("expanded {} `{}`", what, with_prefix.trim_end()));
        }
    }

    /// Tab-completion for the meta-prefix mode: expand a partial
    /// mode name typed after `'` into that mode's real prefix
    /// character, discarding the typed `'<name>` text entirely (the
    /// meta-prefix text is never a search body — see
    /// `App::apply_prefix_activate_only`).
    ///
    /// Unlike `jira_field_complete_at_cursor` /
    /// `paperless_tab_complete_at_cursor`, there's no word-boundary
    /// walk: the meta-prefix query has no internal delimiters, so
    /// the "word" is simply everything between the prefix char and
    /// the cursor.
    fn meta_tab_complete_at_cursor(&mut self) {
        if !self.is_meta_query() {
            return;
        }
        let prefix_len: usize = 1;
        if self.query_cursor < prefix_len {
            return;
        }
        let prefix_byte = char_to_byte_index(&self.query, prefix_len);
        let cursor_byte = char_to_byte_index(&self.query, self.query_cursor);
        let word = self.query[prefix_byte..cursor_byte].to_string();
        let picker = PrefixPicker::new_filtered(&self.query_prefixes, &word);
        match picker.options.len() {
            0 => {
                self.set_status_message(format!(
                    "meta-prefix: no mode name starts with `{}`",
                    word
                ));
            }
            1 => {
                let target = picker.options[0].prefix;
                self.apply_prefix_activate_only(target);
            }
            _ => {
                self.prefix_picker = Some(picker);
            }
        }
    }

    fn delete_word_backward(&mut self) {
        if let Some(ref mut buf) = self.comment_edit {
            // The comment-edit buffer has no cursor
            // concept — it's just a `String`. Apply
            // the same word-backward logic but
            // operate on the buffer's logical end.
            delete_word_backward_in_string(buf);
            return;
        }
        if self.query_cursor == 0 {
            // Nothing to the left of the cursor —
            // don't flag the query as touched, just
            // bail. Mirrors `backspace`'s "no-op at
            // position 0" contract.
            return;
        }
        // Snapshot the query before the mutation so
        // we can record the OLD query into the OLD
        // mode's history if the leading prefix char
        // is about to change, and commit any
        // in-progress per-mode history recall
        // session. Same pattern as `backspace`.
        let old_query = self.query.clone();
        self.history_exit_recall();
        self.global_history_exit_recall();
        self.query_touched = true;
        // Walk left in *characters*, counting how
        // many we delete. The cursor is in
        // characters, so the index math is
        // straightforward: the new cursor position
        // is `start_of_word`.
        let start_of_word = delete_word_backward_at_cursor(&self.query, self.query_cursor);
        // Apply the deletion as a single `replace`
        // so we don't do N UTF-8-safe `String::remove`
        // calls (each of which has to recompute the
        // byte index). The slice `&self.query[start..end]`
        // is a byte slice; we trust it because
        // `start_of_word` and `self.query_cursor` are
        // both character indices that we've
        // validated to be in-range.
        let start_byte = char_to_byte_index(&self.query, start_of_word);
        let end_byte = char_to_byte_index(&self.query, self.query_cursor);
        self.query.replace_range(start_byte..end_byte, "");
        self.query_cursor = start_of_word;
        // Leading-char change detection (same as
        // `backspace`): if the deletion crossed the
        // mode boundary (e.g. C-w deleted the prefix
        // char), record the OLD query into the OLD
        // mode's history.
        if query_mode_char(&old_query, &self.query_prefixes)
            != query_mode_char(&self.query, &self.query_prefixes)
        {
            self.on_query_mode_change(&old_query);
        }
        self.recompile_regex();
        self.refresh_unless_search_follows();
        self.llm_touch();
        // Fire the per-mode search
        // immediately on the
        // deletion. Same
        // rationale as
        // `push_char` /
        // `backspace`:
        // non-JIRA modes
        // should reflect
        // the user's edit
        // on the same
        // frame.
        self.trigger_text_change_search();
    }

    fn clear_query(&mut self) {
        if let Some(ref mut buf) = self.comment_edit {
            buf.clear();
        } else {
            // Clear-input is a user edit. Exit any
            // in-progress per-mode history recall (the
            // user's typing intent is "blank slate", not
            // "edit the recalled entry"), but do NOT
            // record the cleared query to history —
            // empty queries are skipped by
            // `record_to_mode_history` anyway, and
            // recording just before clearing would
            // capture the about-to-be-discarded text.
            self.history_exit_recall();
            self.global_history_exit_recall();
            self.query.clear();
            self.query_touched = true;
            self.query_regex = None;
            // Cursor at the new (empty) end. Any cursor
            // position from before the clear is now
            // meaningless.
            self.query_cursor = 0;
            self.refresh();
            // Clear-input is a user edit too. If we were
            // in LLM mode, restart the debounce so the
            // user can type a fresh description and have
            // the auto-call fire on the new one. If we
            // just cleared the leading `=`, `llm_touch`
            // will see we're no longer in LLM mode and
            // clear the preview.
            self.llm_touch();
            // Fire the per-mode search
            // (no-op for the
            // empty query: the
            // empty check at the
            // top of
            // `trigger_text_change_search`
            // bails before
            // reaching
            // `refresh()` /
            // `llm_maybe_autocall`).
            // Calling it here is
            // cheap and keeps
            // the call sites
            // uniform — every
            // text-mutating
            // path is wired.
            self.trigger_text_change_search();
        }
    }

    fn start_comment_edit(&mut self) {
        // The edit buffer is shared between
        // two paths:
        //
        // 1. **Local command comment** (the
        //    original behaviour): prefill
        //    with the existing `row.comment`
        //    and save to the local SQLite
        //    `command_comments` table on
        //    `Enter`. Used for non-JIRA
        //    rows.
        //
        // 2. **JIRA add comment** (new):
        //    prefill with an empty string
        //    (the user is composing a
        //    *new* comment, not editing
        //    an existing one — the JIRA
        //    `description` and existing
        //    `comments` are already shown
        //    in the show-output overlay;
        //    Ctrl-E here is a "post a new
        //    comment" action). On `Enter`,
        //    POST to JIRA's REST v2
        //    `add_comment` endpoint. Used
        //    for JIRA rows.
        //
        // The dispatch is keyed on
        // `row.mode == "jira"`. We can't
        // take `&mut self` while also
        // holding a borrow of the
        // selected row, so we copy
        // out the fields we need
        // (`command` and `mode`) and
        // dispatch on those — same
        // pattern as `show_output_view`.
        let selection = self
            .selected_row()
            .map(|r| (r.command.clone(), r.mode.clone(), r.comment.clone()));
        let Some((command, mode, comment)) = selection else {
            return;
        };
        if mode == "jira" {
            // JIRA add-comment path.
            // The buffer is empty
            // (the user is writing a
            // new comment from scratch).
            // The target key is stashed
            // on `self` so `save_comment_edit`
            // can route the
            // buffer to the JIRA
            // add-comment path.
            self.jira_add_comment_target = Some(command.clone());
            self.comment_edit = Some(String::new());
        } else {
            // Local command-comment
            // path. Original
            // behaviour: prefill
            // with the existing
            // comment.
            self.jira_add_comment_target = None;
            self.comment_edit = Some(comment);
        }
    }

    fn cancel_comment_edit(&mut self) {
        self.comment_edit = None;
        // Also clear the JIRA
        // add-comment target. The
        // user pressed `Esc` (or
        // otherwise cancelled) on
        // the buffer; the buffer's
        // tied to the target only
        // for the duration of the
        // edit, so resetting both
        // keeps the state
        // consistent.
        self.jira_add_comment_target = None;
    }

    fn save_comment_edit(&mut self) -> Result<()> {
        // The buffer is shared between
        // two paths (see
        // `start_comment_edit`): a local
        // command comment edit
        // (original behaviour) and a
        // JIRA add-comment POST (new).
        // The dispatch is keyed on
        // `jira_add_comment_target`:
        // - `Some(key)` → JIRA add-comment
        //   path. Spawn a background
        //   thread that POSTs to
        //   JIRA's `add_comment`
        //   endpoint. The buffer
        //   stays open while the
        //   POST is in flight (so
        //   the user can see what
        //   they posted); on
        //   success the buffer
        //   clears and the target
        //   goes back to `None`;
        //   on failure the buffer
        //   stays so the user can
        //   retry.
        // - `None` → local
        //   command-comment path.
        //   INSERT/UPDATE the
        //   SQLite `command_comments`
        //   row and clear the
        //   buffer. Original
        //   behaviour.
        if let Some(key) = self.jira_add_comment_target.clone() {
            // Clone the buffer so
            // the closure can move
            // it into the thread
            // without borrowing
            // `self`.
            let body = self.comment_edit.clone().unwrap_or_default();
            // An empty body is a
            // user error: don't
            // POST an empty
            // comment. Surface a
            // status message and
            // keep the buffer open
            // so the user can
            // type something.
            if body.trim().is_empty() {
                self.set_status_message("JIRA add-comment: body is empty".to_string());
                return Ok(());
            }
            // The fake-client
            // path runs
            // synchronously. Same
            // pattern as
            // `start_jira_comments_fetch`.
            if let Some(client) = self.jira_client.clone() {
                let result = client.add_comment(&key, &body);
                let request = crate::tui::mode::jira::JiraAddCommentRequest {
                    receiver: mpsc::channel().1,
                    cancelled: Arc::new(AtomicBool::new(false)),
                    key: key.clone(),
                    body: body.clone(),
                };
                self.jira_add_comment_in_flight = true;
                self.process_jira_add_comment_result(request, key, result);
                return Ok(());
            }
            // Production path:
            // spawn a background
            // thread.
            let Some(config) = crate::jira::JiraConfig::from_env() else {
                self.set_status_message(crate::jira::JiraError::NotConfigured.to_string());
                return Ok(());
            };
            // Debounce: if a
            // previous POST is
            // still in flight,
            // drop the new one
            // silently (the
            // status message
            // is already
            // "Posting
            // comment...").
            if self.jira_add_comment_in_flight {
                return Ok(());
            }
            let (tx, rx) = mpsc::channel();
            let cancelled = Arc::new(AtomicBool::new(false));
            let cancelled_clone = cancelled.clone();
            let key_for_thread = key.clone();
            let body_for_thread = body.clone();
            std::thread::spawn(move || {
                let client = crate::jira::RestJiraClient::new(config);
                let result = client.add_comment(&key_for_thread, &body_for_thread);
                if !cancelled_clone.load(Ordering::Relaxed) {
                    let _ = tx.send(result);
                }
            });
            self.jira_add_comment_in_flight = true;
            self.jira_add_comment_request = Some(crate::tui::mode::jira::JiraAddCommentRequest {
                receiver: rx,
                cancelled,
                key,
                body,
            });
            self.set_status_message(format!(
                "Posting comment to {}…",
                self.jira_add_comment_request
                    .as_ref()
                    .map(|r| r.key.clone())
                    .unwrap_or_default(),
            ));
            return Ok(());
        }
        // Local command-comment
        // path (original behaviour).
        if let Some(ref comment) = self.comment_edit
            && let Some(row) = self.selected_row()
        {
            self.conn.execute(
                "INSERT INTO command_comments (command, comment) VALUES (?1, ?2) \
                 ON CONFLICT (command) DO UPDATE SET comment = excluded.comment",
                params![row.command, comment],
            )?;
        }
        self.comment_edit = None;
        self.refresh();
        self.refresh_labeled();
        Ok(())
    }


    fn show_output_view(&mut self) {
        // For all lazy-context modes, the selected row's
        // output is populated lazily. Make sure it's loaded
        // before opening the overlay.
        crate::tui::mode::ensure_selected_context(self);
        // The show-output overlay has two
        // distinct entry points:
        //
        // 1. **Generic rows** (regular
        //    history, notes, todos, panes,
        //    directories): the captured
        //    `row.output` is opened
        //    immediately. No network call.
        //
        // 2. **JIRA rows**: the user's
        //    spec wants the overlay to
        //    show the full description
        //    plus a list of comments
        //    sorted newest-first. The
        //    `row.output` is the
        //    4-line preview header +
        //    description body; the
        //    comments need a separate
        //    HTTP fetch (`/rest/api/2/issue/{key}/comment`).
        //    We fire a background
        //    thread (mirroring
        //    `spawn_jira_request` for
        //    searches) and show a
        //    "Loading comments..." status
        //    while the fetch is in
        //    flight. When the result
        //    arrives, the run loop
        //    builds the full overlay
        //    text and opens the view.
        //
        // We can't take `&mut self` while
        // also holding a borrow of the
        // selected row (the borrow
        // checker complains about an
        // immutable borrow outliving the
        // mutable borrow), so we copy
        // out the fields we need (the
        // command and the mode) and
        // dispatch on those.
        let selection = self
            .selected_row()
            .map(|r| {
                // For `preview_only` modes (pane / workspace /
                // session), the row's `output` is metadata
                // (the pane's `tab_id`, an empty string for
                // headers, etc.), not actual content. Use the
                // `preview` field instead so the overlay
                // shows the real pane content rather than the
                // tab_id. For every other mode the historical
                // `output` is the right field (it carries
                // either the captured stdout of a history
                // command, the source-context + callers /
                // callees overlay for symbols, or the JIRA
                // description body).
                let is_preview_only = matches!(
                    r.mode.as_str(),
                    "pane" | "workspace" | "session" | "process"
                );
                let text = if is_preview_only {
                    r.preview.clone()
                } else {
                    r.output.clone()
                };
                (r.command.clone(), r.mode.clone(), text)
            });
        let Some((command, mode, output)) = selection else {
            return;
        };
        if output.is_empty() {
            return;
        }
        if mode == "jira" {
            self.start_jira_comments_fetch(&command);
        } else {
            self.output_view = Some(OutputView {
                text: output,
                scroll: 0,
            });
        }
    }

    fn close_output_view(&mut self) {
        self.output_view = None;
    }



    /// Ask the configured ollama instance for a short
    /// description of what the selected history line
    /// does, then open a full-screen overlay with the
    /// response.
    ///
    /// Behaviour:
    /// - **No row selected** → status message,
    ///   no overlay.
    /// - **LLM not configured** → status message,
    ///   no overlay. We don't open the overlay at
    ///   all; the user would just see a "loading"
    ///   spinner and then an error.
    /// - **LLM call fails** → status message,
    ///   no overlay (we close it before opening so a
    ///   fresh describe can be retried from a clean
    ///   state).
    /// - **Success** → overlay opens with the LLM's
    ///   prose response. The response is trimmed
    ///   of leading/trailing whitespace but otherwise
    ///   rendered as-is.
    ///
    /// The HTTP call is synchronous (matches
    /// `run_llm_query`'s design). Local 7B models
    /// respond in 1-5 seconds; the 30-second
    /// timeout in `OllamaClient` bounds the worst
    /// case. The user explicitly asked for this mode
    /// and accepted the freeze.
    fn start_describe(&mut self) {
        let Some(row) = self.selected_row() else {
            self.set_status_message("Describe: no row selected".to_string());
            return;
        };
        // The describe action
        // asks the LLM to
        // describe the *command*
        // on the selected row.
        // For `#`-mode rows the
        // primary text is the
        // directory (so
        // `row.command` is the
        // directory, not a
        // runnable command) and
        // `row.comment` holds the
        // last command run
        // there. We describe the
        // last command (the
        // interesting artifact)
        // rather than the
        // directory (which the
        // LLM can only describe
        // as a path, not as
        // "what was the user
        // doing here").
        if row.mode == "directory" && row.comment.is_empty() {
            self.set_status_message(
                "Describe: directory has no \
                 captured command to describe"
                    .to_string(),
            );
            return;
        }
        let command = if row.mode == "directory" {
            row.comment.clone()
        } else {
            row.command.clone()
        };
        self.describe_view = None;

        if self.llm.is_none() {
            self.set_status_message(crate::llm::LlmError::NotConfigured.to_string());
            return;
        }

        let prompt = crate::llm::build_describe_prompt(&command);
        self.spawn_llm_request(LlmRequestType::Describe { command }, prompt);
    }

    fn close_describe(&mut self) {
        self.describe_view = None;
    }

    /// Ask the configured ollama instance to correct
    /// the selected history row. On success, opens a
    /// modal overlay showing the original and the
    /// corrected command; the user then presses
    /// `Enter` to stage the corrected command and
    /// exit the TUI, or `Esc` to cancel.
    ///
    /// Behaviour:
    /// - **No row selected** → status message, no
    ///   overlay.
    /// - **LLM not configured** → status message,
    ///   no overlay.
    /// - **LLM call fails** → status message, no
    ///   overlay.
    /// - **LLM response sanitizes to `None`** → status
    ///   message, no overlay. The LLM's response was
    ///   empty or pure commentary; we can't extract
    ///   a command from it.
    /// - **Success** → overlay opens with the
    ///   corrected command (sanitized from the LLM's
    ///   raw response, the same way `run_llm_query`
    ///   does). The user reviews and decides.
    ///
    /// Like `start_describe`, the HTTP call is
    /// synchronous. Local 7B models respond in 1-5
    /// seconds; the 30-second timeout in
    /// `OllamaClient` bounds the worst case.
    fn start_correct(&mut self) {
        let Some(row) = self.selected_row() else {
            self.set_status_message("Correct: no row selected".to_string());
            return;
        };
        // The correct action asks
        // the LLM to fix the
        // *command* on the
        // selected row. For
        // `#`-mode rows the
        // primary text is the
        // directory (so
        // `row.command` is the
        // directory, not a
        // runnable command) and
        // `row.comment` holds the
        // last command run
        // there. We correct the
        // last command (the
        // thing the LLM can
        // actually rewrite); the
        // directory doesn't need
        // a "corrected form".
        if row.mode == "directory" && row.comment.is_empty() {
            self.set_status_message(
                "Correct: directory has no \
                 captured command to correct"
                    .to_string(),
            );
            return;
        }
        let original_command = if row.mode == "directory" {
            row.comment.clone()
        } else {
            row.command.clone()
        };
        // Close any existing overlay first so a
        // re-correct doesn't stack views.
        self.correct_view = None;

        if self.llm.is_none() {
            self.set_status_message(crate::llm::LlmError::NotConfigured.to_string());
            return;
        }

        let prompt = crate::llm::build_correct_prompt(&original_command);
        self.spawn_llm_request(LlmRequestType::Correct { original_command }, prompt);
    }

    fn close_correct(&mut self) {
        self.correct_view = None;
    }

    /// Accept the corrected command from the
    /// `CorrectView` overlay: insert the row into
    /// the history table (with the original command
    /// as the comment for traceability) and stage the
    /// corrected command as the next "selection"
    /// for the parent shell. Called when the user
    /// presses `Enter` in the correct overlay.
    ///
    /// Mirrors `stage_llm_command` (used by
    /// `run_llm_query`) so the on-disk and
    /// in-memory representations stay consistent.
    /// On any DB error we surface a status message
    /// and leave `selection` unset so the TUI
    /// doesn't exit with a half-staged command.
    fn accept_corrected_command(&mut self) {
        let Some(view) = self.correct_view.take() else {
            return;
        };
        // Canonicalize the
        // directory the same way
        // `select_for_run` does, so
        // the dedup index
        // `(command, directory,
        // session_id)` matches
        // across insert and update
        // sites. Without this, two
        // forms of the same path
        // (e.g. `/Users/har/...` and
        // `/Volumes/HUGE/har/...`
        // on macOS) would create
        // separate rows.
        let directory =
            crate::util::canonicalize_directory(&std::env::var("PWD").unwrap_or_default());
        let session_id = std::env::var("SMART_HISTORY_SESSION").unwrap_or_default();
        let insert_result: anyhow::Result<()> = (|| {
            if crate::Config::load().ignores(&view.corrected_command) {
                return Ok(());
            }
            self.conn.execute(
                "INSERT INTO history (command, directory, session_id, exit_code, mode) \
                 VALUES (?1, ?2, ?3, -1, 'command') \
                 ON CONFLICT (command, directory, session_id) DO UPDATE \
                 SET timestamp = (strftime('%s', 'now')), mode = 'command'",
                params![view.corrected_command, directory, session_id],
            )?;
            // The original command is the comment,
            // so the corrected row is self-
            // documenting: the user can later
            // search for the original (typo-laden)
            // text and find the corrected version.
            self.conn.execute(
                "INSERT INTO command_comments (command, comment) VALUES (?1, ?2) \
                 ON CONFLICT (command) DO UPDATE SET comment = excluded.comment",
                params![view.corrected_command, view.original_command],
            )?;
            Ok(())
        })();
        if let Err(e) = insert_result {
            self.set_status_message(format!("Correct: history insert failed: {}", e));
            return;
        }
        self.selection = Some(view.corrected_command.clone());
        self.pick_mode = Some(PickMode::Run);
        self.set_status_message(format!("Correct: {}", view.corrected_command));
    }


    /// Copy something useful to the system clipboard. The pick
    /// order mirrors the user's mental model: if the captured-
    /// output overlay is open, copy its text; otherwise copy the
    /// command of the currently-selected history row. When
    /// nothing is selected, the action is a no-op and a status
    /// message tells the user why.
    ///
    /// Status messages:
    /// - `"Yanked N chars"`  on success
    /// - `"Yank failed: …"`   when arboard cannot reach a clipboard
    /// - `"Nothing to yank"`  when there's no row and no output view
    fn yank_to_clipboard(&mut self) {
        let Some(text) = pick_text_to_yank(self) else {
            self.set_status_message("Nothing to yank".to_string());
            return;
        };
        match copy_to_clipboard(&text) {
            Ok(()) => self.set_status_message(format!(
                "Yanked {} chars to clipboard",
                text.chars().count()
            )),
            Err(e) => self.set_status_message(format!("Yank failed: {}", e)),
        }
    }

    /// Find a filename referenced in the selected history row
    /// and stage `$EDITOR <filename>` as the next selection. The
    /// TUI exits so the parent shell runs the command, which
    /// launches the editor on the file.
    ///
    /// Failure modes (all surfaced as status messages; the TUI
    /// never panics and never silently does nothing):
    /// - No row is selected.
    /// - The row's command has no path-like token.
    /// - The staged command is otherwise empty (defensive).
    ///
    /// On success, `selection` and `pick_mode` are set so the
    /// caller (the dispatcher) returns `true` to terminate the
    /// TUI. The parent shell sees the editor command on stdout
    /// and runs it after the TUI has torn down.
    fn edit_referenced_file(&mut self) {
        let Some(row) = self.selected_row() else {
            self.set_status_message("No command selected".to_string());
            return;
        };
        let Some(path) = find_filename_in_command(&row.command) else {
            self.set_status_message(format!(
                "No filename found in: {}",
                truncate_for_status(&row.command, 40)
            ));
            return;
        };
        // `vi` is POSIX-mandated, so it exists on every
        // supported platform even when the user hasn't set
        // `$EDITOR`. Failing the action with a status message
        // would be a regression vs. the current behaviour where
        // most users get a working editor out of the box.
        let editor = std::env::var("EDITOR")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "vi".to_string());
        // No shell quoting: the parent shell tokenises the
        // staged command on whitespace, so a path with spaces
        // would mis-split. In practice `find_filename_in_command`
        // already strips shell metacharacters when tokenising,
        // and the vast majority of real paths contain no
        // whitespace. Users with spaces-in-paths can still
        // work around it by typing their own command — this
        // action is the convenient 99% case.
        let staged = format!("{} {}", editor, path);
        if staged.trim().is_empty() {
            // Defensive: the inputs are all non-empty so this
            // is unreachable in practice, but we'd rather show
            // a message than stage an empty command and let the
            // shell do something unexpected.
            self.set_status_message("Refusing to stage empty editor command".to_string());
            return;
        }
        self.select_for_editor(staged);
    }



    /// File-type-aware file open for the `/` (files)
    /// mode's `SmartOpen` dispatch. Returns `Some((staged
    /// command, exit))` if the selected file's
    /// extension (lowercase, no leading `.`) maps to a
    /// configured `smart-open.<ext>` entry (or the
    /// `smart-open.default` fallback). Returns
    /// `None` if no row is selected, the row isn't a
    /// file (it's a directory or some other non-file
    /// mode), the file has no extension, or no mapping
    /// is configured for any extension — in which
    /// case the dispatch falls back to the default
    /// `Run` action (open in `$EDITOR`).
    ///
    /// The command is the user-configured shell
    /// command with the file's absolute path
    /// appended (POSIX single-quote escaped) so
    /// paths with spaces / shell metacharacters
    /// can't break the staged command. The
    /// `exit = true` signals the dispatch site to
    /// terminate the TUI (the parent shell then
    /// runs the staged command).
    fn smart_open_for_file(&mut self) -> Option<(String, bool)> {
        // Re-gate on `/` mode so a
        // stray caller can't stage
        // a `bat README.md` (etc.)
        // from a different mode.
        if !self.is_files_query() {
            return None;
        }
        // `smart_action_targets()` returns every marked row when
        // at least one is marked, otherwise just the selected
        // row — same "act on the marked set, else the single
        // selection" contract as the JIRA and todo `SmartOpen`
        // branches. An empty result (nothing selected) falls
        // through to `None` — the dispatch site falls through to
        // `select_for_run`, which is also a no-op on an empty
        // list and surfaces its own "no row selected" message,
        // so we don't duplicate that here.
        let targets = self.smart_action_targets();
        if targets.is_empty() {
            return None;
        }
        // Build one staged command per marked file that has a
        // configured mapping; non-file rows (directories) and
        // files with no mapping are silently skipped rather than
        // aborting the whole batch — the user marked a mix, we
        // open what we can. Only if NOTHING in the batch has a
        // mapping do we return `None` (matches the single-row
        // contract: "nothing to smart-open here, fall through to
        // Run").
        let mut staged_commands: Vec<String> = Vec::new();
        for row in &targets {
            // Only files trigger the extension lookup —
            // directories fall through to the default
            // (cd / workspace create).
            if row.mode != "file" {
                continue;
            }
            // Extract the extension. `Path::extension()` returns
            // the part after the last `.` of the file name, or
            // `None` for dotfiles (which the files-mode walk
            // skips by default anyway) and files with no
            // extension.
            let ext = std::path::Path::new(&row.directory)
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase());
            // Look up the command:
            // 1. exact extension match (case-insensitive) if
            //    the file has one,
            // 2. `default` fallback otherwise.
            //
            // A file without an extension (e.g. a `Makefile`,
            // `LICENSE`) is matched against `default` only, not
            // the empty-string mapping. The user who wants "all
            // extensionless files use `bat`" writes
            // `smart-open.default=bat` — they don't need to add
            // a separate empty-key mapping.
            let cmd = ext
                .as_ref()
                .and_then(|e| self.smart_open_file_commands.get(e))
                .or_else(|| self.smart_open_file_commands.get("default"))
                .cloned();
            let Some(cmd) = cmd else {
                continue;
            };
            // Stage the command with the file's absolute path
            // appended. The command is taken verbatim (the user
            // owns the formatting — `bat --style=plain` works as
            // expected) and the path is POSIX-single-quote
            // escaped so paths with spaces, quotes, or
            // backslashes can't break the staged command.
            let quoted = crate::util::shell_quote(&row.directory);
            staged_commands.push(format!("{} {}", cmd.trim(), quoted));
        }
        if staged_commands.is_empty() {
            return None;
        }
        // Chain multiple files' commands with the same `; `
        // idiom used elsewhere for multi-step staged execution
        // (see the multiplexer bootstrap chaining in
        // `src/tui/actions.rs`) — each runs regardless of the
        // previous one's exit status.
        let staged = staged_commands.join(" ; ");
        // Set pick_mode so the run-
        // loop treats this as a
        // normal `Run`-equivalent
        // selection (the parent's
        // exit code maps through).
        self.selection = Some(staged.clone());
        self.pick_mode = Some(PickMode::Run);
        Some((staged, true))
    }

    /// Set the transient status message. The status bar shows
    /// it for a few seconds and then it's automatically cleared
    /// by `tick_status_message`.
    fn set_status_message(&mut self, msg: String) {
        self.status_message = Some((msg, std::time::Instant::now()));
    }

    /// The current Unix epoch in
    /// seconds. Used by the
    /// date-filter math
    /// (`@today` / `@week` /
    /// `@month` / `@year`
    /// aliases) in both the
    /// notes and todo
    /// `fetch_*` methods so the
    /// `cutoff(now)` window is
    /// computed the same way
    /// everywhere. Returns 0
    /// if the system clock is
    /// somehow before the Unix
    /// epoch (effectively
    /// unreachable in practice);
    /// the fallback keeps the
    /// comparison well-defined.
    fn now_epoch(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
    }

    /// Drop the status message if it has been on screen long
    /// enough. Called from the input loop so the user always
    /// sees fresh feedback after a yank (or any other action that
    /// sets a message), but the message doesn't linger forever.
    fn tick_status_message(&mut self) {
        const MESSAGE_TTL: std::time::Duration = std::time::Duration::from_secs(3);
        if let Some((_, when)) = &self.status_message
            && when.elapsed() > MESSAGE_TTL
        {
            self.status_message = None;
        }
    }

    /// The row the user is currently looking at, regardless of
    /// whether it came from the primary list or the labeled
    /// list. Returns `None` when no row is selected (e.g. empty
    /// history, or the cursor was reset to `None`).
    ///
    /// The cursor in `list_state` is an index into the *merged*
    /// list, not just `self.rows`. That's important when a row
    /// lives only in `self.labeled_rows` (e.g. a "very old"
    /// labeled row from a different session that the active
    /// `Mode::Sess` filter excludes from `self.rows`). The old
    /// `self.rows.get(i)` lookup silently returned `None` for
    /// such rows, which made `select_for_run` and friends do
    /// nothing — the user reported the resulting symptom as
    /// "the command line stays empty when I select a very old
    /// labelled item". Reading from the merged list fixes it.
    fn selected_row(&self) -> Option<&HistoryRow> {
        self.list_state
            .selected()
            .and_then(|i| self.merged_rows.get(i))
    }

    /// Rows to act on for a "smart" bulk-capable action: every
    /// marked row (in `merged_rows` order, so the result matches
    /// on-screen order) when at least one row is marked,
    /// otherwise just the currently selected row (empty when
    /// nothing is selected). Shared by the `Action::SmartOpen`
    /// branches that can meaningfully act on more than one row
    /// (JIRA open, todo mark-done, files smart-open) — the
    /// overlay-opening branches (codegraph/tags callers-callees
    /// picker) don't use this and stay single-row, since a
    /// picker overlay can't sensibly show N rows' relations at
    /// once.
    fn smart_action_targets(&self) -> Vec<HistoryRow> {
        if self.marked_ids.is_empty() {
            self.selected_row().cloned().into_iter().collect()
        } else {
            self.merged_rows
                .iter()
                .filter(|r| self.marked_ids.contains(&mark_key(r)))
                .cloned()
                .collect()
        }
    }

    fn is_comment_editing(&self) -> bool {
        self.comment_edit.is_some()
    }

    fn is_output_viewing(&self) -> bool {
        self.output_view.is_some()
    }

    fn is_describe_viewing(&self) -> bool {
        self.describe_view.is_some()
    }

    fn is_correct_viewing(&self) -> bool {
        self.correct_view.is_some()
    }

    fn is_help_viewing(&self) -> bool {
        self.help_view.is_some()
    }

    fn open_help(&mut self) {
        self.help_view = Some(HelpView { scroll: 0 });
    }

    fn close_help(&mut self) {
        self.help_view = None;
    }

    fn is_prefix_help_viewing(&self) -> bool {
        self.prefix_help_view.is_some()
    }

    fn open_prefix_help(&mut self, mode: Option<crate::tui::mode::ModeKind>) {
        self.prefix_help_view = Some(PrefixHelpView { scroll: 0, mode });
    }

    fn close_prefix_help(&mut self) {
        self.prefix_help_view = None;
    }

    fn is_command_menu_open(&self) -> bool {
        self.command_menu.is_some()
    }

    fn open_command_menu(&mut self) {
        self.command_menu = Some(CommandMenu::new(&self.command_menu_recent));
    }

    fn close_command_menu(&mut self) {
        self.command_menu = None;
    }

    fn is_prefix_picker_open(&self) -> bool {
        self.prefix_picker.is_some()
    }

    fn open_prefix_picker(&mut self) {
        let first = self.query.chars().next();
        let current =
            first.and_then(|c| self.query_prefixes.all_chars().contains(&c).then_some(c));
        // Newest-first, matching `cycle_recent_prefix_modes`.
        let mut recent: Vec<crate::tui::mode::ModeKind> =
            self.mode_use_generation.keys().copied().collect();
        recent.sort_by_key(|m| {
            std::cmp::Reverse(self.mode_use_generation.get(m).copied().unwrap_or(0))
        });
        self.prefix_picker = Some(PrefixPicker::new(&self.query_prefixes, current, &recent));
    }

    fn close_prefix_picker(&mut self) {
        self.prefix_picker = None;
    }


    /// The mode char of the current `self.query` (or
    /// `MODE_NONE` for plain no-prefix). The leading char is
    /// the mode identity — every prefix mode owns a
    /// `Vec<String>` of past queries in
    /// [`App::mode_query_history`], and the plain history lives
    /// under the `MODE_NONE` key. The empty query is treated
    /// as plain (no mode) so the "no history yet" case doesn't
    /// accidentally claim a mode.
    fn current_mode_char(&self) -> char {
        query_mode_char(&self.query, &self.query_prefixes)
    }

    /// Record `query` into the history of the given mode char.
    /// The query is recorded as-is (preserving its leading
    /// prefix char) so recalling it later puts the user back
    /// in the same mode. Empty / whitespace-only queries are
    /// skipped (no point recalling them). Consecutive
    /// duplicates are skipped so rapid re-runs of the same
    /// command don't bloat the history. The history is capped
    /// at 100 entries per mode; older entries are dropped
    /// from the tail (oldest end).
    ///
    /// Called from three places:
    /// 1. **Mode transition** (the leading char of the query
    ///    changed via backspace or push_char) — the OLD query
    ///    is recorded to the OLD mode's history via
    ///    [`App::on_query_mode_change`].
    /// 2. **Run** (the user picked a row and is exiting) — the
    ///    final query (with its prefix) is recorded to the
    ///    current mode's history.
    /// 3. **Tests** directly.
    fn record_to_mode_history(&mut self, mode_char: char, query: &str) {
        if query.trim().is_empty() {
            return;
        }
        let entry = self.mode_query_history.entry(mode_char).or_default();
        // Consecutive dedup: skip if the query is identical
        // to the most recent entry. Without this, the user
        // picking the same row three times in a row would
        // add three identical copies to the history and
        // the C-p recall would feel broken (cycling through
        // duplicates to get to the actual previous query).
        if entry.first().map(String::as_str) == Some(query) {
            return;
        }
        entry.insert(0, query.to_string());
        // Cap at 100 entries per mode so a long-lived TUI
        // session can't grow the JSON file unbounded.
        const MAX: usize = 100;
        if entry.len() > MAX {
            entry.truncate(MAX);
        }
    }

    /// Call when the leading char of `self.query` is about to
    /// change (e.g. user backspaced the prefix and is now in
    /// plain mode, or typed a new prefix over the leading
    /// char in LLM mode). Records the OLD query (with its
    /// previous mode) into the old mode's history, and
    /// resets the recall state for the new mode so the new
    /// mode starts at "live" (no draft, no recalled entry).
    ///
    /// The OLD query is passed in by the caller because by the
    /// time the leading char has actually changed, the OLD
    /// query is gone from `self.query` (it was mutated to
    /// the new form). Callers compute the OLD query before
    /// the mutation, then call this helper after.
    fn on_query_mode_change(&mut self, old_query: &str) {
        let old_mode = query_mode_char(old_query, &self.query_prefixes);
        self.record_to_mode_history(old_mode, old_query);
        self.record_to_global_history(old_query);
        // Reset the NEW mode's recall state. The user just
        // switched modes; their prior recall session (in the
        // old mode) is implicitly dropped. The new mode
        // starts at "live" so the first C-p recalls the new
        // mode's own history, not a leftover from the old
        // mode.
        let new_mode = self.current_mode_char();
        self.mode_query_history_index.insert(new_mode, None);
        self.mode_query_drafts.remove(&new_mode);
    }

    /// Exit recall mode (if active) and discard the saved
    /// draft. Called by `push_char`, `backspace`, and
    /// `clear_query`: any keystroke that mutates the query
    /// commits the recall session, so the user's edits become
    /// the "live" query and the next C-p starts a fresh
    /// recall cycle.
    fn history_exit_recall(&mut self) {
        let mode = self.current_mode_char();
        if self
            .mode_query_history_index
            .get(&mode)
            .copied()
            .flatten()
            .is_some()
        {
            self.mode_query_history_index.insert(mode, None);
            // The draft was the user's pre-recall
            // in-progress text. They've now edited the
            // recalled entry (or the live query) and
            // diverged from it, so the draft is no
            // longer relevant. Dropping it here means a
            // later C-n past the newest history entry
            // lands on an empty query (rather than
            // restoring a stale draft the user
            // intentionally diverged from).
            self.mode_query_drafts.remove(&mode);
        }
    }

    /// Move to the previous (older) entry in the current
    /// mode's history. Readline `previous-history`
    /// semantics:
    /// - From the live query (history_index = None): save
    ///   the in-progress query as a "draft" and load the
    ///   newest history entry.
    /// - From a recalled entry: move one step older
    ///   (index + 1, clamped at the oldest).
    /// - At the oldest entry: stay.
    /// - No history for this mode: no-op.
    fn history_previous(&mut self) {
        let mode = self.current_mode_char();
        let n = self
            .mode_query_history
            .get(&mode)
            .map(|v| v.len())
            .unwrap_or(0);
        if n == 0 {
            return;
        }
        let idx = self
            .mode_query_history_index
            .get(&mode)
            .copied()
            .flatten();
        match idx {
            None => {
                // Save the current in-progress query as
                // the draft for this mode (only the first
                // time we enter recall — re-recalling after
                // C-n back to draft is a no-op for the
                // draft, which `history_exit_recall`
                // would have already cleared).
                if !self.mode_query_drafts.contains_key(&mode) {
                    self.mode_query_drafts.insert(mode, self.query.clone());
                }
                let entry = self
                    .mode_query_history
                    .get(&mode)
                    .and_then(|v| v.first().cloned());
                if let Some(q) = entry {
                    self.query = q;
                    self.query_cursor = self.query.chars().count();
                    self.query_touched = true;
                    self.recompile_regex();
                    self.mode_query_history_index.insert(mode, Some(0));
                    self.refresh();
                }
            }
            Some(i) => {
                if i + 1 < n {
                    let next_i = i + 1;
                    let entry = self
                        .mode_query_history
                        .get(&mode)
                        .and_then(|v| v.get(next_i).cloned());
                    if let Some(q) = entry {
                        self.query = q;
                        self.query_cursor = self.query.chars().count();
                        self.query_touched = true;
                        self.recompile_regex();
                        self.mode_query_history_index.insert(mode, Some(next_i));
                        self.refresh();
                    }
                }
                // else: at oldest, stay
            }
        }
    }

    /// Move to the next (newer) entry in the current mode's
    /// history. Readline `next-history` semantics:
    /// - From the live query (history_index = None): no-op.
    /// - From the newest entry (index = 0): restore the
    ///   saved draft (or empty if no draft) and exit recall.
    /// - From a recalled entry: move one step newer
    ///   (index - 1).
    fn history_next(&mut self) {
        let mode = self.current_mode_char();
        let Some(i) = self
            .mode_query_history_index
            .get(&mode)
            .copied()
            .flatten()
        else {
            return; // already at the live query
        };
        if i == 0 {
            // Restore the draft and exit recall mode. The
            // draft is the in-progress query the user had
            // before they started recalling; clearing the
            // `mode_query_history_index` means subsequent
            // C-p starts a fresh recall cycle.
            let draft = self.mode_query_drafts.remove(&mode);
            self.query = draft.unwrap_or_default();
            self.query_cursor = self.query.chars().count();
            self.query_touched = true;
            self.recompile_regex();
            self.mode_query_history_index.insert(mode, None);
            self.refresh();
        } else {
            let next_i = i - 1;
            let entry = self
                .mode_query_history
                .get(&mode)
                .and_then(|v| v.get(next_i).cloned());
            if let Some(q) = entry {
                self.query = q;
                self.query_cursor = self.query.chars().count();
                self.query_touched = true;
                self.recompile_regex();
                self.mode_query_history_index.insert(mode, Some(next_i));
                self.refresh();
            }
        }
    }

    /// True if the user is currently recalling a history
    /// entry in the active mode (i.e. the live `self.query`
    /// was loaded by C-p / C-n, not typed). Used by the
    /// status bar to show "N/M" or similar so the user
    /// knows they're in recall mode. Currently unconsumed;
    /// retained for the future status-bar integration. Marked
    /// `#[allow(dead_code)]` so the public-but-unused method
    /// doesn't trip the unused-warning lint.
    #[allow(dead_code)]
    fn history_is_recalling(&self) -> bool {
        self.mode_query_history_index
            .get(&self.current_mode_char())
            .copied()
            .flatten()
            .is_some()
    }

    /// Record `query` into the GLOBAL (cross-mode) history.
    /// Cross-mode counterpart to `record_to_mode_history`: same
    /// empty/whitespace skip and consecutive-dedup rules, same
    /// two call sites (`select_for_run`, `on_query_mode_change`),
    /// but one flat newest-first list instead of one per mode.
    fn record_to_global_history(&mut self, query: &str) {
        if query.trim().is_empty() {
            return;
        }
        if self.global_query_history.first().map(String::as_str) == Some(query) {
            return;
        }
        self.global_query_history.insert(0, query.to_string());
        // Cap higher than the per-mode 100 (`record_to_mode_history`)
        // since this list aggregates every mode at once.
        const MAX: usize = 200;
        if self.global_query_history.len() > MAX {
            self.global_query_history.truncate(MAX);
        }
    }

    /// Exit global recall mode (if active) and discard the saved
    /// draft. Cross-mode counterpart to `history_exit_recall`;
    /// called at the same 4 call sites (`push_char`, `backspace`,
    /// `delete_word_backward`, `clear_query`) — any keystroke
    /// that mutates the query commits recall.
    fn global_history_exit_recall(&mut self) {
        if self.global_query_history_index.is_some() {
            self.global_query_history_index = None;
            self.global_query_draft = None;
        }
    }

    /// Move to the previous (older) entry in the GLOBAL
    /// (cross-mode) query history. Same readline semantics as
    /// `history_previous`, over `global_query_history` instead
    /// of a per-mode slice. Recalling an entry restores its
    /// ORIGINAL leading prefix char (it's part of the stored
    /// string, same as `mode_query_history`'s entries), so
    /// `refresh()` naturally switches the app back into whatever
    /// mode that query was typed in.
    fn global_history_previous(&mut self) {
        let n = self.global_query_history.len();
        if n == 0 {
            return;
        }
        match self.global_query_history_index {
            None => {
                if self.global_query_draft.is_none() {
                    self.global_query_draft = Some(self.query.clone());
                }
                if let Some(q) = self.global_query_history.first().cloned() {
                    self.query = q;
                    self.query_cursor = self.query.chars().count();
                    self.query_touched = true;
                    self.recompile_regex();
                    self.global_query_history_index = Some(0);
                    self.refresh();
                }
            }
            Some(i) => {
                if i + 1 < n {
                    let next_i = i + 1;
                    if let Some(q) = self.global_query_history.get(next_i).cloned() {
                        self.query = q;
                        self.query_cursor = self.query.chars().count();
                        self.query_touched = true;
                        self.recompile_regex();
                        self.global_query_history_index = Some(next_i);
                        self.refresh();
                    }
                }
                // else: at oldest, stay
            }
        }
    }

    /// Move to the next (newer) entry in the GLOBAL query
    /// history. Same semantics as `history_next`, over
    /// `global_query_history`.
    fn global_history_next(&mut self) {
        let Some(i) = self.global_query_history_index else {
            return; // already at the live query
        };
        if i == 0 {
            let draft = self.global_query_draft.take();
            self.query = draft.unwrap_or_default();
            self.query_cursor = self.query.chars().count();
            self.query_touched = true;
            self.recompile_regex();
            self.global_query_history_index = None;
            self.refresh();
        } else {
            let next_i = i - 1;
            if let Some(q) = self.global_query_history.get(next_i).cloned() {
                self.query = q;
                self.query_cursor = self.query.chars().count();
                self.query_touched = true;
                self.recompile_regex();
                self.global_query_history_index = Some(next_i);
                self.refresh();
            }
        }
    }

    /// Load the GLOBAL (cross-mode) query history from
    /// `<db_dir>/global_query_history.json` if it exists. Called
    /// once at TUI start alongside `load_mode_history_from_disk`.
    /// Missing / malformed / unreadable files are silently
    /// treated as "no history" — a corrupt sidecar must never
    /// block the TUI from launching.
    fn load_global_history_from_disk(&mut self) {
        let Some(path) = self.global_history_path() else {
            return;
        };
        let Ok(contents) = std::fs::read_to_string(&path) else {
            return;
        };
        match serde_json::from_str::<Vec<String>>(&contents) {
            Ok(list) => {
                self.global_query_history = list;
            }
            Err(_) => {
                self.global_query_history.clear();
            }
        }
    }

    /// Persist the GLOBAL query history to
    /// `<db_dir>/global_query_history.json`. Called at TUI exit
    /// alongside `persist_mode_history_to_disk`. The draft/index
    /// are NOT persisted (session-local only), matching the
    /// per-mode history's contract.
    fn persist_global_history_to_disk(&self) {
        let Some(path) = self.global_history_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(s) = serde_json::to_string_pretty(&self.global_query_history) {
            let _ = std::fs::write(&path, s);
        }
    }

    /// Resolve `<db_dir>/global_query_history.json`. A separate
    /// file from `mode_history_path()`'s (`query_history.json`)
    /// so the two independent on-disk formats (`HashMap<char,
    /// Vec<String>>` vs a flat `Vec<String>`) don't need to share
    /// a schema. Returns `None` if `HOME` is unset.
    fn global_history_path(&self) -> Option<std::path::PathBuf> {
        let home = std::env::var("HOME").ok()?;
        Some(
            std::path::PathBuf::from(home)
                .join(".local")
                .join("cache")
                .join("smarthistory")
                .join("global_query_history.json"),
        )
    }

    /// Load the per-mode query history from
    /// `<db_dir>/query_history.json` if it exists. Called
    /// once at TUI start (from `run_tui_to_stdout`) so the
    /// user's recall state survives across sessions.
    /// Missing / malformed / unreadable files are silently
    /// treated as "no history" — a corrupt sidecar must
    /// never block the TUI from launching.
    fn load_mode_history_from_disk(&mut self) {
        let Some(path) = self.mode_history_path() else {
            return;
        };
        let Ok(contents) = std::fs::read_to_string(&path) else {
            return;
        };
        match serde_json::from_str::<std::collections::HashMap<char, Vec<String>>>(&contents) {
            Ok(map) => {
                self.mode_query_history = map;
            }
            Err(_) => {
                // Corrupt file (e.g. hand-edited, partial
                // write, schema mismatch). Drop it and
                // start fresh so the user isn't stuck in a
                // broken state. Future writes overwrite
                // the bad file.
                self.mode_query_history.clear();
            }
        }
    }

    /// Persist the current per-mode query history to
    /// `<db_dir>/query_history.json`. Called at TUI exit
    /// (from `run_tui_to_stdout`, near the session file
    /// save). Sessions/drafts/history_index are NOT
    /// persisted — only the history vectors — so the user
    /// always starts the next session in a clean
    /// "live query" state.
    fn persist_mode_history_to_disk(&self) {
        let Some(path) = self.mode_history_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        match serde_json::to_string_pretty(&self.mode_query_history) {
            Ok(s) => {
                let _ = std::fs::write(&path, s);
            }
            Err(_) => {
                // Serialization failed (shouldn't happen
                // for `HashMap<char, Vec<String>>`); skip
                // the write. The user's history is lost
                // for this session, but the TUI continues
                // to work.
            }
        }
    }

    /// Resolve `<db_dir>/query_history.json`. Returns
    /// `None` if `HOME` is unset (so the path is
    /// unresolvable). The directory is shared with the
    /// smarthistory database (`~/.local/cache/smarthistory/`).
    fn mode_history_path(&self) -> Option<std::path::PathBuf> {
        let home = std::env::var("HOME").ok()?;
        Some(
            std::path::PathBuf::from(home)
                .join(".local")
                .join("cache")
                .join("smarthistory")
                .join("query_history.json"),
        )
    }


    /// True when the tab-completion
    /// menu is open. The completion
    /// menu is a sibling of the
    /// command palette, theme
    /// picker, and prefix picker —
    /// it sits above the help
    /// overlay and below the
    /// command palette in the
    /// input-handler hierarchy.
    fn is_completion_menu_open(&self) -> bool {
        self.completion_menu.is_some()
    }

    /// Open the completion menu with
    /// the given candidates. Called
    /// from the tab-completion path
    /// when the completion is
    /// ambiguous (2+ matches). The
    /// caller supplies the byte
    /// range in `self.query` that
    /// the original prefix occupied
    /// (so the menu knows exactly
    /// what to replace when the
    /// user commits a candidate)
    /// and the kind of completion
    /// (so the menu formats the
    /// selected candidate with the
    /// right prefix / suffix).
    fn open_completion_menu(
        &mut self,
        candidates: Vec<String>,
        replace_start_byte: usize,
        replace_end_byte: usize,
        replace_start_char: usize,
        kind: CompletionKind,
    ) {
        self.completion_menu = Some(CompletionMenu::new(
            candidates,
            replace_start_byte,
            replace_end_byte,
            replace_start_char,
            kind,
        ));
    }

    /// Close the completion menu
    /// without applying a candidate.
    /// Called when the user presses
    /// `Esc` or the `Cancel` binding
    /// while the menu is open. The
    /// query is left exactly as it
    /// was when the menu opened.
    fn close_completion_menu(&mut self) {
        self.completion_menu = None;
    }

    fn is_theme_picker_open(&self) -> bool {
        self.theme_picker.is_some()
    }

    fn is_key_bindings_editor_open(&self) -> bool {
        self.key_bindings_editor.is_some()
    }

    fn open_key_bindings_editor(&mut self) {
        self.key_bindings_editor = Some(KeyBindingsEditor::new());
    }

    fn close_key_bindings_editor(&mut self) {
        self.key_bindings_editor = None;
    }

    /// Apply `spec` as `action`'s new (sole) binding, immediately
    /// in-memory, and best-effort persist it to the config file. A
    /// write failure surfaces as a status message but never rolls back
    /// the in-memory rebind — same "in-memory choice still applies for
    /// this session" policy `close_theme_picker_commit` uses.
    fn commit_key_binding(&mut self, action: Action, spec: KeySpec) {
        self.bindings.set(action, vec![spec]);
        let spec_str = format_key_spec(spec);
        match write_key_binding_to_config(action, &[spec]) {
            Ok(()) => {
                self.set_status_message(format!("bound {} to {}", action.display_name(), spec_str))
            }
            Err(e) => self.set_status_message(format!(
                "{} is now bound to {} for this session, but the change was not persisted: {}",
                action.display_name(),
                spec_str,
                e
            )),
        }
    }

    /// Unbind `action`, immediately in-memory, and best-effort persist
    /// `key.<config_key>=none` to the config file. Same
    /// never-rolls-back-on-write-failure policy as `commit_key_binding`.
    fn unbind_key_binding(&mut self, action: Action) {
        self.bindings.unbind(action);
        match write_key_binding_to_config(action, &[]) {
            Ok(()) => self.set_status_message(format!("unbound {}", action.display_name())),
            Err(e) => self.set_status_message(format!(
                "{} is now unbound for this session, but the change was not persisted: {}",
                action.display_name(),
                e
            )),
        }
    }

    /// Apply `spec` as `action`'s new (sole) binding, same as
    /// `commit_key_binding`, but first strips `spec` out of `other`'s
    /// binding list (leaving any of `other`'s other keys intact) so the
    /// two actions don't end up racing for the same key after the user
    /// confirms a conflict in the key-bindings editor. Both mutations are
    /// applied in-memory unconditionally; either write failure is folded
    /// into one combined status message rather than the second call
    /// silently overwriting the first's.
    fn commit_key_binding_over_conflict(&mut self, action: Action, spec: KeySpec, other: Action) {
        let remaining: Vec<KeySpec> = self
            .bindings
            .specs(other)
            .iter()
            .copied()
            .filter(|s| !(s.code == spec.code && s.modifiers == spec.modifiers))
            .collect();
        self.bindings.set(other, remaining.clone());
        let other_result = write_key_binding_to_config(other, &remaining);

        self.bindings.set(action, vec![spec]);
        let action_result = write_key_binding_to_config(action, &[spec]);

        let spec_str = format_key_spec(spec);
        let mut message = format!(
            "bound {} to {} (removed it from {})",
            action.display_name(),
            spec_str,
            other.display_name()
        );
        if let Err(e) = other_result {
            message = format!(
                "{} — but removing it from {} was not persisted: {}",
                message,
                other.display_name(),
                e
            );
        }
        if let Err(e) = action_result {
            message = format!("{} — but binding {} was not persisted: {}", message, action.display_name(), e);
        }
        self.set_status_message(message);
    }

    fn is_add_entry_dialog_open(&self) -> bool {
        self.add_entry_dialog.is_some()
    }

    fn close_add_entry_dialog(&mut self) {
        self.add_entry_dialog = None;
    }

    fn open_theme_picker(&mut self) {
        self.theme_picker = Some(ThemePicker::new(self.theme));
    }

    fn is_note_compose_open(&self) -> bool {
        self.note_compose.is_some()
    }

    /// Open the multi-line note/todo compose overlay
    /// (`Action::ComposeNoteEntry`, `F2` by default). Available
    /// in `@` (Notes) mode (creates a note) and `!` (Todo) mode
    /// (creates a todo); a no-op with a status message
    /// elsewhere. A second invocation while the dialog is
    /// already open is also a no-op — keeps the existing buffer
    /// rather than resetting the user's typing, same policy as
    /// `open_add_entry_dialog`.
    fn open_note_compose_dialog(&mut self) {
        if self.note_compose.is_some() {
            return;
        }
        let todo = self.is_todo_query();
        if !todo && !self.is_notes_query() {
            self.set_status_message(
                "Compose is only available in Notes (@) or Todo (!) mode".to_string(),
            );
            return;
        }
        self.note_compose = Some(crate::tui::state::NoteComposeDialog {
            todo,
            text: String::new(),
            cursor: 0,
        });
    }

    /// Open the two-field
    /// `create-note` dialog
    /// (Title + Content +
    /// inline completion for
    /// `@`-prefixed note
    /// links and `#`-prefixed
    /// tags). The dialog is
    /// mode-agnostic — it can
    /// be opened from any
    /// prefix mode (history,
    /// panes, notes, …) so the
    /// user can capture a
    /// thought without first
    /// switching to notes
    /// mode. The completion
    /// candidates are loaded
    /// lazily (on the first
    /// `@` or `#` typed) from
    /// the configured
    /// `notes.database` via
    /// `note_search`'s
    /// `DatabaseService`.
    ///
    /// On `Ctrl-S` the dialog
    /// formats the body as a
    /// level-3 heading
    /// (`### TITLE [[LINKS]] #TAGS`)
    /// followed by a
    /// `[time:: HH:MM]` line
    /// and the user's content,
    /// then appends it to the
    /// same `# Yournal` section
    /// of the daily note that
    /// the legacy `@new` uses
    /// (`note_search::commands::create_note`).
    /// The tag/link heading is
    /// extracted from BOTH the
    /// Title and Content
    /// fields.
    fn open_note_create_dialog(&mut self) {
        if self.note_create.is_some() {
            return;
        }
        let (title, content) = self.note_create_prefill_from_selection();
        let title_cursor = title.chars().count();
        let content_cursor = content.chars().count();
        self.note_create = Some(crate::tui::state::NoteCreateDialog {
            title,
            title_cursor,
            content,
            content_cursor,
            // Default the user to the
            // Title field on first
            // open — the Title is the
            // "what is this note"
            // field, the natural
            // starting point. Cursors
            // above are placed at the
            // END of any prefilled
            // text so typing appends
            // rather than overwriting.
            active_field: crate::tui::state::NoteCreateField::Title,
            completion: None,
            confirm_discard: false,
            select_all: false,
        });
    }

    /// Same as `open_note_create_dialog`, but the Title/Content are
    /// given explicitly instead of derived from the currently
    /// selected row — used by `smarthistory create-note
    /// --title/--content`, which has no TUI row selection to
    /// prefill from (the TUI hasn't started yet when the CLI flags
    /// are parsed).
    fn open_note_create_dialog_prefilled(&mut self, title: String, content: String) {
        if self.note_create.is_some() {
            return;
        }
        let title_cursor = title.chars().count();
        let content_cursor = content.chars().count();
        self.note_create = Some(crate::tui::state::NoteCreateDialog {
            title,
            title_cursor,
            content,
            content_cursor,
            active_field: crate::tui::state::NoteCreateField::Title,
            completion: None,
            confirm_discard: false,
            select_all: false,
        });
    }

    /// Pre-fill the create-note dialog's Title/Content from the
    /// currently selected row, so `Ctrl-I` (create-note) captures
    /// whatever the user was just looking at instead of starting
    /// from a blank dialog. Returns `(String::new(), String::new())`
    /// when nothing is selected.
    ///
    /// - **Question row** (`row.mode == "question"`): title = the
    ///   question text, with the leading question-prefix char
    ///   stripped (`stage_question` stores the row's `command` as
    ///   `<prefix><description>`); content = the LLM's stored
    ///   answer (`row.output`).
    /// - **Note row** (`row.mode == "note"`): content = a
    ///   `[[wiki-link]]` to the note — filename with the `.md`
    ///   extension stripped, the same link form `note_search`'s own
    ///   tag/link completion uses (`crate::jira::notes_link_matches`)
    ///   — so it round-trips through `extract_links_and_tags` into
    ///   the note's heading exactly like a user-typed `[[link]]`
    ///   would.
    /// - **JIRA row** (`row.mode == "jira"`): content = a standard
    ///   markdown link `[KEY](browse-url)` to the issue. Falls back
    ///   to the bare key (no link) when JIRA isn't configured — see
    ///   `crate::jira::JiraConfig::from_env`.
    /// - **Everything else** (plain history rows and every other
    ///   mode — todo/segments/similar/paperless/browser/files/tags/
    ///   codegraph/ag/directories/panes/llm): content = the row's
    ///   command text wrapped in a fenced ```bash block.
    fn note_create_prefill_from_selection(&self) -> (String, String) {
        let Some(row) = self.selected_row() else {
            return (String::new(), String::new());
        };
        match row.mode.as_str() {
            "question" => {
                let prefix = self.query_prefixes.question;
                let title = row
                    .command
                    .strip_prefix(prefix)
                    .unwrap_or(&row.command)
                    .to_string();
                (title, row.output.clone())
            }
            "note" => {
                let name = row.command.strip_suffix(".md").unwrap_or(&row.command);
                (String::new(), format!("[[{}]]", name))
            }
            "jira" => {
                let key = row.command.clone();
                let content = match crate::jira::JiraConfig::from_env() {
                    Some(cfg) => format!("[{}]({})", key, cfg.browse_url(&key)),
                    None => key,
                };
                (String::new(), content)
            }
            _ => (String::new(), format!("```bash\n{}\n```", row.command)),
        }
    }

    /// Open the "create JIRA issue" dialog (`Action::CreateJiraIssue`),
    /// pre-filled from the currently-selected row when it's a note or
    /// a JIRA issue (see the `match` below), empty otherwise.
    ///
    /// Refuses to open (status message only) when JIRA isn't
    /// configured, or when there are no selectable projects
    /// (`JiraConfig::available_projects` empty — nothing for the
    /// Project field to select from).
    fn open_create_jira_issue_dialog(&mut self) {
        let Some(config) = crate::jira::JiraConfig::from_env() else {
            self.set_status_message(crate::jira::JiraError::NotConfigured.to_string());
            return;
        };
        if config.available_projects.is_empty() {
            self.set_status_message(
                "no JIRA projects configured — set JIRA_AVAILABLE_PROJECTS or JIRA_PROJECT"
                    .to_string(),
            );
            return;
        }
        let (subject, description, labels, source_key, prefill_loading) = self
            .jira_dialog_row_prefill(String::new(), String::new(), String::new());
        self.open_create_jira_issue_dialog_with(
            config,
            subject,
            description,
            labels,
            0,
            0,
            Vec::new(),
            Vec::new(),
            source_key,
            prefill_loading,
        );
    }

    /// Pre-fill (subject, description, labels, source_key,
    /// prefill_loading) from the currently-selected row — extracted from
    /// `open_create_jira_issue_dialog` so
    /// `open_create_jira_issue_dialog_from_template` can reuse the
    /// identical row-prefill logic, just seeded with different starting
    /// defaults for the "nothing selected / non-note/jira row" fallback
    /// case (a template's own `summary:`/`labels:`/body, instead of
    /// always empty). Per the confirmed design, row-based prefill always
    /// wins over a template's values when a note/JIRA row IS selected —
    /// the `defaults` are only ever used in the `_ => {}` fallback below.
    fn jira_dialog_row_prefill(
        &mut self,
        subject_default: String,
        description_default: String,
        labels_default: String,
    ) -> (String, String, String, Option<String>, bool) {
        let mut subject = subject_default;
        let mut description = description_default;
        let mut labels = labels_default;
        let mut source_key = None;
        let mut prefill_loading = false;
        // Pre-fill differently depending on what's selected — same
        // "match on row.mode" shape `note_create_prefill_from_selection`
        // above already uses, just with different (and in the JIRA
        // case, async) content per branch.
        if let Some(row) = self.selected_row() {
            match row.mode.as_str() {
                "note" => {
                    let content = self.read_note_preview(&row.command);
                    let name = row.command.strip_suffix(".md").unwrap_or(&row.command);
                    subject = name.to_string();
                    // Tags are extracted from the FULL content (including
                    // frontmatter) — a note's `type:`/other frontmatter
                    // fields are a common place for `#tags` to live (see
                    // the live `project/fahrrad.md` case: `type: #project`).
                    // Only the Description field strips the frontmatter
                    // block below — JIRA has no use for a note's metadata
                    // header, just its body.
                    let (_, tags) = crate::tui::state::extract_links_and_tags(&content);
                    labels = tags.join(", ");
                    description = strip_note_frontmatter(&content);
                }
                "jira" => {
                    // `row`'s cached data doesn't carry labels at
                    // all (dropped when the row was built — see
                    // `process_jira_result`), and its `description`
                    // is embedded in a hand-formatted text blob
                    // alongside Status/Priority/Due/Assignee lines,
                    // not the clean plain text `JiraIssue.description`
                    // carries. Rather than fragile-parse that blob,
                    // Subject is filled immediately from `row.comment`
                    // (already the clean summary, no fetch needed);
                    // Description/Labels start with a loading
                    // placeholder and get a fresh `search(key = ...)`
                    // fetch kicked off below, which returns a full
                    // `JiraIssue` (search already requests
                    // `description,labels`).
                    subject = row.comment.clone();
                    description = crate::tui::mode::jira::JIRA_PREFILL_LOADING_PLACEHOLDER.to_string();
                    source_key = Some(row.command.clone());
                    prefill_loading = true;
                }
                _ => {}
            }
        }
        (subject, description, labels, source_key, prefill_loading)
    }

    /// Shared dialog-construction tail for `open_create_jira_issue_dialog`
    /// and `open_create_jira_issue_dialog_from_template` — builds the
    /// `CreateJiraIssueDialog`, stores it, and kicks off the async JIRA-row
    /// prefill fetch if `source_key` is `Some`.
    #[allow(clippy::too_many_arguments)]
    fn open_create_jira_issue_dialog_with(
        &mut self,
        config: crate::jira::JiraConfig,
        subject: String,
        description: String,
        labels: String,
        project_index: usize,
        issue_type_index: usize,
        extra_fields: Vec<crate::tui::state::DialogField>,
        extra_field_kinds: Vec<crate::tui::state::ExtraFieldKind>,
        source_key: Option<String>,
        prefill_loading: bool,
    ) {
        let fields = vec![
            crate::tui::state::DialogField::prefilled("Subject", "", false, "Short summary", subject),
            crate::tui::state::DialogField::prefilled(
                "Description",
                "",
                false,
                "What's this issue about?",
                description,
            ),
            crate::tui::state::DialogField::prefilled(
                "Labels",
                "",
                false,
                "comma-separated, e.g. backend, urgent",
                labels,
            ),
        ];
        self.create_jira_issue_dialog = Some(crate::tui::state::CreateJiraIssueDialog {
            fields,
            extra_fields,
            extra_field_kinds,
            projects: config.available_projects.clone(),
            project_index,
            issue_types: config.available_issue_types.clone(),
            issue_type_index,
            focused: crate::tui::state::CreateJiraIssueFocus::IssueType,
            source_key: source_key.clone(),
            prefill_loading,
            error: None,
            epic_name_field: config.epic_name_field.clone(),
        });
        // Covers the case where `Epic` is already the default-selected
        // issue type (e.g. the built-in default list has it at index
        // 0) — without this, a user who never touches the Issue Type
        // selector would never get the field.
        if let Some(d) = self.create_jira_issue_dialog.as_mut() {
            d.sync_epic_name_field();
        }
        if let Some(key) = source_key {
            self.start_jira_prefill_fetch(key, config.clone_fields.clone());
        }
    }

    /// Fire the background fetch `open_create_jira_issue_dialog`
    /// kicks off when opened from a JIRA row. Mirrors
    /// `start_jira_comments_fetch`'s shape (test-seam sync path when
    /// `self.jira_client` is set, else spawn a thread against a
    /// fresh `RestJiraClient`).
    fn start_jira_prefill_fetch(&mut self, key: String, clone_field_ids: Vec<String>) {
        let jql = format!("key = {}", crate::jira::escape_jql_string(&key));
        if let Some(client) = self.jira_client.clone() {
            let result = client.search(&jql).map(|mut issues| {
                if issues.is_empty() {
                    crate::jira::JiraIssue::default()
                } else {
                    issues.remove(0)
                }
            });
            let result = fetch_jira_prefill_result(client.as_ref(), &key, &clone_field_ids, result);
            let request = crate::tui::mode::jira::JiraPrefillFetchRequest {
                receiver: mpsc::channel().1,
                cancelled: Arc::new(AtomicBool::new(false)),
            };
            self.jira_prefill_fetch_in_flight = true;
            self.process_jira_prefill_fetch_result(request, key, result);
            return;
        }
        let Some(config) = crate::jira::JiraConfig::from_env() else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_clone = cancelled.clone();
        std::thread::spawn(move || {
            let client = crate::jira::RestJiraClient::new(config);
            let result = client.search(&jql).map(|mut issues| {
                if issues.is_empty() {
                    crate::jira::JiraIssue::default()
                } else {
                    issues.remove(0)
                }
            });
            let result = fetch_jira_prefill_result(&client, &key, &clone_field_ids, result);
            if !cancelled_clone.load(Ordering::Relaxed) {
                let _ = tx.send(result);
            }
        });
        self.jira_prefill_fetch_in_flight = true;
        self.jira_prefill_fetch_request =
            Some(crate::tui::mode::jira::JiraPrefillFetchRequest { receiver: rx, cancelled });
    }

    /// Fire the background fetch `handle_template_name_prompt_key` kicks
    /// off once the "Template name:" prompt is answered. Same two-branch
    /// shape as `start_jira_prefill_fetch`, but combining `search` with
    /// `fetch_all_custom_fields` instead of the caller-supplied
    /// clone-fields id list — and unlike that fetch, a failure here fails
    /// the whole request (see `fetch_jira_template_result`).
    fn start_jira_template_fetch(&mut self, key: String, name: String) {
        let jql = format!("key = {}", crate::jira::escape_jql_string(&key));
        if let Some(client) = self.jira_client.clone() {
            let result = client.search(&jql).map(|mut issues| {
                if issues.is_empty() {
                    crate::jira::JiraIssue::default()
                } else {
                    issues.remove(0)
                }
            });
            let result = fetch_jira_template_result(client.as_ref(), &key, result);
            let request = crate::tui::mode::jira::JiraTemplateFetchRequest {
                receiver: mpsc::channel().1,
                cancelled: Arc::new(AtomicBool::new(false)),
            };
            self.jira_template_fetch_in_flight = true;
            self.process_jira_template_fetch_result(request, name, result);
            return;
        }
        let Some(config) = crate::jira::JiraConfig::from_env() else {
            self.set_status_message(crate::jira::JiraError::NotConfigured.to_string());
            return;
        };
        let (tx, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_clone = cancelled.clone();
        std::thread::spawn(move || {
            let client = crate::jira::RestJiraClient::new(config);
            let result = client.search(&jql).map(|mut issues| {
                if issues.is_empty() {
                    crate::jira::JiraIssue::default()
                } else {
                    issues.remove(0)
                }
            });
            let result = fetch_jira_template_result(&client, &key, result);
            if !cancelled_clone.load(Ordering::Relaxed) {
                let _ = tx.send(result);
            }
        });
        self.jira_template_fetch_in_flight = true;
        self.jira_template_fetch_request =
            Some(crate::tui::mode::jira::JiraTemplateFetchRequest { receiver: rx, cancelled });
        self.pending_jira_template_name = Some(name);
        self.set_status_message("Creating template…".to_string());
    }

    /// Close the dialog without submitting, cancelling any in-flight
    /// prefill fetch so a late result can never resurrect a
    /// closed/reopened dialog's fields.
    fn close_create_jira_issue_dialog(&mut self) {
        if let Some(request) = self.jira_prefill_fetch_request.take() {
            request.cancelled.store(true, Ordering::Relaxed);
        }
        self.jira_prefill_fetch_in_flight = false;
        self.create_jira_issue_dialog = None;
    }

    /// Open the "create JIRA issue from template" picker
    /// (`Action::CreateJiraIssueFromTemplate`) — lists the markdown files
    /// under `jira_templates_dir()`. Selecting one opens the same
    /// create-issue dialog `open_create_jira_issue_dialog` does, via
    /// `open_create_jira_issue_dialog_from_template`.
    ///
    /// Refuses to open (status message only) when JIRA isn't configured
    /// or has no selectable projects — same early gates
    /// `open_create_jira_issue_dialog` has, checked here too so the user
    /// isn't asked to pick a template only to be told afterward that the
    /// dialog itself can't open — and when the templates directory is
    /// missing or has no `.md` files in it.
    fn open_jira_template_picker(&mut self) {
        let Some(config) = crate::jira::JiraConfig::from_env() else {
            self.set_status_message(crate::jira::JiraError::NotConfigured.to_string());
            return;
        };
        if config.available_projects.is_empty() {
            self.set_status_message(
                "no JIRA projects configured — set JIRA_AVAILABLE_PROJECTS or JIRA_PROJECT"
                    .to_string(),
            );
            return;
        }
        let Some(dir) = jira_templates_dir() else {
            self.set_status_message("no JIRA templates found — $HOME is unset".to_string());
            return;
        };
        let mut entries: Vec<(String, std::path::PathBuf)> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "md") && path.is_file())
            .filter_map(|path| {
                let name = path.file_stem()?.to_string_lossy().to_string();
                Some((name, path))
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        if entries.is_empty() {
            self.set_status_message(format!(
                "no JIRA templates found — add markdown files to {}",
                dir.display()
            ));
            return;
        }
        self.jira_template_picker =
            Some(crate::tui::state::JiraTemplatePicker { entries, selected: 0 });
    }

    /// Open the "create JIRA issue" dialog pre-filled from `path` (a
    /// template file chosen in the picker), closing the picker. Mirrors
    /// `open_create_jira_issue_dialog`'s own gates/shape — see
    /// `open_create_jira_issue_dialog_with` for the shared tail both
    /// call.
    fn open_create_jira_issue_dialog_from_template(&mut self, path: &std::path::Path) {
        let Some(config) = crate::jira::JiraConfig::from_env() else {
            self.set_status_message(crate::jira::JiraError::NotConfigured.to_string());
            return;
        };
        let content = match std::fs::read_to_string(path) {
            Ok(c) => c,
            Err(e) => {
                self.set_status_message(format!(
                    "couldn't read template {}: {}",
                    path.display(),
                    e
                ));
                return;
            }
        };
        let (pairs, body) = crate::tui::mode::jira::parse_jira_template(&content);

        let mut project_index = 0;
        let mut issue_type_index = 0;
        let mut subject_default = String::new();
        let mut labels_default = String::new();
        let mut extra_fields: Vec<crate::tui::state::DialogField> = Vec::new();
        let mut extra_field_kinds: Vec<crate::tui::state::ExtraFieldKind> = Vec::new();
        for (key, value) in pairs {
            use crate::tui::mode::jira::TemplateFieldKind;
            match crate::tui::mode::jira::classify_template_key(&key) {
                TemplateFieldKind::Reserved => {}
                TemplateFieldKind::StandardProject => {
                    if let Some(i) = config.available_projects.iter().position(|p| *p == value.as_display_string()) {
                        project_index = i;
                    }
                }
                TemplateFieldKind::StandardIssueType => {
                    if let Some(i) = config.available_issue_types.iter().position(|t| *t == value.as_display_string()) {
                        issue_type_index = i;
                    }
                }
                TemplateFieldKind::StandardSummary => {
                    subject_default = value.as_display_string();
                }
                TemplateFieldKind::StandardLabels => {
                    labels_default = value.as_display_string();
                }
                TemplateFieldKind::CustomField(id) => {
                    extra_fields.push(crate::tui::state::DialogField::prefilled(
                        leak_field_name(&key),
                        "",
                        false,
                        "",
                        value.as_display_string(),
                    ));
                    extra_field_kinds.push(crate::tui::state::ExtraFieldKind::CustomField(id));
                }
                TemplateFieldKind::Parameter => {
                    extra_fields.push(crate::tui::state::DialogField::prefilled(
                        leak_field_name(&key),
                        "",
                        false,
                        "",
                        value.as_display_string(),
                    ));
                    extra_field_kinds.push(crate::tui::state::ExtraFieldKind::Parameter);
                }
            }
        }

        // Row-based prefill always wins over the template's own
        // summary:/labels:/body for Subject/Labels/Description when a
        // note/JIRA row is selected — the template's values only apply
        // as the fallback (same case the plain action would otherwise
        // leave blank). See `jira_dialog_row_prefill`'s doc comment.
        let (subject, description, labels, source_key, prefill_loading) =
            self.jira_dialog_row_prefill(subject_default, body, labels_default);

        self.jira_template_picker = None;
        self.open_create_jira_issue_dialog_with(
            config,
            subject,
            description,
            labels,
            project_index,
            issue_type_index,
            extra_fields,
            extra_field_kinds,
            source_key,
            prefill_loading,
        );
    }

    /// Validate and submit the "create JIRA issue" dialog (`Ctrl-S`).
    /// Mirrors `save_comment_edit`'s JIRA branch: a test-seam sync
    /// path when `self.jira_client` is set, else `JiraConfig::from_env()`
    /// gate → in-flight debounce → background thread → `mpsc` channel.
    /// The thread calls `create_issue`, then — only when the dialog
    /// has a `source_key` and creation succeeded — `link_issues`,
    /// folding a link failure into `link_warning` rather than failing
    /// the whole submit (the issue really was created either way).
    fn create_jira_issue_dialog_submit(&mut self) -> bool {
        let Some(dialog) = self.create_jira_issue_dialog.as_ref() else {
            return false;
        };
        let subject = dialog.fields[0].value.trim().to_string();
        if subject.is_empty() {
            if let Some(d) = self.create_jira_issue_dialog.as_mut() {
                d.error = Some("Subject is required".to_string());
            }
            return false;
        }
        let project = dialog.projects[dialog.project_index].clone();
        let issuetype = dialog.issue_types[dialog.issue_type_index].clone();
        let labels: Vec<String> = dialog.fields[2]
            .value
            .split(|c: char| c == ',' || c.is_whitespace())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let source_key = dialog.source_key.clone();

        // Extra template fields: a non-empty `CustomField` value is sent
        // as a real JIRA field on create; a non-empty `Parameter` value
        // is rendered as a "**name:** value" line and prepended to
        // Description (blank-line separated from the template body) —
        // see `ExtraFieldKind`'s doc comment for why these two buckets
        // are handled differently.
        let mut custom_fields: Vec<(String, String)> = Vec::new();
        let mut param_lines: Vec<String> = Vec::new();
        for (field, kind) in dialog.extra_fields.iter().zip(dialog.extra_field_kinds.iter()) {
            let value = field.value.trim();
            if value.is_empty() {
                continue;
            }
            match kind {
                crate::tui::state::ExtraFieldKind::CustomField(id)
                | crate::tui::state::ExtraFieldKind::ClonedCustomField(id) => {
                    custom_fields.push((id.clone(), value.to_string()));
                }
                crate::tui::state::ExtraFieldKind::Parameter => {
                    param_lines.push(format!("**{}:** {}", field.name, value));
                }
            }
        }
        let description = if param_lines.is_empty() {
            dialog.fields[1].value.clone()
        } else {
            format!("{}\n\n{}", param_lines.join("\n"), dialog.fields[1].value)
        };

        if let Some(client) = self.jira_client.clone() {
            let result = crate::tui::mode::jira::create_and_maybe_link(client.as_ref(), &project, &issuetype, &subject, &description, &labels, &custom_fields, source_key.as_deref());
            let request = crate::tui::mode::jira::JiraCreateIssueRequest {
                receiver: mpsc::channel().1,
                cancelled: Arc::new(AtomicBool::new(false)),
            };
            self.create_jira_issue_in_flight = true;
            self.process_create_jira_issue_result(request, result);
            return false;
        }
        let Some(config) = crate::jira::JiraConfig::from_env() else {
            self.set_status_message(crate::jira::JiraError::NotConfigured.to_string());
            return false;
        };
        if self.create_jira_issue_in_flight {
            return false;
        }
        let (tx, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancelled_clone = cancelled.clone();
        std::thread::spawn(move || {
            let client = crate::jira::RestJiraClient::new(config);
            let result = crate::tui::mode::jira::create_and_maybe_link(&client, &project, &issuetype, &subject, &description, &labels, &custom_fields, source_key.as_deref());
            if !cancelled_clone.load(Ordering::Relaxed) {
                let _ = tx.send(result);
            }
        });
        self.create_jira_issue_in_flight = true;
        self.create_jira_issue_request =
            Some(crate::tui::mode::jira::JiraCreateIssueRequest { receiver: rx, cancelled });
        self.set_status_message("Creating JIRA issue…".to_string());
        false
    }

    /// Insert `c` at the cursor in the compose buffer. Unlike
    /// every single-line input in the TUI (where `Enter`
    /// commits), the compose dialog's key handler routes
    /// `Enter` here as a literal `'\n'` — this is the one place
    /// in the app where the user can type a real newline.
    fn note_compose_push_char(&mut self, c: char) {
        let Some(ref mut dialog) = self.note_compose else {
            return;
        };
        let byte_idx = char_to_byte_index(&dialog.text, dialog.cursor);
        dialog.text.insert(byte_idx, c);
        dialog.cursor += 1;
    }

    /// Delete the character to the left of the cursor —
    /// including a `'\n'`, which naturally joins the current
    /// line with the previous one (the buffer is a flat
    /// `String`; there's no separate per-line representation to
    /// keep in sync).
    fn note_compose_backspace(&mut self) {
        let Some(ref mut dialog) = self.note_compose else {
            return;
        };
        if dialog.cursor == 0 {
            return;
        }
        let byte_idx = char_to_byte_index(&dialog.text, dialog.cursor - 1);
        dialog.text.remove(byte_idx);
        dialog.cursor -= 1;
    }

    fn note_compose_move_left(&mut self) {
        if let Some(ref mut dialog) = self.note_compose {
            dialog.cursor = dialog.cursor.saturating_sub(1);
        }
    }

    fn note_compose_move_right(&mut self) {
        if let Some(ref mut dialog) = self.note_compose {
            let len = dialog.text.chars().count();
            dialog.cursor = (dialog.cursor + 1).min(len);
        }
    }

    fn note_compose_clear(&mut self) {
        if let Some(ref mut dialog) = self.note_compose {
            dialog.text.clear();
            dialog.cursor = 0;
        }
    }

    /// Delete one "word" backward from the cursor —
    /// `unix-word-rubout` semantics, same algorithm
    /// `delete_word_backward` uses for the query buffer.
    /// `'\n'` counts as whitespace (`char::is_whitespace`), so
    /// a word-delete at the start of a line eats back into the
    /// previous line's trailing word, matching most editors'
    /// behaviour.
    fn note_compose_delete_word_backward(&mut self) {
        let Some(ref dialog) = self.note_compose else {
            return;
        };
        let new_cursor = delete_word_backward_at_cursor(&dialog.text, dialog.cursor);
        let Some(ref mut dialog) = self.note_compose else {
            return;
        };
        let start = char_to_byte_index(&dialog.text, new_cursor);
        let end = char_to_byte_index(&dialog.text, dialog.cursor);
        dialog.text.replace_range(start..end, "");
        dialog.cursor = new_cursor;
    }

    fn note_compose_cancel(&mut self) {
        self.note_compose = None;
    }

    /// Commit the compose buffer: stage `note_search
    /// create-note <text> --type daily --timestamp [--todo]
    /// --database <db>` and exit the TUI so the parent shell
    /// runs it — the SAME staging mechanism the existing
    /// single-line `@new <text>` quick-create uses
    /// (`stage_note_selection` / `stage_todo_selection` in
    /// `src/tui/actions.rs`), just fed a (possibly multi-line)
    /// buffer instead of the query-line text.
    ///
    /// Embedded newlines are re-indented (`"\n"` → `"\n  "`)
    /// before shell-quoting so the committed body stays a
    /// single valid markdown list item with indented
    /// continuation lines — see the `NoteComposeDialog` doc
    /// comment in `src/tui/state.rs` for why this is necessary
    /// (`note_search`'s `append_to_yournal` only knows how to
    /// format `text` onto ONE line of the list item).
    ///
    /// A no-op (dialog stays open, status message) when the
    /// buffer is empty/whitespace-only or `notes.database`
    /// isn't configured — same validation as the one-liner path.
    fn note_compose_submit(&mut self) -> bool {
        let Some(ref dialog) = self.note_compose else {
            return false;
        };
        let trimmed = dialog.text.trim();
        if trimmed.is_empty() {
            self.set_status_message("Nothing to save — the entry is empty".to_string());
            return false;
        }
        let Some(ref db_path) = self.notes_database else {
            self.set_status_message(
                "notes.database not configured; set it to use the compose dialog".to_string(),
            );
            return false;
        };
        let indented = trimmed.replace('\n', "\n  ");
        let mut staged = format!(
            "note_search create-note {} --type daily --timestamp",
            crate::util::shell_quote(&indented)
        );
        if dialog.todo {
            staged.push_str(" --todo");
        }
        staged.push_str(&format!(
            " --database {}",
            crate::util::shell_quote(&db_path.display().to_string())
        ));
        self.selection = Some(staged);
        self.pick_mode = Some(PickMode::Run);
        self.note_compose = None;
        true
    }

    // -----------------------------------------------------------------------
    // Note-create dialog (the rich, two-field Title + Content composer).
    // -----------------------------------------------------------------------
    //
    // Distinct from `note_compose` above (which is the
    // single-field, bullet-list composer used by `@new`).
    // This is the multi-field
    // composer the user
    // described in
    // `/tmp/notes.md`:
    // Title + Content, with
    // inline completion for
    // `@`-prefixed note
    // links and `#`-prefixed
    // tags, and a heading-style
    // submission to the
    // Yournal section.

    /// `true` when the
    /// `create-note` dialog is
    /// open.
    fn is_note_create_open(&self) -> bool {
        self.note_create.is_some()
    }

    /// Insert `c` into the
    /// active field of the
    /// create-note dialog at
    /// the cursor.
    fn note_create_push_char(&mut self, c: char) {
        let Some(ref mut dialog) = self.note_create else {
            return;
        };
        if c == '\n' && dialog.active_field == crate::tui::state::NoteCreateField::Title {
            return;
        }
        match dialog.active_field {
            crate::tui::state::NoteCreateField::Title => {
                let byte_idx = char_to_byte_index(&dialog.title, dialog.title_cursor);
                dialog.title.insert(byte_idx, c);
                dialog.title_cursor += 1;
            }
            crate::tui::state::NoteCreateField::Content => {
                let byte_idx = char_to_byte_index(&dialog.content, dialog.content_cursor);
                dialog.content.insert(byte_idx, c);
                dialog.content_cursor += 1;
            }
        }
    }

    /// Insert `prefix` (e.g. `"@d:"`) at the cursor in the active
    /// create-note field, then immediately trigger
    /// `try_note_create_completion` — the shared implementation
    /// behind the `Ctrl-D` / `Ctrl-N` / `Ctrl-7` shortcuts, each a
    /// one-keystroke equivalent of typing the prefix text and
    /// pressing Tab. Reusing `try_note_create_completion` (rather
    /// than duplicating its search/filter logic) means the menu,
    /// basename narrowing, and single-match auto-apply all behave
    /// identically whether the prefix was typed or inserted by a
    /// shortcut. If the cursor isn't at a word boundary (e.g. mid
    /// existing text), this can produce a "word" the prefix match
    /// doesn't recognize and silently no-op — same limitation as
    /// typing the prefix by hand in that position.
    fn note_create_insert_and_complete(&mut self, prefix: &str) {
        for c in prefix.chars() {
            self.note_create_push_char(c);
        }
        self.try_note_create_completion();
    }

    fn note_create_backspace(&mut self) {
        let Some(ref mut dialog) = self.note_create else {
            return;
        };
        match dialog.active_field {
            crate::tui::state::NoteCreateField::Title => {
                if dialog.title_cursor == 0 {
                    return;
                }
                let byte_idx =
                    char_to_byte_index(&dialog.title, dialog.title_cursor - 1);
                dialog.title.remove(byte_idx);
                dialog.title_cursor -= 1;
            }
            crate::tui::state::NoteCreateField::Content => {
                if dialog.content_cursor == 0 {
                    return;
                }
                let byte_idx =
                    char_to_byte_index(&dialog.content, dialog.content_cursor - 1);
                dialog.content.remove(byte_idx);
                dialog.content_cursor -= 1;
            }
        }
    }

    fn note_create_move_left(&mut self) {
        let Some(ref mut dialog) = self.note_create else {
            return;
        };
        match dialog.active_field {
            crate::tui::state::NoteCreateField::Title => {
                if dialog.title_cursor > 0 {
                    dialog.title_cursor -= 1;
                }
            }
            crate::tui::state::NoteCreateField::Content => {
                if dialog.content_cursor > 0 {
                    dialog.content_cursor -= 1;
                }
            }
        }
    }

    fn note_create_move_right(&mut self) {
        let Some(ref mut dialog) = self.note_create else {
            return;
        };
        let active_len = match dialog.active_field {
            crate::tui::state::NoteCreateField::Title => dialog.title.chars().count(),
            crate::tui::state::NoteCreateField::Content => dialog.content.chars().count(),
        };
        let cursor = match dialog.active_field {
            crate::tui::state::NoteCreateField::Title => &mut dialog.title_cursor,
            crate::tui::state::NoteCreateField::Content => &mut dialog.content_cursor,
        };
        if *cursor < active_len {
            *cursor += 1;
        }
    }

    /// `Up`: move the cursor up one line within the active field —
    /// preserving column, clamped to the shorter line's length (see
    /// [`cursor_from_line_col`]). Title is always a single line, so
    /// this is a no-op there; in Content it's a no-op on the first
    /// line. Deliberately does NOT cross into Title — `Up`/`Down`
    /// stay within whichever field is active, same as `Left`/`Right`;
    /// `Tab` is the only way to switch fields.
    fn note_create_move_up(&mut self) {
        let Some(ref mut dialog) = self.note_create else {
            return;
        };
        if dialog.active_field != crate::tui::state::NoteCreateField::Content {
            return;
        }
        let (line, col) = line_col_from_cursor(&dialog.content, dialog.content_cursor);
        if line > 0 {
            dialog.content_cursor = cursor_from_line_col(&dialog.content, line - 1, col);
        }
    }

    /// `Down`: the mirror of `note_create_move_up` — moves down one
    /// line within Content, preserving column (clamped); a no-op in
    /// Title or on Content's last line. See that method's doc
    /// comment for why field-crossing is deliberately not supported.
    fn note_create_move_down(&mut self) {
        let Some(ref mut dialog) = self.note_create else {
            return;
        };
        if dialog.active_field != crate::tui::state::NoteCreateField::Content {
            return;
        }
        let (line, col) = line_col_from_cursor(&dialog.content, dialog.content_cursor);
        let total_lines = dialog.content.split('\n').count();
        if line + 1 < total_lines {
            dialog.content_cursor = cursor_from_line_col(&dialog.content, line + 1, col);
        }
    }

    /// Toggle the active
    /// field between Title
    /// and Content.
    fn note_create_toggle_field(&mut self) {
        let Some(ref mut dialog) = self.note_create else {
            return;
        };
        dialog.active_field = match dialog.active_field {
            crate::tui::state::NoteCreateField::Title => {
                crate::tui::state::NoteCreateField::Content
            }
            crate::tui::state::NoteCreateField::Content => {
                crate::tui::state::NoteCreateField::Title
            }
        };
    }

    /// Clear the active field.
    fn note_create_clear(&mut self) {
        let Some(ref mut dialog) = self.note_create else {
            return;
        };
        match dialog.active_field {
            crate::tui::state::NoteCreateField::Title => {
                dialog.title.clear();
                dialog.title_cursor = 0;
            }
            crate::tui::state::NoteCreateField::Content => {
                dialog.content.clear();
                dialog.content_cursor = 0;
            }
        }
    }

    /// `Ctrl-A`: select the whole active field (Title or Content).
    /// See `NoteCreateDialog::select_all`'s doc comment for what
    /// happens next.
    fn note_create_select_all(&mut self) {
        let Some(ref mut dialog) = self.note_create else {
            return;
        };
        dialog.select_all = true;
    }

    /// `Ctrl-C` while a field is selected (`Ctrl-A`): copy the whole
    /// active field's text to the clipboard and clear the
    /// selection. Mirrors `yank_to_clipboard`'s status-message
    /// convention ("Yanked N chars…" / "Nothing to yank" / "Yank
    /// failed: …") so the two yank actions feel like the same
    /// feature.
    fn note_create_yank_selected(&mut self) {
        let text = {
            let Some(ref mut dialog) = self.note_create else {
                return;
            };
            let text = match dialog.active_field {
                crate::tui::state::NoteCreateField::Title => dialog.title.clone(),
                crate::tui::state::NoteCreateField::Content => dialog.content.clone(),
            };
            dialog.select_all = false;
            text
        };
        if text.is_empty() {
            self.set_status_message("Nothing to yank".to_string());
            return;
        }
        match copy_to_clipboard(&text) {
            Ok(()) => self.set_status_message(format!(
                "Yanked {} chars to clipboard",
                text.chars().count()
            )),
            Err(e) => self.set_status_message(format!("Yank failed: {}", e)),
        }
    }

    /// Cancel the dialog.
    fn note_create_cancel(&mut self) {
        self.note_create = None;
        self.set_status_message("create-note cancelled".to_string());
    }

    /// `true` when either Title or Content has non-whitespace text —
    /// what `Esc`/`Ctrl-C` check before closing the create-note
    /// dialog, to decide whether a "save or drop?" confirmation is
    /// needed first.
    fn note_create_is_dirty(&self) -> bool {
        self.note_create
            .as_ref()
            .map(|d| !d.title.trim().is_empty() || !d.content.trim().is_empty())
            .unwrap_or(false)
    }

    /// Called from `Esc`/`Ctrl-C` in the create-note dialog instead
    /// of closing it outright: if the dialog has unsaved text (see
    /// `note_create_is_dirty`), opens the "save or drop?"
    /// confirmation overlay (`dialog.confirm_discard = true`,
    /// handled by `handle_note_create_confirm_key`) and returns
    /// `true` so the caller does NOT also run its normal
    /// cancel/exit behavior. Returns `false` (does nothing) when the
    /// dialog is empty, so the caller falls through to its usual
    /// immediate-close behavior — an empty dialog has nothing worth
    /// confirming.
    fn note_create_confirm_discard_if_dirty(&mut self) -> bool {
        if !self.note_create_is_dirty() {
            return false;
        }
        if let Some(ref mut dialog) = self.note_create {
            dialog.confirm_discard = true;
        }
        true
    }

    /// Submit the dialog.
    /// Shared prep for both `note_create_submit` and
    /// `note_create_submit_and_edit`: validates the dialog isn't
    /// empty and `notes.database` / `notes.dir` are configured, then
    /// builds the level-3 heading body (`### Heading\n[time::
    /// HH:MM]\ncontent`) both submit paths stage into `note_search
    /// create-note`. Returns `None` (after surfacing a status
    /// message) on any validation failure — callers should return
    /// `false` in that case, same as before this was split out.
    fn note_create_build_body(&mut self) -> Option<String> {
        let dialog = self.note_create.as_ref()?;
        let Some(body) = crate::tui::state::build_note_body(&dialog.title, &dialog.content) else {
            self.set_status_message("Nothing to save — both fields are empty".to_string());
            return None;
        };
        if self.notes_database.is_none() {
            self.set_status_message(
                "notes.database not configured; set it to use the create-note dialog".to_string(),
            );
            return None;
        }
        if self.notes_dir.is_none() {
            self.set_status_message(
                "notes_dir not configured; set `notes.dir` to the parent of your daily/ folder"
                    .to_string(),
            );
            return None;
        }
        Some(body)
    }

    fn note_create_submit(&mut self) -> bool {
        let Some(body) = self.note_create_build_body() else {
            return false;
        };
        let staged = format!(
            "note_search create-note {} --type daily",
            crate::util::shell_quote(&body)
        );
        self.selection = Some(staged);
        self.pick_mode = Some(PickMode::Run);
        self.note_create = None;
        true
    }

    /// Same as `note_create_submit`, but chains a `$EDITOR <path>`
    /// onto the staged command so the freshly-created (or
    /// freshly-appended-to) daily note opens right after saving —
    /// bound to `Ctrl-O` in the create-note dialog.
    ///
    /// The target path is computed here with the exact same formula
    /// `note_search_core::commands::create_note::create_note` uses
    /// internally (`notes_dir/daily/<year>/<month-abbrev>/<date>.md`)
    /// rather than calling that function directly — this keeps the
    /// actual write going through the staged `note_search` CLI
    /// invocation (so it's still recorded in smarthistory's own
    /// history like every other staged action, `note_create_submit`
    /// included), and only duplicates the *path* formula, not the
    /// file I/O. `note_type` is hardcoded to `"daily"` on both sides
    /// (the library function itself rejects anything else), so this
    /// has no other convention to drift out of sync with.
    fn note_create_submit_and_edit(&mut self) -> bool {
        let Some(body) = self.note_create_build_body() else {
            return false;
        };
        // `note_create_build_body` already validated `notes_dir` is
        // `Some` (one of its failure paths returns `None` otherwise).
        let notes_dir = self.notes_dir.clone().expect("validated by note_create_build_body");
        let editor = std::env::var("EDITOR")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "vi".to_string());
        let note_path = daily_note_path(&notes_dir);
        let staged = format!(
            "note_search create-note {} --type daily && {} {}",
            crate::util::shell_quote(&body),
            editor,
            crate::util::shell_quote(&note_path.to_string_lossy())
        );
        self.selection = Some(staged);
        self.pick_mode = Some(PickMode::Run);
        self.note_create = None;
        true
    }

    /// Open the inline completion menu for the create-note dialog
    /// when the cursor sits on a word that starts with one of the
    /// supported prefixes (`@`, `[[`, `#`, or one of the
    /// attribute/date-filtered `@p:` / `@e:` / `@d:` / `@7:` /
    /// `@w:` / `@n:` variants). Returns `true` when a menu was
    /// opened (or a single match was auto-applied), `false` when no
    /// completion was triggered (so the caller can fall through to
    /// the default `Tab` behavior — field toggle).
    ///
    /// `@` and `[[` both complete to a note **link**: the candidate
    /// list comes from `crate::jira::notes_link_matches`, backed by
    /// `note_search::commands::metadata::get_unique_values(db, "link")`
    /// — the same `note_links` junction table (and the same helper
    /// function) the Notes (`@`) prefix mode's own Tab completion
    /// uses (`notes_tab_complete_at_cursor`). Each candidate is
    /// formatted as `[[link]]`; `@Neo` and `[[Neo` both expand the
    /// same way, replacing the whole typed prefix+word with the
    /// bracketed form.
    ///
    /// `#` completes to a note **tag**: candidates come from
    /// `crate::jira::notes_tag_matches`
    /// (`get_unique_values(db, "tag")`), formatted as `#tag` — again
    /// the same source and helper the `@` prefix mode's Tab
    /// completion uses for tags.
    ///
    /// The `@p:` / `@e:` / `@d:` / `@7:` / `@w:` / `@n:` variants are
    /// a separate, dialog-only convenience: they filter
    /// `note_search::DatabaseService::search_notes` by attribute or
    /// date range (`@p:` → `attribute: project`, `@e:` → `attribute:
    /// people`, `@d:` → `date_range: Today`, `@7:` / `@w:` → rolling
    /// 7-day `date_range: Custom` — today and the 6 days before it,
    /// NOT `DateRange::LastWeek`, which is the previous calendar
    /// week — `@n:` → no filter/all notes), and the candidate is the
    /// matching note's file BASENAME (never the frontmatter title)
    /// wrapped in `[[basename]]`. All prefixes narrow by whatever
    /// the user typed after them (case-insensitive substring match).
    ///
    /// The menu itself is the dialog-local `NoteCreateCompletion`,
    /// NOT the `CompletionMenu` used by the main query input (see
    /// its doc comment in `src/tui/state.rs` for why), but the user
    /// navigates it with the same arrow-key / Enter pattern.
    fn try_note_create_completion(&mut self) -> bool {
        let opened = self.try_note_create_completion_inner();
        if !opened {
            // Every "no completion" exit of the inner function
            // (unmatched prefix, no database configured, a search
            // error, zero candidates after narrowing, ...) must
            // leave no menu showing — required now that this is
            // re-invoked on every keystroke while live-narrowing an
            // already-open menu (see `handle_note_create_completion_key`'s
            // `Char` / `Backspace` arms): without this, typing past
            // the last match would leave the STALE candidate list on
            // screen instead of closing it.
            if let Some(d) = self.note_create.as_mut() {
                d.completion = None;
            }
        }
        opened
    }

    /// Does the actual prefix-detection / search / candidate-build
    /// work for `try_note_create_completion`. Split out so the
    /// public entry point above can uniformly clear a stale menu on
    /// every "no completion" return path without having to thread
    /// that through each individual early return here.
    fn try_note_create_completion_inner(&mut self) -> bool {
        let Some(ref mut dialog) = self.note_create else {
            return false;
        };
        // The completion word
        // is the text from the
        // last word-boundary to
        // the cursor in the
        // active field. We walk
        // back from the cursor
        // (character by
        // character) until we
        // hit a non-word
        // character (whitespace,
        // punctuation) or the
        // start of the buffer.
        // A "word" here is the
        // broadest notion —
        // anything until
        // whitespace — because
        // the prefixes (`@p:`,
        // `@e:`, `#`) are
        // non-whitespace sequences
        // we want to match.
        let (active_text, active_cursor) = match dialog.active_field {
            crate::tui::state::NoteCreateField::Title => {
                (dialog.title.as_str(), dialog.title_cursor)
            }
            crate::tui::state::NoteCreateField::Content => {
                (dialog.content.as_str(), dialog.content_cursor)
            }
        };
        let chars: Vec<char> = active_text.chars().collect();
        if active_cursor == 0 || active_cursor > chars.len() {
            return false;
        }
        // Walk back from the
        // cursor to the start
        // of the word (the
        // most recent
        // whitespace or
        // buffer start).
        let mut word_start_char = active_cursor;
        while word_start_char > 0
            && !chars[word_start_char - 1].is_whitespace()
        {
            word_start_char -= 1;
        }
        let word: String = chars[word_start_char..active_cursor]
            .iter()
            .collect();
        // Identify the
        // prefix and the
        // filter to apply.
        // The prefix is the
        // leading sequence
        // before the
        // search term;
        // the search term
        // is what the user
        // has typed
        // (everything
        // after the
        // prefix).
        let (prefix, search_term) = if let Some(rest) = word.strip_prefix("@p:") {
            ("@p:", rest)
        } else if let Some(rest) = word.strip_prefix("@e:") {
            ("@e:", rest)
        } else if let Some(rest) = word.strip_prefix("@d:") {
            ("@d:", rest)
        } else if let Some(rest) = word.strip_prefix("@7:") {
            ("@7:", rest)
        } else if let Some(rest) = word.strip_prefix("@w:") {
            ("@w:", rest)
        } else if let Some(rest) = word.strip_prefix("@n:") {
            ("@n:", rest)
        } else if let Some(rest) = word.strip_prefix("[[") {
            ("[[", rest)
        } else if let Some(rest) = word.strip_prefix('@') {
            ("@", rest)
        } else if let Some(rest) = word.strip_prefix('#') {
            ("#", rest)
        } else {
            return false;
        };
        // Build the
        // search
        // criteria
        // for
        // this
        // prefix.
        // We need
        // the
        // notes
        // database
        // path
        // to
        // instantiate
        // the
        // `DatabaseService`.
        let Some(db_path) = self.notes_database.as_ref() else {
            self.set_status_message(
                "notes.database not configured; cannot complete note links".to_string(),
            );
            return false;
        };
        // `@`, `[[`, and `#` are completed exactly like the Notes
        // (`@`) prefix mode's own Tab completion
        // (`notes_tab_complete_at_cursor`): real tags/links read from
        // the `note_tags`/`note_links` junction tables via
        // `crate::jira::notes_tag_matches` / `notes_link_matches`
        // (both backed by `note_search::commands::metadata::get_unique_values`)
        // — the actual vault vocabulary, not a `search_notes` +
        // basename guess. `@` and `[[` both trigger link completion
        // (the user typed either the bare `@` shorthand or the
        // literal opening `[[`); either way the candidate is the
        // full `[[LINK]]` form.
        if matches!(prefix, "@" | "[[" | "#") {
            let candidates: Vec<String> = if prefix == "#" {
                crate::jira::notes_tag_matches(db_path, search_term)
                    .into_iter()
                    .map(|t| format!("#{t}"))
                    .collect()
            } else {
                crate::jira::notes_link_matches(db_path, search_term)
                    .into_iter()
                    .map(|l| format!("[[{l}]]"))
                    .collect()
            };
            if candidates.is_empty() {
                self.set_status_message(format!("no notes match {prefix}"));
                return false;
            }
            if candidates.len() == 1 {
                self.note_create_apply_completion(word_start_char, active_cursor, &candidates[0]);
                return true;
            }
            dialog.completion = Some(crate::tui::state::NoteCreateCompletion {
                candidates,
                selected: 0,
            });
            return true;
        }
        let service = note_search::database_service::DatabaseService::new(
            &db_path.display().to_string(),
        );
        let mut criteria = note_search::SearchCriteria {
            list_only: true,
            ..Default::default()
        };
        match prefix {
            // `AttributePair` (the `criteria.attributes` field) is an
            // equality filter: the query builder emits `... WHERE
            // LOWER(json_each.value) = LOWER(?)`, so an empty value
            // string requires the note to have an attribute value that
            // is LITERALLY an empty string — it does NOT mean "any
            // value" / "attribute present". That mismatch is why `@p:`
            // and `@e:` never returned candidates. The vault's actual
            // convention is a `type:` frontmatter field whose VALUE is
            // `project` / `people` (not a top-level `project:` /
            // `people:` key), so we match on that instead via
            // `QueryExpr::Attribute { key: "type", value: Some(...) }`.
            "@p:" => {
                criteria.query_expr = Some(note_search::QueryExpr::Attribute {
                    key: "type".to_string(),
                    value: Some("project".to_string()),
                });
            }
            "@e:" => {
                criteria.query_expr = Some(note_search::QueryExpr::Attribute {
                    key: "type".to_string(),
                    value: Some("people".to_string()),
                });
            }
            "@d:" => {
                criteria.date_range = Some(note_search::DateRange::Today);
            }
            "@7:" | "@w:" => {
                // "Last 7 days" means a rolling window ending
                // today (today and the 6 days before it) — NOT
                // `DateRange::LastWeek`, which is the previous
                // Mon-Sun CALENDAR week and therefore never
                // includes today (or, depending on the day of
                // the week, most of the actual last 7 days).
                let today = chrono::Local::now().date_naive();
                let start = today - chrono::Duration::days(6);
                criteria.date_range = Some(note_search::DateRange::Custom {
                    start: start.format("%Y%m%d").to_string(),
                    end: today.format("%Y%m%d").to_string(),
                });
            }
            // "@n:" uses no
            // filter (all
            // notes).
            _ => {}
        }
        let rows = match service.search_notes(&criteria) {
            Ok(r) => r,
            Err(e) => {
                self.set_status_message(format!("completion query failed: {e}"));
                return false;
            }
        };
        // Notes are always referenced (and searched) by their
        // file BASENAME, not the frontmatter title — two notes
        // can share a title, but basenames are what `[[link]]`
        // actually resolves against. For `@p:` / `@e:` / `@d:`
        // / `@7:` / `@w:` / `@n:`, the candidate is the
        // basename wrapped in `[[ ]]`. Narrowed by whatever the
        // user typed after the prefix (case-insensitive
        // substring match against the basename).
        let search_term_lower = search_term.to_lowercase();
        let candidates: Vec<String> = rows
            .iter()
            .filter_map(|r| {
                let basename = std::path::Path::new(&r.filename)
                    .file_stem()
                    .and_then(|s| s.to_str())?;
                if basename.is_empty() {
                    return None;
                }
                if !search_term_lower.is_empty()
                    && !basename.to_lowercase().contains(&search_term_lower)
                {
                    return None;
                }
                Some(format!("[[{basename}]]"))
            })
            .collect();
        if candidates.is_empty() {
            self.set_status_message(format!("no notes match {prefix}"));
            return false;
        }
        // A single match is unambiguous — insert it directly instead
        // of opening a menu the user would just have to confirm.
        // `dialog` (borrowed at the top of this function) isn't used
        // again on this path, so this fresh `&mut self` borrow is
        // fine (same pattern as the early-return branches above).
        if candidates.len() == 1 {
            self.note_create_apply_completion(word_start_char, active_cursor, &candidates[0]);
            return true;
        }
        // Multiple matches: open the completion menu (own shape,
        // NOT the main query's `CompletionMenu` — that one is
        // hard-wired to `self.query`). The keymap routes arrow
        // keys + Enter to it whenever `dialog.completion.is_some()`.
        dialog.completion = Some(crate::tui::state::NoteCreateCompletion {
            candidates,
            selected: 0,
        });
        true
    }

    /// Replace the word `[word_start_char, cursor_before)`
    /// (character coordinates) in the create-note dialog's active
    /// field with `candidate`, move the cursor to the end of the
    /// inserted text, close the completion menu, and append a
    /// trailing space if the next character isn't already
    /// whitespace. Shared by the single-match auto-apply path in
    /// `try_note_create_completion` and by `Enter` in
    /// `handle_note_create_completion_key`.
    fn note_create_apply_completion(
        &mut self,
        word_start_char: usize,
        cursor_before: usize,
        candidate: &str,
    ) {
        let Some(ref mut dialog) = self.note_create else {
            return;
        };
        match dialog.active_field {
            crate::tui::state::NoteCreateField::Title => {
                let word_byte_start = char_to_byte_index(&dialog.title, word_start_char);
                let word_byte_end = char_to_byte_index(&dialog.title, cursor_before);
                dialog
                    .title
                    .replace_range(word_byte_start..word_byte_end, candidate);
                dialog.title_cursor = word_start_char + candidate.chars().count();
            }
            crate::tui::state::NoteCreateField::Content => {
                let word_byte_start = char_to_byte_index(&dialog.content, word_start_char);
                let word_byte_end = char_to_byte_index(&dialog.content, cursor_before);
                dialog
                    .content
                    .replace_range(word_byte_start..word_byte_end, candidate);
                dialog.content_cursor = word_start_char + candidate.chars().count();
            }
        }
        dialog.completion = None;
        let (active_buf, active_cursor) = match dialog.active_field {
            crate::tui::state::NoteCreateField::Title => (dialog.title.as_str(), dialog.title_cursor),
            crate::tui::state::NoteCreateField::Content => {
                (dialog.content.as_str(), dialog.content_cursor)
            }
        };
        let needs_space = active_buf
            .chars()
            .nth(active_cursor)
            .map(|c| !c.is_whitespace())
            .unwrap_or(true);
        if needs_space {
            self.note_create_push_char(' ');
        }
    }

    /// Open the "add session /
    /// host" dialog. The
    /// dialog is pre-filled
    /// from the currently
    /// selected row's
    /// `directory` (used as
    /// the Dir / Host field)
    /// and `command` (shown in
    /// the dialog title as a
    /// reminder of which
    /// history row the entry
    /// is being created from).
    ///
    /// The action is a no-op
    /// (with a status
    /// message) when no row
    /// is selected, when the
    /// selected row has no
    /// `directory`, or when
    /// the config file can't
    /// be located. A second
    /// invocation while the
    /// dialog is already open
    /// is also a no-op (the
    /// existing dialog stays
    /// on screen).
    fn open_add_entry_dialog(&mut self, kind: AddEntryKind) {
        // Already-open
        // dialog: keep the
        // existing one
        // (re-entering would
        // surprise the user by
        // resetting their
        // typing).
        if self.add_entry_dialog.is_some() {
            return;
        }
        let Some(row) = self.selected_row() else {
            self.set_status_message("no row selected — move to a history row first".to_string());
            return;
        };
        let directory = row.directory.clone();
        if directory.is_empty() {
            self.set_status_message("selected row has no directory — nothing to add".to_string());
            return;
        }
        // Sanity-check the
        // target file (`hosts`
        // or `sessions`, in the
        // same directory as the
        // main config file): it
        // must be locatable,
        // otherwise we can't
        // write the new entry.
        // Both resolve to `None`
        // under the exact same
        // condition as
        // `crate::config_path()`
        // (HOME unset).
        let target_locatable = match kind {
            AddEntryKind::Session => crate::sessions_path(),
            AddEntryKind::Host => crate::hosts_path(),
        }
        .is_some();
        if !target_locatable {
            self.set_status_message(
                "no config directory found — set $HOME so \
                 ~/.config/smarthistory/ can be resolved"
                    .to_string(),
            );
            return;
        }
        self.add_entry_dialog = Some(AddEntryDialog::new(kind, directory, row.command.clone()));
        self.set_status_message(match kind {
            AddEntryKind::Session => "add session: type a name, then Tab".to_string(),
            AddEntryKind::Host => "add host: type a name, then Tab".to_string(),
        });
    }

    /// Open the "create a persistent session from the current one"
    /// dialog (`Action::CreatePersistentSession`): the same
    /// `AddEntryDialog` / `write_new_entry_to_config` machinery
    /// `AddSession` uses, but sourced from the environment rather than
    /// a selected row — `Dir` is the current directory and `Name` is
    /// the multiplexer session the TUI is running inside (tmux
    /// `#{session_name}` / herdr workspace label), so the name can be
    /// overwritten before committing.
    ///
    /// Deliberately does NOT go through `open_add_entry_dialog`, whose
    /// whole job is resolving a *selected row*'s directory and command
    /// and which bails out with "no row selected" — this action works
    /// with an empty result list. A status message (no dialog) when
    /// not inside a multiplexer session, when the current directory
    /// can't be read, or when the sessions file can't be located.
    fn open_create_persistent_session_dialog(&mut self) {
        let Some(current_session) = crate::multiplexer::current_session_name() else {
            self.set_status_message(
                "not inside a tmux session or herdr workspace — nothing to save".to_string(),
            );
            return;
        };
        self.open_persistent_session_dialog_for(current_session);
    }

    /// The body of `open_create_persistent_session_dialog`, with the
    /// current session's name already resolved. Split out so the
    /// pre-fill / locatability logic is reachable in tests without a
    /// live tmux or herdr (see `open_create_persistent_session_dialog`
    /// for the environment-dependent half).
    fn open_persistent_session_dialog_for(&mut self, current_session: String) {
        // Already-open dialog: keep the existing one (re-entering
        // would surprise the user by resetting their typing), same
        // rule `open_add_entry_dialog` follows.
        if self.add_entry_dialog.is_some() {
            return;
        }
        let directory = std::env::current_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_default();
        if directory.is_empty() {
            self.set_status_message("current directory unavailable — nothing to save".to_string());
            return;
        }
        // Same locatability check `open_add_entry_dialog` runs for a
        // session entry (both resolve to `None` under the exact same
        // condition as `crate::config_path()` — HOME unset).
        if crate::sessions_path().is_none() {
            self.set_status_message(
                "no config directory found — set $HOME so \
                 ~/.config/smarthistory/ can be resolved"
                    .to_string(),
            );
            return;
        }
        let mut dialog = AddEntryDialog::new(
            AddEntryKind::Session,
            directory,
            String::new(),
        );
        // Same `AddEntryKind::Session` entry (same fields, same
        // sessions file), but pre-filled from the live multiplexer
        // session rather than a selected row — retitle it so the user
        // can tell which entry they're confirming.
        dialog.dialog_title = Some(" Save current session ");
        // `AddEntryDialog::new` leaves the required `Name` field blank
        // (normally typed by hand) — seed it with the current
        // session's name so the dialog itself is the "overwrite the
        // name" step, and the cursor lands ready to edit it.
        if let Some(name_field) = dialog.fields.first_mut() {
            name_field.value = current_session;
            name_field.cursor = name_field.value.chars().count();
        }
        self.add_entry_dialog = Some(dialog);
        self.set_status_message(
            "create persistent session: edit the name, then Enter to save".to_string(),
        );
    }

    /// Commit the add-entry
    /// dialog: validate the
    /// fields, write the new
    /// entry to the config
    /// file, reload the
    /// in-memory session /
    /// host list, refresh the
    /// panes view, and close
    /// the dialog.
    ///
    /// On validation failure
    /// (e.g. empty Name), the
    /// dialog stays open and
    /// the error is surfaced
    /// in the dialog's own
    /// `error` field (shown
    /// inline in the dialog
    /// title).
    fn commit_add_entry_dialog(&mut self) {
        // Validate first, copying
        // out the first failing
        // field's name so we can
        // release the borrow of
        // `self.add_entry_dialog`
        // before mutating
        // `self.status_message`.
        let failing_name: Option<String> = self.add_entry_dialog.as_ref().and_then(|d| {
            d.fields
                .iter()
                .find(|f| f.required && f.value.trim().is_empty())
                .map(|f| f.name.to_string())
        });
        if let Some(name) = failing_name {
            self.set_status_message(format!("`{}` is required", name));
            if let Some(d) = self.add_entry_dialog.as_mut() {
                d.error = Some(format!("`{}` is required", name));
            }
            return;
        }
        // Hand off to the
        // write helper. On
        // success, the
        // helper closes the
        // dialog and reloads
        // the in-memory lists.
        let result = self.write_new_entry_to_config();
        if let Err(e) = result {
            self.set_status_message(format!("add-entry: {}", e));
            if let Some(d) = self.add_entry_dialog.as_mut() {
                d.error = Some(e);
            }
        }
    }

    /// Write the dialog's
    /// contents as a new
    /// `session.<id>` line in
    /// `~/.config/smarthistory/sessions`
    /// or a new `host.<id>`
    /// line in
    /// `~/.config/smarthistory/hosts`.
    /// On success, reloads
    /// the config and refreshes
    /// the panes view so the
    /// new row appears.
    ///
    /// Returns the new id on
    /// success, or an error
    /// string the caller can
    /// surface to the user.
    fn write_new_entry_to_config(&mut self) -> Result<String, String> {
        // Snapshot the dialog
        // up-front so the
        // immutable borrow of
        // `self.add_entry_dialog`
        // is released before
        // we start mutating
        // `self` below.
        let (kind, fields) = {
            let d = self
                .add_entry_dialog
                .as_ref()
                .ok_or_else(|| "no dialog open".to_string())?;
            (d.kind, d.fields.clone())
        };
        // Sessions and hosts each live in their own dedicated file
        // (not the main config file) — see `crate::sessions_path` /
        // `crate::hosts_path`.
        let target_path = match kind {
            AddEntryKind::Session => crate::sessions_path(),
            AddEntryKind::Host => crate::hosts_path(),
        }
        .ok_or_else(|| "no config directory path (HOME is not set)".to_string())?;
        // Build the
        // config-file lines.
        // Each non-empty
        // field becomes a
        // line:
        //
        // session.proxmox = "Proxmox"
        // session.proxmox.dir = "~/foo"
        // session.proxmox.exec = "nvim"
        //
        // The Name field
        // (config_suffix = "")
        // becomes the first
        // line; sub-fields
        // follow. Empty
        // sub-fields are
        // skipped (no
        // `session.proxmox.dir =`
        // lines for unset
        // values).
        let name = fields
            .first()
            .map(|f| f.value.trim().to_string())
            .ok_or_else(|| "dialog has no name field".to_string())?;
        if name.is_empty() {
            return Err("`Name` is required".to_string());
        }
        // Read the existing sessions/hosts file so we can derive a
        // unique key. A missing file (the user's first session/host
        // entry) is treated as empty content — nothing to collide
        // with, so `unique_config_slug` just returns the bare slug.
        let contents = match std::fs::read_to_string(&target_path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("failed to read {}: {}", target_path.display(), e)),
        };
        let prefix = match kind {
            AddEntryKind::Session => "session",
            AddEntryKind::Host => "host",
        };
        let new_id = crate::tui::state::unique_config_slug(&contents, prefix, &name);
        // Build the new
        // lines. The Name
        // field's value is
        // always written
        // (the Name field is
        // required). Other
        // fields are skipped
        // when empty so the
        // file stays terse.
        let mut lines: Vec<String> = Vec::new();
        for field in &fields {
            let value = field.value.trim();
            if value.is_empty() {
                continue;
            }
            let line = if field.config_suffix.is_empty() {
                // Name field.
                format!("{}.{} = {:?}", prefix, new_id, value)
            } else {
                format!("{}.{}{} = {:?}", prefix, new_id, field.config_suffix, value,)
            };
            lines.push(line);
        }
        // Append to the
        // file. Use a
        // trailing newline
        // if the file
        // doesn't end in
        // one (or is empty
        // / newly created),
        // and a blank line
        // separator between
        // existing content
        // and the new block
        // for readability.
        let mut new_contents = contents.clone();
        if !new_contents.is_empty() && !new_contents.ends_with('\n') {
            new_contents.push('\n');
        }
        if !new_contents.is_empty() {
            new_contents.push('\n');
        }
        for line in &lines {
            new_contents.push_str(line);
            new_contents.push('\n');
        }
        // Ensure the parent directory
        // (`~/.config/smarthistory/`)
        // exists — it already does in
        // practice (the main config
        // file lives there too), but a
        // from-scratch install that has
        // never written a config file
        // yet would otherwise fail the
        // write below with ENOENT.
        if let Some(parent) = target_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {}", parent.display(), e))?;
        }
        // Atomic write:
        // write to a temp
        // file in the same
        // directory, then
        // rename over the
        // original. This
        // avoids leaving a
        // half-written
        // file if the
        // process is killed
        // mid-write.
        let tmp_path = target_path.with_extension("tmp");
        std::fs::write(&tmp_path, new_contents.as_bytes())
            .map_err(|e| format!("failed to write {}: {}", tmp_path.display(), e,))?;
        std::fs::rename(&tmp_path, &target_path).map_err(|e| {
            format!(
                "failed to rename {} to {}: {}",
                tmp_path.display(),
                target_path.display(),
                e,
            )
        })?;
        // Reload the config
        // and update the
        // in-memory session /
        // host lists. Uses
        // `Config::load_tui`
        // (not the plain
        // `load()`) so both
        // the `hosts` and
        // `sessions` files are
        // folded in, not just
        // whichever one we
        // just wrote to. The
        // reload also re-merges
        // the SSH config for
        // host entries, so
        // a user adding a
        // new host whose
        // alias matches an
        // existing SSH
        // config block
        // gets the
        // auto-filled
        // defaults
        // (Hostname, User,
        // etc.) on the very
        // next refresh.
        let new_cfg = crate::Config::load_tui();
        self.sessions = new_cfg.sessions();
        self.hosts = new_cfg.hosts();
        self.host_defs = new_cfg.host_defs();
        // The panes view
        // was populated
        // from
        // `self.session_panes`
        // BEFORE we updated
        // sessions / hosts.
        // Clear and
        // re-refresh so the
        // `# sessions` and
        // `# hosts` blocks
        // pick up the new
        // entries. Drop the pane
        // snapshot too, so the
        // rebuild reads the
        // monitor cache and starts
        // a fresh live fetch
        // instead of reusing what
        // `*` saw when it opened.
        self.session_panes.clear();
        self.pane_snapshot = None;
        self.live_panes_request = None;
        self.refresh();
        // Close the dialog.
        self.add_entry_dialog = None;
        let kind_label = match kind {
            AddEntryKind::Session => "session",
            AddEntryKind::Host => "host",
        };
        self.set_status_message(format!("added {} {:?} (key={})", kind_label, name, new_id,));
        Ok(new_id)
    }

    /// Restore the picker to the theme that was active when it
    /// opened, then close. Used on `Esc`.
    fn close_theme_picker_revert(&mut self) {
        if let Some(picker) = self.theme_picker.take() {
            self.theme = picker.original;
            install_palette(self.theme);
        }
    }

    /// Commit the currently selected theme and close the picker.
    /// The picker is already applying live updates as the user
    /// navigates, so on `Enter` we close the overlay AND
    /// write the chosen theme slug to the config file. The
    /// write is per-scheme: when the active scheme is
    /// light, the new slug goes into `theme.light=`; when
    /// it's dark, the new slug goes into `theme.dark=`.
    /// The OTHER scheme's value is left untouched (so a
    /// user with `theme.light=gruvbox-light theme.dark=dracula`
    /// who opens the picker on a light terminal and picks
    /// `catppuccin-latte` ends up with
    /// `theme.light=catppuccin-latte theme.dark=dracula` —
    /// the dark theme is preserved).
    ///
    /// The write is best-effort: a config-write failure
    /// surfaces as a status message but doesn't block the
    /// commit (the user's choice still applies for the
    /// current session via the in-memory `app.theme`; they
    /// just don't get persistence until they fix the file
    /// permission and pick again). The legacy single-key
    /// `theme=` line in the session file is no longer the
    /// source of truth — the per-scheme config keys are.
    fn close_theme_picker_commit(&mut self) {
        let chosen = self.theme;
        self.theme_picker = None;
        // Resolve the active scheme — the picker is
        // showing the live preview, so the scheme is
        // whatever's currently active (loaded from the
        // session file at startup, or toggled since via
        // `Action::ToggleColorScheme`).
        let scheme = self.detected_scheme;
        let scheme_label = scheme.label();
        // Compute the slug to write. `SelectedTheme::None`
        // is a special case: it means "the manual
        // `tuicolor.*` palette" and is not a valid value
        // for `theme.<scheme>=` (which is reserved for
        // built-in theme slugs). We map it to a sentinel
        // that effectively unsets the slot — the user
        // can always set the other scheme to fall back
        // to the manual palette. In practice the picker
        // doesn't let the user select `None` via
        // `Enter` (the `None` row is filtered out of
        // the live-updated selection), so this branch
        // is mostly defensive.
        let new_value = match chosen {
            SelectedTheme::None => String::new(),
            SelectedTheme::Builtin(b) => b.slug().to_string(),
        };
        if let Err(e) =
            write_theme_to_config(scheme, &new_value)
        {
            self.set_status_message(format!(
                "theme change not persisted: {} (in-memory change still applies; the file at {} is unchanged)",
                e,
                crate::config_path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "<unknown>".to_string()),
            ));
        } else if new_value.is_empty() {
            self.set_status_message(format!(
                "cleared theme.{} in config (other scheme's value, if any, is preserved)",
                scheme_label
            ));
        } else {
            self.set_status_message(format!(
                "wrote theme.{}={} to config (other scheme's value, if any, is preserved)",
                scheme_label,
                new_value
            ));
        }
    }

    fn is_labeled_view(&self) -> bool {
        // The labeled pane is always available, so the toggle state is
        // determined by the dedicated `labeled_list_state` which we
        // keep synchronized with `list_state` for the moment.
        self.labeled_list_state.selected().is_some() || !self.labeled_rows.is_empty()
    }

    /// Re-query the database for all rows that have an associated
    /// comment. This powers the always-available "labeled" pane.
    fn refresh_labeled(&mut self) {
        self.labeled_rows = crate::tui::labeled::fetch(self).unwrap_or_default();
        if self.labeled_rows.is_empty() {
            self.labeled_list_state.select(None);
        } else {
            self.labeled_list_state.select(Some(0));
        }
    }

    // `fetch_labeled` was extracted to
    // `crate::tui::labeled::fetch` (the SQL query that
    // returns every history row that has a comment —
    // used to populate the labeled-rows partition that
    // `build_merged_rows` mixes in alongside the primary
    // fetch).


    fn delete_selected(&mut self) -> Result<()> {
        // Delete ALL history items with the same command text
        // (not just the one row). The user's intent when pressing
        // Ctrl-D on a history entry is "remove this command from
        // my history" — keeping duplicates with the same text
        // would be confusing. We also delete the command's
        // comment (if any) and its captured output rows (the
        // `history_output` table is `ON DELETE CASCADE` in
        // schema but SQLite doesn't enable FK enforcement by
        // default, so we do the cleanup explicitly).
        if let Some(row) = self.selected_row() {
            let command = row.command.clone();
            // Delete the comment for this command (if any).
            // The `command_comments` table has one row per
            // unique command text, so this removes the comment
            // globally — the user's intent is to remove the
            // command entirely, not leave an orphaned comment.
            self.conn.execute(
                "DELETE FROM command_comments WHERE command = ?1",
                params![&command],
            )?;
            // Delete captured output for all history rows
            // with this command (explicit cascade — SQLite's
            // `ON DELETE CASCADE` is not active without
            // `PRAGMA foreign_keys = ON`).
            self.conn.execute(
                "DELETE FROM history_output WHERE history_id IN \
                 (SELECT id FROM history WHERE command = ?1)",
                params![&command],
            )?;
            // Delete all history rows with the same command text.
            self.conn
                .execute("DELETE FROM history WHERE command = ?1", params![&command])?;
            self.refresh();
            self.refresh_labeled();
        }
        self.confirm_delete = None;
        Ok(())
    }

    fn delete_matching(&mut self) -> Result<()> {
        let (where_clause, params) = self.build_where();
        let sql = format!(
            "DELETE FROM history WHERE id IN (SELECT h.id FROM history h LEFT JOIN command_comments c ON h.command = c.command{})",
            where_clause
        );
        let params_ref: Vec<&dyn rusqlite::ToSql> = params.iter().map(|p| p.as_ref()).collect();
        self.conn.execute(&sql, &params_ref[..])?;
        self.refresh();
        self.refresh_labeled();
        self.confirm_delete = None;
        Ok(())
    }

    /// Delete ALL history entries whose `directory` column
    /// matches `dir`. Used by the directory-mode (`#`)
    /// delete flow: pressing `Ctrl-D` on a directory row
    /// prompts the user to confirm, then drops every
    /// command that was ever run in that directory.
    fn delete_directory(&mut self, dir: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM history WHERE directory = ?1", params![dir])?;
        self.refresh();
        self.refresh_labeled();
        self.confirm_delete = None;
        Ok(())
    }

    /// Run `git worktree remove --force` for the `Action::DisposeWorktree`
    /// confirmation dialog. Unlike the DB-backed `delete_*` methods above,
    /// this is a fallible external command, so success and failure both
    /// get a status message — same convention `handle_confirm_signal_key`'s
    /// `send_signal` call uses. On success, `refresh()` re-runs `git
    /// worktree list` (the same way every other keystroke does) so the
    /// row disappears immediately; on failure, the row list is left
    /// untouched so the user can see what's still there.
    ///
    /// `shown_dirty` is the dirty flag the confirmation dialog displayed
    /// when it opened (`ConfirmMode::DisposeWorktree`'s `dirty` field).
    /// The dialog can sit open for a while — the user might switch to
    /// another terminal and edit files in the worktree before coming
    /// back and pressing `y`. Re-checking dirtiness fresh here, right
    /// before `--force` actually runs, closes that window: if the
    /// worktree is dirty NOW but wasn't when the warning was shown, we
    /// refuse rather than silently force-discarding work the user was
    /// never warned about.
    fn dispose_worktree(&mut self, repo_root: &std::path::Path, path: &str, shown_dirty: bool) {
        let now_dirty = crate::tui::mode::worktree::repo_is_dirty(std::path::Path::new(path));
        if now_dirty && !shown_dirty {
            self.confirm_delete = None;
            self.set_status_message(format!(
                "worktree {path} changed since this dialog opened (now has uncommitted changes); \
                 dispose it again to see the up-to-date warning"
            ));
            return;
        }
        match crate::tui::mode::worktree::remove_worktree(repo_root, path) {
            Ok(()) => {
                self.worktree_listing = None;
                self.refresh();
                self.set_status_message(format!("removed worktree {path}"));
            }
            Err(e) => {
                self.set_status_message(format!("failed to remove worktree {path}: {e}"));
            }
        }
        self.confirm_delete = None;
    }

    /// Toggle the marked state of the currently selected row
    /// (`Action::ToggleMark`, `C-x` by default). A quiet no-op
    /// when nothing is selected — marking isn't destructive, so
    /// there's nothing worth a status message for.
    fn toggle_mark(&mut self) {
        let Some(key) = self.selected_row().map(mark_key) else {
            return;
        };
        if !self.marked_ids.remove(&key) {
            self.marked_ids.insert(key);
        }
    }

    /// Clear every mark (`Action::ClearMarks`). Always succeeds;
    /// a status message confirms the count cleared so the user
    /// gets feedback even when the list itself doesn't visibly
    /// change (e.g. the marked rows are currently scrolled out
    /// of view).
    fn clear_marks(&mut self) {
        let n = self.marked_ids.len();
        self.marked_ids.clear();
        self.set_status_message(if n == 0 {
            "No marks to clear".to_string()
        } else {
            format!("Cleared {} mark{}", n, if n == 1 { "" } else { "s" })
        });
    }

    /// Mark every currently-visible row (`Ctrl-A` inside a locked
    /// completion picker session — see `file_picker_lock` /
    /// `process_picker_lock`, both of which use this same generic
    /// helper). No general "select all" action exists outside a
    /// picker; this is intentionally picker-only (see the
    /// `handle_key` guards that intercept `Ctrl-A` before it would
    /// otherwise reach the default `Action::OpenHelp` binding).
    fn picker_select_all(&mut self) {
        self.marked_ids = self.merged_rows.iter().map(mark_key).collect();
    }

    /// True iff a locked `--glob-complete-dir` (directory) picker
    /// session is active, as opposed to a `--glob-complete` (file)
    /// session or no lock at all. Single source of truth for the
    /// `file_picker_lock.kind` check, shared with `render.rs`'s
    /// list-title override and `mode::files::fetch`'s row-kind
    /// filter.
    pub(crate) fn is_directory_picker(&self) -> bool {
        matches!(
            self.file_picker_lock.as_ref().map(|l| l.kind),
            Some(FilePickerKind::Directories)
        )
    }

    /// Confirm the locked file-completion picker's selection
    /// (Enter/Left/Right, all treated identically — see the
    /// `handle_key` guard). For a `Files`-kind session, reuses
    /// `smart_action_targets()` (marked rows if any, else just the
    /// selected row) so `Ctrl-A` + Enter and a plain Enter share the
    /// same underlying logic. A `Directories`-kind session (`cd
    /// proj*<TAB>`) deliberately does NOT honor marks — `Ctrl-A` is
    /// already swallowed for it in `handle_key`, but this is
    /// belt-and-suspenders: cd-ing into more than one directory
    /// doesn't mean anything, so it's always just the single
    /// selected row regardless of how marks got set. Each
    /// target's path is made relative to `file_picker_lock.base_root`
    /// (the shell's actual cwd, or `--root` if given) — NOT
    /// `row.command` (already relative, but to the possibly-narrower
    /// glob-scoped walk root, e.g. `banana.txt` instead of
    /// `foo/banana.txt` for a `foo/*` search) and NOT `row.directory`
    /// as-is (absolute) — so the spliced-back completion reads the
    /// way a real shell glob expansion would (`vi jira-notes.md`,
    /// not `vi /home/user/project/jira-notes.md`). Falls back to the
    /// absolute path in the (should-be-unreachable) case `directory`
    /// doesn't actually start with `base_root`. Shell-quoted and
    /// space-joined into `self.selection`; `pick_mode` is always
    /// `EditEnd` (insert-only, cursor at end) — never `Run` — since
    /// accepting a file completion should never submit/execute the
    /// line, matching how normal Tab-completion behaves. A no-op
    /// (dialog stays open) when nothing is selected, same silent-
    /// no-op convention `smart_open_for_file` already uses.
    fn file_picker_confirm_selection(&mut self) {
        let is_dirs = self.is_directory_picker();
        let targets: Vec<HistoryRow> = if is_dirs {
            self.selected_row().cloned().into_iter().collect()
        } else {
            self.smart_action_targets()
        };
        if targets.is_empty() {
            return;
        }
        let base_root = self.file_picker_lock.as_ref().map(|l| l.base_root.clone());
        let joined = targets
            .iter()
            .map(|r| {
                let relative = base_root.as_ref().and_then(|base| {
                    std::path::Path::new(&r.directory)
                        .strip_prefix(base)
                        .ok()
                        .map(|p| p.to_string_lossy().into_owned())
                });
                crate::util::shell_quote(relative.as_deref().unwrap_or(&r.directory))
            })
            .collect::<Vec<_>>()
            .join(" ");
        self.selection = Some(joined);
        self.pick_mode = Some(PickMode::EditEnd);
    }

    /// Confirm the locked process-completion picker's selection
    /// (Enter/Left/Right, all treated identically — see the
    /// `handle_key` guard). Reuses `smart_action_targets()` (marked
    /// rows if any, else just the selected row) exactly like the
    /// `Files`-kind file picker — `kill` can legitimately target
    /// more than one PID at once, unlike `cd`. Each target's PID
    /// (`row.id`, set by `mode::processes::fetch`) is space-joined
    /// into `self.selection` — no shell-quoting needed, PIDs are
    /// always plain integers. `pick_mode` is always `EditEnd`
    /// (insert-only, cursor at end) — never `Run` — so accepting a
    /// completion never submits/executes the line, and critically
    /// never opens the normal processes-mode signal-confirmation
    /// dialog (that path is bypassed entirely by the `handle_key`
    /// guard, not reached from here at all). A no-op (dialog stays
    /// open) when nothing is selected.
    fn process_picker_confirm_selection(&mut self) {
        let targets = self.smart_action_targets();
        if targets.is_empty() {
            return;
        }
        let joined = targets
            .iter()
            .map(|r| r.id.to_string())
            .collect::<Vec<_>>()
            .join(" ");
        self.selection = Some(joined);
        self.pick_mode = Some(PickMode::EditEnd);
    }

    /// Delete every marked row (`Action::BulkDeleteMarked`,
    /// after the `ConfirmMode::DeleteMarked` confirmation
    /// dialog). Deletes by an explicit id list — unlike
    /// `delete_matching`, the marked set already IS the
    /// explicit list, so there's no `build_where()` clause to
    /// derive. Synthetic ids from non-history-table modes
    /// (todo/panes/etc. — see the `marked_ids` doc comment on
    /// `App`) simply match zero rows here: the `history` table's
    /// `INTEGER PRIMARY KEY` is always positive, so a negative
    /// synthetic id can never collide with a real row.
    fn delete_marked(&mut self) -> Result<()> {
        if self.marked_ids.is_empty() {
            self.confirm_delete = None;
            return Ok(());
        }
        // Extract the raw ids for the SQL `IN` list — the
        // `comment` half of the mark key only matters for
        // disambiguating same-id rows in-memory (see the
        // `marked_ids` doc comment); a duplicate id in the `IN`
        // list (possible if two marked rows happen to share a
        // synthetic id, e.g. two todos) is a harmless no-op for
        // SQL, not a double-delete.
        let ids: Vec<i64> = self.marked_ids.iter().map(|(id, _)| *id).collect();
        let placeholders = vec!["?"; ids.len()].join(",");
        let sql = format!("DELETE FROM history WHERE id IN ({})", placeholders);
        self.conn
            .execute(&sql, rusqlite::params_from_iter(ids.iter()))?;
        self.marked_ids.clear();
        self.refresh();
        self.refresh_labeled();
        self.confirm_delete = None;
        Ok(())
    }

    /// The data index of the list row drawn at screen cell
    /// (`column`, `row`), from the last frame's
    /// [`App::list_row_map`]. `None` outside the list, on its frame,
    /// or on top padding.
    pub(crate) fn list_row_at(&self, column: u16, row: u16) -> Option<usize> {
        if !self
            .list_area
            .contains(ratatui::layout::Position::new(column, row))
        {
            return None;
        }
        let k = row.checked_sub(self.list_area.y + 1)? as usize;
        let idx = (*self.list_row_map.get(k)?)?;
        (idx < self.merged_rows().len()).then_some(idx)
    }

    fn handle_mouse_event(&mut self, mouse: crossterm::event::MouseEvent) {
        use crossterm::event::{MouseEventKind, MouseButton};
        match mouse.kind {
            MouseEventKind::ScrollDown => {
                if self.list_area.contains(ratatui::layout::Position::new(mouse.column, mouse.row)) {
                    self.move_selection(-1);
                    crate::tui::mode::ensure_selected_context(self);
                }
            }
            MouseEventKind::ScrollUp => {
                if self.list_area.contains(ratatui::layout::Position::new(mouse.column, mouse.row)) {
                    self.move_selection(1);
                    crate::tui::mode::ensure_selected_context(self);
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(data_idx) = self.list_row_at(mouse.column, mouse.row) {
                    self.list_state.select(Some(data_idx));
                    crate::tui::mode::ensure_selected_context(self);
                }
            }
            MouseEventKind::Moved => {
                self.hover_row = self.list_row_at(mouse.column, mouse.row);
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if self.pane_layout == crate::tui::state::PaneLayout::Right {
                    let right_x = self.detail_area.x + self.detail_area.width;
                    let detail_width = right_x.saturating_sub(mouse.column);
                    if right_x > 0 {
                        let pct = (detail_width as u32 * 100 / right_x as u32) as u16;
                        self.pane_width = self.pane_width.set_raw(pct);
                    }
                } else if self.pane_layout == crate::tui::state::PaneLayout::Bottom {
                    let bottom_y = self.detail_area.y + self.detail_area.height;
                    let new_height = bottom_y.saturating_sub(mouse.row);
                    let page_size = crossterm::terminal::size()
                        .map(|(_, rows)| rows as usize)
                        .unwrap_or(20);
                    self.pane_height = self.pane_height.set_raw(new_height, page_size);
                }
            }
            _ => {}
        }
    }
}

/// Run the TUI.
///
/// The TUI renders to **stderr** (so it doesn't pollute the parent
/// shell's `$(...)` capture, which reads stdout). The selected command
/// is printed to **stdout** by the caller (`main`).
///
/// Resolve the TUI's initial query at startup. The precedences
/// are:
///   1. If `override_session_query` is true (the new `--prefix
///      <char>` CLI flag was given), the persisted `session_query`
///      is NOT restored — the user explicitly asked to start in a
///      particular prefix mode this launch. The returned
///      `effective_query` is the `initial_query` (which `main`
///      pre-fills with the prefix character when `--prefix` is
///      present), and `prefilled_query` is `None` (so the TUI's
///      `query_prefilled` flag is `false`, the user typed fresh
///      text and the cursor sits at the end).
///   2. Otherwise, if the session file has a persisted query,
///      it takes precedence — the user's last query is restored.
///      `effective_query` is the persisted value, and
///      `prefilled_query` is the persisted value (so the TUI
///      treats it as pre-filled text rather than fresh input,
///      and the first character typed replaces the pre-filled
///      buffer instead of appending).
///   3. Otherwise, the CLI-supplied `initial_query` (`--query`) is
///      used as-is, `prefilled_query` is `None`.
///
/// Returns `(prefilled_query, effective_query)` so `run_tui_to_stdout`
/// can pass both fields into `App::new` (the `query_prefilled` flag is
/// `prefilled_query.is_some()`).
///
/// The helper is extracted out of `run_tui_to_stdout` so its precedence
/// contract can be unit-tested directly (the surrounding `run_tui_to_stdout`
/// body is hard to test: it does terminal setup and TTY interaction).
fn resolve_initial_query(
    initial_query: &str,
    session_query: Option<&str>,
    override_session_query: bool,
) -> (Option<String>, String) {
    if override_session_query {
        return (None, initial_query.to_string());
    }
    match session_query {
        Some(q) => (Some(q.to_string()), q.to_string()),
        None => (None, initial_query.to_string()),
    }
}


/// The number of source-context lines loaded around a selected
/// symbol (`tags` / `codegraph` modes). 25 before, the match
/// line, and 24 after — i.e. 50 lines — give the user a full
/// function-body-or-file view in the `Ctrl-O` overlay while the
/// inline preview pane still shows whatever fits its height.
/// The `>>` marker on the match line stays aligned across the
/// half-window regardless of how much before/after context exists
/// toward the file boundaries.
pub const SOURCE_CONTEXT_LINES: usize = 50;

/// Read up to 5 lines of source context around `line_number` (2
/// before, the line itself, 2 after) from the given file, caching
/// the entire file's contents in `cache` so repeated lookups in the
/// same file (common for tags mode, where many symbols live in one
/// source file, and for ag mode, where several matches often land in
/// the same file) only hit the disk once per search/session. Returns
/// the context as a newline-joined string; the match line is
/// prefixed with `>> ` so the user can spot it at a glance in the
/// details pane. Returns the empty string on any error (file not
/// found, line number out of range, etc.) — callers treat the
/// context as best-effort.
pub fn read_source_context_with_cache(
    filepath: &str,
    line_number: usize,
    cache: &mut std::collections::HashMap<std::path::PathBuf, String>,
) -> String {
    if line_number == 0 {
        return String::new();
    }
    let path = std::path::PathBuf::from(filepath);
    if !cache.contains_key(&path) {
        match std::fs::read_to_string(&path) {
            Ok(contents) => {
                cache.insert(path.clone(), contents);
            }
            Err(_) => return String::new(),
        }
    }
    let contents = match cache.get(&path) {
        Some(s) => s,
        None => return String::new(),
    };
    let lines: Vec<&str> = contents.lines().collect();
    let target = line_number.saturating_sub(1);
    if target >= lines.len() {
        return String::new();
    }
    let half = SOURCE_CONTEXT_LINES / 2;
    let start = target.saturating_sub(half);
    let end = (target + half).min(lines.len());
    let mut out: Vec<String> = Vec::new();
    for (i, line) in lines[start..end].iter().enumerate() {
        let absolute = start + i;
        if absolute == target {
            out.push(format!(">> {:>5}  {}", line_number, line));
        } else {
            out.push(format!("   {:>5}  {}", absolute + 1, line));
        }
    }
    out.join("\n")
}

/// Prepend a single space to a TUI-staged selection
/// before it runs in the parent shell. Zsh's
/// `HIST_NO_STORE` (default-on) treats any command
/// whose first character is whitespace as "do not
/// save to the shell history" — the canonical
/// convention for "this command shouldn't be
/// persisted". The TUI honours the same convention
/// by prepending a space to every staged selection, so
/// the user's shell history doesn't accumulate
/// `bat README.md` (etc.) entries that the TUI
/// picked. The smarthistory DB also honours the same
/// convention (see `_smarthistory_precmd` in
/// `init.zsh`) — a space-prefixed command is
/// sensitive (a credential, a destructive op, a
/// private URL) and must not be persisted in either
/// place.
///
/// The space is prepended unconditionally (even on
/// already-space-prefixed commands — the user might
/// have set the selection themselves; the double-space
/// is harmless). An empty selection becomes `" "`,
/// which the parent shell will reject as an empty
/// command — the same as before this helper existed;
/// we're not changing the contract, just normalising
/// the format.
fn prefix_selection_with_space(sel: String) -> String {
    format!(" {}", sel)
}

/// Mode-aware wrapper around [`prefix_selection_with_space`].
/// Returns the selection unchanged when `mode_char` is
/// [`MODE_NONE`] (the plain no-prefix history mode);
/// otherwise prepends a single space so the parent
/// shell treats the command as "do not save to shell
/// history" (zsh `HIST_NO_STORE`) and the smarthistory
/// `init.zsh` precmd hook skips the DB write.
///
/// The history-mode exception is the user's
/// explicit request: replaying a row from history is a
/// command they *want* recorded — recording it keeps
/// the frequency stats accurate (so `Ctrl-S` next-
/// probable-command suggestions stay useful) and lets
/// the same command surface in future searches. Every
/// other mode (`+`, `=`, `?`, `@`, `!`, `#`, `*`, `-`,
/// `/`, `$`, `&`, `,`, `^`) stages a one-shot read (`bat
/// README.md`, `note_search edit-note <id>`, `open
/// <jira-url>`, etc.) that the user typically doesn't
/// want cluttering the DB — the space prefix keeps the
/// DB focused on commands worth recalling.
///
/// `mode_char` is the result of [`query_mode_char`] on
/// the current `app.query`; the caller computes it once
/// before taking the selection so the borrow of `app`
/// is released by the time `app.selection.take()` runs.
/// Whether the TUI should run the staged selection itself (`sh -c`)
/// instead of printing it for a parent shell to `eval`.
///
/// Only a `*`-mode pick qualifies: its command is a multiplexer switch
/// (`smarthistory rex focus-pane ...`, `tmux switch-client ...`) that
/// does nothing until something runs it. Under the zsh widget stdout
/// is captured by `$(...)` and the widget runs it; a bare
/// `smarthistory --prefix '*'` typed at the prompt prints to the
/// terminal, where nothing ever would. Edit picks (`Left`/`Right`)
/// only prefill the line, so they are never run.
fn runs_staged_command_itself(
    mode_char: char,
    prefixes: &crate::QueryPrefixes,
    pick_mode: i32,
    stdout_is_terminal: bool,
) -> bool {
    stdout_is_terminal && pick_mode == exit_code::RUN && mode_char == prefixes.panes
}

fn maybe_prefix_selection_with_space(sel: String, mode_char: char) -> String {
    if mode_char == MODE_NONE {
        sel
    } else {
        prefix_selection_with_space(sel)
    }
}

/// Run `smarthistory tui check` — the prefix-mode health
/// check. Builds a minimal `App` (same config / DB /
/// multiplexer setup as the TUI startup, but no terminal
/// rendering), runs the per-mode checks via
/// [`crate::tui::mode::run_all_checks`], and prints a
/// human-readable report.
///
/// When `prefix` is `Some`, only that prefix mode is
/// checked. When `None`, every prefix mode is checked.
///
/// Exit code: 0 if all checks pass, 1 if any `Warning`,
/// 2 if any `Error`.
pub fn run_tui_check(prefix: Option<String>, _exec: bool) -> Result<()> {
    use crate::tui::mode::{CheckStatus, ModeKind};

    let conn = crate::init_db()?;
    let app_cfg = Config::load_tui();
    let bindings = app_cfg.key_bindings().clone();
    let query_prefixes = app_cfg.query_prefixes().clone();
    let notes_database = app_cfg.notes_database().map(|p| p.to_path_buf());
    let notes_dir = app_cfg.notes_dir().map(|p| p.to_path_buf());
    let llm_config = app_cfg.llm().cloned();
    let multiplexer = crate::multiplexer::backend_for(app_cfg.multiplexer());
    // No theme rendering in check mode, but install
    // the default palette anyway so `check` functions
    // that read colours don't panic on a missing
    // thread-local.
    crate::tui::theme::install_palette(crate::tui::theme::SelectedTheme::None);

    // Resolve which mode to check.
    let only: Option<ModeKind> = prefix.as_deref().and_then(|c| {
        let c = c.chars().next()?;
        // Match against the configured prefix chars,
        // not the defaults — so `--prefix @` works even
        // after the user remapped `prefix.notes=.`.
        match c {
            _ if c == query_prefixes.notes => Some(ModeKind::Notes),
            _ if c == query_prefixes.todo => Some(ModeKind::Todo),
            _ if c == query_prefixes.tags => Some(ModeKind::Tags),
            _ if c == query_prefixes.codegraph => Some(ModeKind::Codegraph),
            _ if c == query_prefixes.files => Some(ModeKind::Files),
            _ if c == query_prefixes.ag => Some(ModeKind::Ag),
            _ if c == query_prefixes.llm => Some(ModeKind::Llm),
            _ if c == query_prefixes.question => Some(ModeKind::Question),
            _ if c == query_prefixes.output => Some(ModeKind::Output),
            _ if c == query_prefixes.directories => Some(ModeKind::Directories),
            _ if c == query_prefixes.panes => Some(ModeKind::Panes),
            _ if c == query_prefixes.jira => Some(ModeKind::Jira),
            _ if c == query_prefixes.segments => Some(ModeKind::Segments),
            _ if c == query_prefixes.similar => Some(ModeKind::Similar),
            _ if c == query_prefixes.paperless => Some(ModeKind::Paperless),
            _ if c == query_prefixes.browser => Some(ModeKind::Browser),
            _ if c == query_prefixes.zoxide => Some(ModeKind::Zoxide),
            _ if c == query_prefixes.processes => Some(ModeKind::Processes),
            _ if c == query_prefixes.worktree => Some(ModeKind::Worktree),
            _ if c == query_prefixes.source => Some(ModeKind::Source),
            _ => None,
        }
    });
    if prefix.is_some() && only.is_none() {
        anyhow::bail!(
            "unknown prefix {:?}; expected one of the configured prefix characters",
            prefix
        );
    }

    let home_list = build_home_list(&app_cfg);
    let session_subdirs = build_session_subdirs(&app_cfg);
    let app = App::new(
        conn,
        Mode::Global,
        String::new(),
        true,                  // duplicate_filter
        ExitFilter::default(),
        SortOrder::default(),
        false,                 // query_prefilled
        crate::tui::theme::SelectedTheme::None,
        // The check command runs headless (no TTY,
        // no theme rendering), so the detected
        // scheme is irrelevant. We pass `Dark`
        // (the historical default) just to
        // satisfy the parameter.
        crate::tui::theme::ColorScheme::Dark,
        bindings,
        None,                  // llm client
        llm_config,
        app_cfg.paperless().cloned(),
        query_prefixes,
        notes_database,
        notes_dir,
        app_cfg.worktree_basedir().map(|p| p.to_path_buf()),
        app_cfg.worktree_default_branch().map(|s| s.to_string()),
        app_cfg.todo_line_option().to_string(),
        app_cfg.jira_fragments().clone(),
        app_cfg.files_ignores().to_vec(),
        app_cfg.smart_open_file_commands().clone(),
        multiplexer,
        crate::tui::state::PaneVisibility::default(),
        crate::tui::state::PaneHeight::default(),
        home_list,
        session_subdirs,
    );

    let reports = crate::tui::mode::run_all_checks(&app, only);
    print_check_report(&reports);

    // Exit code: 0 = all ok, 1 = warnings, 2 = errors.
    let any_error = reports.iter().any(|r| r.worst_status() == CheckStatus::Error);
    let any_warning = reports.iter().any(|r| r.worst_status() == CheckStatus::Warning);
    if any_error {
        std::process::exit(2);
    } else if any_warning {
        std::process::exit(1);
    }
    Ok(())
}

/// Print a human-readable check report.
fn print_check_report(reports: &[crate::tui::mode::CheckReport]) {
    use crate::tui::mode::CheckStatus;

    println!("smarthistory prefix-mode health check");
    println!("======================================");
    println!();

    for report in reports {
        let (icon, _label) = match report.worst_status() {
            CheckStatus::Ok => ("✓", "ok"),
            CheckStatus::Warning => ("⚠", "WARN"),
            CheckStatus::Error => ("✗", "FAIL"),
        };
        println!("  {} {} — {}", icon, report.mode.display_name(), report.message);
        for detail in &report.details {
            let (dicon, _) = match detail.worst_status() {
                CheckStatus::Ok => ("  ✓", ""),
                CheckStatus::Warning => ("  ⚠", ""),
                CheckStatus::Error => ("  ✗", ""),
            };
            println!("      {} {}", dicon, detail.message);
        }
    }

    println!();
    let errors = reports.iter().filter(|r| r.worst_status() == CheckStatus::Error).count();
    let warnings = reports.iter().filter(|r| r.worst_status() == CheckStatus::Warning).count();
    let oks = reports.iter().filter(|r| r.worst_status() == CheckStatus::Ok).count();
    println!("  {} ok, {} warning(s), {} error(s)", oks, warnings, errors);
}

pub fn run_tui_to_stdout(
    initial_mode: String,
    initial_query: String,
    conn: Connection,
    llm: Option<Box<dyn crate::llm::LlmClient>>,
    llm_config: Option<crate::llm::LlmConfig>,
    override_session_query: bool,
    override_pane_visibility: Option<&str>,
    override_panes_filter: Option<&str>,
    override_pane_height: Option<&str>,
    cli_overrides: CliOverrides,
    // `true` when the user
    // passed `--create-note`
    // on the CLI. The TUI
    // opens the two-field
    // `create-note` dialog
    // immediately after
    // construction (same
    // shape as pressing the
    // `Action::CreateNote`
    // keybinding on the
    // first frame). The
    // dialog is the same
    // one the interactive
    // `Ctrl-S` path uses,
    // so the staged command
    // and submission
    // behavior are
    // identical to pressing
    // the action from
    // inside the TUI.
    open_create_note_on_start: bool,
    // `Some((title, content))` when the caller wants the dialog
    // pre-filled with explicit text instead of the usual
    // "prefill from the selected row" behavior — used by
    // `smarthistory create-note --title/--content`, which has no
    // TUI row selection to draw from since the TUI hasn't started
    // yet. `None` preserves the existing `--create-note` behavior
    // (prefill from selection, or blank if nothing selected).
    // Ignored when `open_create_note_on_start` is `false`.
    create_note_prefill: Option<(String, String)>,
    // `Some(kind)` when `--glob-complete <PATTERN>` (`Files`) or
    // `--glob-complete-dir <PATTERN>` (`Directories`) was given —
    // locks the whole session into the file/directory-completion
    // picker (see `FilePickerLock`). `initial_query` has already
    // been set to `<files-prefix><PATTERN>` by the caller
    // (`run_tui_command`) by the time this reaches here regardless
    // of kind; this is just "also install the lock (with this
    // kind)," not "also seed the query."
    file_picker_kind: Option<FilePickerKind>,
    // `true` when `--pid-complete <PATTERN>` was given — locks the
    // whole session into the process-completion picker (see
    // `ProcessPickerLock`). `initial_query` has already been set to
    // `<processes-prefix><PATTERN>` by the caller by the time this
    // reaches here.
    lock_process_picker: bool,
    // `smarthistory tui --root <DIR>` — overrides the base
    // directory `files_root` (plain `/` mode) and, when
    // `file_picker_kind` is set, `FilePickerLock::base_root`
    // (`--glob-complete[-dir]`'s root-scoping) both resolve relative
    // roots against. Defaults to `current_dir()` when `None`. Unused
    // when `lock_process_picker` is set (no filesystem walk).
    root: Option<std::path::PathBuf>,
) -> Result<Option<(String, i32, bool)>> {
    let mode = Mode::parse(&initial_mode).ok_or_else(|| {
        anyhow::anyhow!(
            "unknown TUI mode {:?}; expected one of SESS, SESSION, DIR, DIRECTORY, GLOBAL",
            initial_mode
        )
    })?;
    let app_cfg = Config::load_tui();
    let bindings = app_cfg.key_bindings().clone();
    let query_prefixes = app_cfg.query_prefixes().clone();
    let notes_database = app_cfg.notes_database().map(|p| p.to_path_buf());
    let notes_dir = app_cfg.notes_dir().map(|p| p.to_path_buf());
    let session = TuiSession::load();
    let duplicate_filter = session.duplicate_filter.unwrap_or(app_cfg.duplicate_filter);
    // Resolve the active color scheme. There is no
    // terminal auto-detection: the scheme defaults to
    // `Dark` and is carried over from the previous TUI
    // invocation via the session file's `colorscheme=`
    // line (written on exit whenever the user toggles it
    // with `Action::ToggleColorScheme`).
    let active_scheme = session
        .scheme
        .as_deref()
        .and_then(crate::tui::theme::ColorScheme::parse)
        .unwrap_or_default();
    // Resolve the initial theme. The precedence order is:
    //
    //   1. The `theme.<scheme>=<slug>` config value
    //      for the active scheme (`theme.light=` when
    //      `active_scheme` is `Light`, `theme.dark=`
    //      when it's `Dark`). Users can set BOTH
    //      `theme.light=` and `theme.dark=` to opt in
    //      explicitly for both schemes.
    //   2. Fallback to the OTHER scheme's
    //      `theme.<other-scheme>=<slug>` value
    //      (so a user who only set `theme.dark=`
    //      gets the same theme regardless of the
    //      active scheme — the existing behaviour).
    //   3. The legacy `theme=<slug>` line in the
    //      session file. The session file's
    //      `theme=` line is unchanged by this
    //      refactor; it's a "last-used theme"
    //      hint that the user can rely on for
    //      quick recovery (e.g. after a config
    //      edit that wipes the per-scheme
    //      values).
    //   4. The default (`SelectedTheme::None`,
    //      i.e. the manual `tuicolor.*`
    //      palette). When all of the above are
    //      unset, the TUI falls back to the
    //      user's hand-crafted palette (or the
    //      built-in defaults if the user hasn't
    //      set any `tuicolor.*` keys).
    //
    // The active scheme is also stored on the
    // `App` so the theme picker can show it as
    // a hint ("you're editing the LIGHT slot;
    // the DARK slot is currently gruvbox-light")
    // and so the status bar can show "scheme:
    // light" / "scheme: dark".
    let cfg = Config::load();
    let initial_theme = cfg
        .theme_for(active_scheme)
        .map(SelectedTheme::from_slug)
        .or_else(|| {
            session
                .theme
                .as_deref()
                .map(SelectedTheme::from_slug)
        })
        .unwrap_or(SelectedTheme::None);
    install_palette(initial_theme);
    // Remember the active scheme for the theme
    // picker and status bar. We also pass the
    // `Config` by reference into `App::new` so
    // the picker can re-resolve the OTHER slot's
    // value (the `theme_dark` value when the user
    // is editing the `theme_light` slot, and
    // vice versa).
    // The effective initial mode is decided by precedence:
    //   1. The `initial_mode` argument (already resolved by `main`
    //      from --mode / env / config).
    //   2. The persisted session file.
    let effective_mode = session
        .mode
        .as_deref()
        .and_then(Mode::parse)
        .unwrap_or(mode);
    // The query is considered "prefilled" only when it was loaded
    // from the persisted session file, not when the user supplied
    // a fresh `--query` argument or `$SMARTHISTORY_TUI_QUERY`.
    //
    // `override_session_query` is set by the new `--prefix <char>`
    // CLI flag — the user explicitly asked to start the TUI in a
    // particular prefix mode this launch, so the persisted
    // `session.query` is NOT restored (the user's intent takes
    // final precedence, exactly as they specified). The CLI flag
    // resolves to `initial_query = "<prefix-char>"` in `main`, so
    // setting `prefilled_query = None` here makes the TUI start
    // with that prefix as the live query — the first frame already
    // shows the chosen view.
    let (prefilled_query, effective_query) = resolve_initial_query(
        &initial_query,
        session.query.as_deref(),
        override_session_query,
    );
    // Honor the persisted exit filter. `None` means "no
    // preference" — fall back to the global default, which is
    // "no filter" (every row shown).
    let initial_exit_filter = session
        .exit_filter
        .as_deref()
        .and_then(ExitFilter::parse)
        .unwrap_or_default();
    // Honor the persisted sort order. Same pattern as
    // the exit filter: `None` in the session file means
    // "no preference" — fall back to the default
    // (`SortOrder::Age`, the historical timestamp-DESC
    // order). A value that doesn't parse is treated the
    // same way so a hand-edited session file can't wedge
    // the TUI on startup.
    let initial_sort_order = session
        .sort_order
        .as_deref()
        .and_then(SortOrder::parse)
        .unwrap_or_default();
    let initial_pane_visibility = session
        .pane_visibility
        .as_deref()
        .and_then(crate::tui::state::PaneVisibility::parse)
        .unwrap_or_default();
    let initial_pane_height = session
        .pane_height
        .as_deref()
        .and_then(crate::tui::state::PaneHeight::parse)
        .unwrap_or_default();
    // Pane-placement precedence: the session file's last in-TUI
    // toggle wins, else the `panes.layout=` config value, else the
    // default (`Bottom`) — same "session overrides the config default"
    // pattern as `duplicatefilter` above.
    let initial_pane_layout = session
        .pane_layout
        .as_deref()
        .and_then(crate::tui::state::PaneLayout::parse)
        .unwrap_or_else(|| app_cfg.pane_layout());
    // Right-column width. Session-only (no config key), like
    // `pane_height`; `None` falls back to `PaneWidth::default()`.
    let initial_pane_width = session
        .pane_width
        .as_deref()
        .and_then(crate::tui::state::PaneWidth::parse)
        .unwrap_or_default();
    let home_list = build_home_list(&app_cfg);
    // The `sessiondirs=...` walk is deliberately NOT computed here
    // (unlike `home_list` above). It used to run unconditionally on
    // every launch — a real filesystem walk plus a `canonicalize()`
    // syscall per subdirectory found — even for the common case of
    // never visiting `#`/`~` mode that session. It's now deferred to
    // the first actual entry into one of those modes; see
    // `session_dirs_roots`/`session_subdirs_walked` below and
    // `crate::tui::mode::directories::ensure_session_subdirs`.
    let session_subdirs = Vec::new();
    let mut app = App::new(
        conn,
        effective_mode,
        effective_query,
        duplicate_filter,
        initial_exit_filter,
        initial_sort_order,
        prefilled_query.is_some(),
        initial_theme,
        active_scheme,
        bindings,
        llm,
        llm_config,
        app_cfg.paperless().cloned(),
        query_prefixes,
        notes_database,
        notes_dir,
        app_cfg.worktree_basedir().map(|p| p.to_path_buf()),
        app_cfg.worktree_default_branch().map(|s| s.to_string()),
        app_cfg.todo_line_option().to_string(),
        app_cfg.jira_fragments().clone(),
        app_cfg.files_ignores().to_vec(),
        app_cfg.smart_open_file_commands().clone(),
        crate::multiplexer::backend_for(app_cfg.multiplexer()),
        initial_pane_visibility,
        initial_pane_height,
        home_list,
        session_subdirs,
    );
    // Restore the persisted match algorithm (`C-f`). `None` (or an
    // unparseable value) means "no preference" — keep the default
    // (`Substring`). Applied here, immediately after `App::new`, so
    // the algorithm is in effect for the very first frame: `App::new`
    // itself already ran one `refresh()` with the default, so
    // recompile the regex and refresh once more when the restored
    // value differs. Mirrors how `duplicate_filter` /
    // `command_menu_recent` are merged in after construction.
    if let Some(restored) = session
        .match_algorithm
        .as_deref()
        .and_then(MatchAlgorithm::parse)
        && restored != app.match_algorithm
    {
        app.match_algorithm = restored;
        app.recompile_regex();
        app.refresh();
    }
    // Seed the pane placement resolved above (session > config >
    // default). `App::new` starts at the default; this is the
    // entry-point override, mirroring `directory_source` etc.
    app.pane_layout = initial_pane_layout;
    app.pane_width = initial_pane_width;
    // Glyph set has to be installed before the first frame, and it is
    // process-wide (a thread-local, like PALETTE) rather than a field
    // on `App`, since every render helper would otherwise need a new
    // parameter for what is one startup choice.
    crate::tui::theme::glyphs::install_glyphs(app_cfg.ascii_glyphs());
    app.segments_min_words = app_cfg.segments_min_words();
    app.tui_highlight_enabled = app_cfg.tui_highlight();
    // `--root <DIR>` overrides the base directory both plain `/`
    // mode and (when locked) the glob-completion picker resolve
    // relative walk roots against. `--glob-complete[-dir]`
    // additionally installs the lock itself — see `FilePickerLock`
    // and the `handle_key` guard clauses gated on `file_picker_lock`.
    if let Some(ref dir) = root {
        app.files_root = dir.clone();
    }
    if let Some(kind) = file_picker_kind {
        app.file_picker_lock = Some(FilePickerLock {
            prefix: app.query_prefixes.files,
            base_root: app.files_root.clone(),
            kind,
        });
        // `files_maybe_autocall`'s debounce timer is normally armed
        // by `files_touch()`, called reactively from the self-insert
        // keystroke hook the moment the user types the `/` prefix
        // themselves. A locked picker session's query arrives
        // PRE-FILLED via `--glob-complete` with zero keystrokes —
        // without this explicit touch, `debounce_started` stays
        // `None` forever (`debounce_elapsed` only returns `true`
        // once a start instant exists), so the walk would never
        // spawn until the user's first incidental keypress. Arm it
        // immediately so the very first idle tick can trigger the
        // walk with no keystroke required.
        app.files_touch();
    }
    if lock_process_picker {
        // No debounce-arming needed here (unlike the files picker
        // above) — `mode::processes::fetch` is a synchronous
        // `sysinfo` snapshot taken directly on every `refresh()`,
        // not a debounced background walk, so results appear on the
        // very first frame with no extra wiring.
        app.process_picker_lock = Some(ProcessPickerLock {
            prefix: app.query_prefixes.processes,
        });
    }
    // Stash the `sessiondirs=...` roots and mark them unwalked (see
    // the `session_subdirs`/`session_dirs_roots`/`session_subdirs_walked`
    // field doc comments) — the actual walk happens lazily on first
    // `#`/`~` mode entry. Empty roots means nothing to walk, so
    // `session_subdirs_walked` starts at "already done" in that case
    // rather than sitting armed for a walk that would just find
    // nothing anyway.
    app.session_dirs_roots = app_cfg.session_dirs().to_vec();
    app.session_subdirs_walked = app.session_dirs_roots.is_empty();
    // than the one we initialized with, honor it.
    if session.duplicate_filter.is_some() && session.duplicate_filter != Some(duplicate_filter) {
        app.duplicate_filter = session.duplicate_filter.unwrap_or(true);
    }
    // Load the persisted per-pane
    // `last_touched` map from the session
    // file. Consumed by
    // `refresh_session_panes_impl` to sort
    // the panes-mode tree on this launch.
    // The map is keyed by `pane_id` and
    // contains Unix epoch seconds. Old
    // entries (panes no longer in the
    // current snapshot) are pruned on
    // save, so the map never grows
    // unboundedly across launches.
    if !session.pane_last_touched.is_empty() {
        app.pane_last_touched = session.pane_last_touched.clone();
    }
    // Load the command palette's persisted most-recently-used action
    // order. Each entry is a config-key string; unrecognized ones
    // (a stale entry from a removed/renamed action, or a hand-edited
    // typo) are silently dropped rather than wedging startup — same
    // "degrade gracefully" policy every other session field uses.
    app.command_menu_recent = session
        .command_menu_recent
        .iter()
        .filter_map(|k| crate::tui::bindings::action_from_config_key(k))
        .collect();
    // Load named sessions from the config file
    // (`session.<id>=...`, `session.<id>.dir=...`).
    app.sessions = app_cfg.sessions();
    app.session_shortcuts = app_cfg.session_shortcuts();
    app.session_shortcut_prefix = app_cfg.panes_shortcut_prefix().to_string();
    if !app.sessions.is_empty() {
        // App::new calls refresh() which populates
        // session_panes BEFORE we set sessions
        // (because App::new initializes it to empty).
        // Clearing forces a re-fetch so the session
        // entries are appended on the next pass.
        app.session_panes.clear();
        app.refresh();
    }
    // Load hosts from the config file
    // (`host.<id>=...`, `host.<id>.host=...`, etc.)
    // merged with `~/.ssh/config` entries.
    app.hosts = app_cfg.hosts();
    app.host_defs = app_cfg.host_defs();
    if !app.hosts.is_empty() {
        // Same one-shot pattern as `sessions`:
        // the `*` view's `session_panes` was
        // populated by `App::new`'s first
        // `refresh()` before we knew about the
        // hosts. Clearing and re-refreshing
        // appends the `# hosts` block.
        app.session_panes.clear();
        app.refresh();
    }

    // `--create-note` opens the
    // two-field note-create
    // dialog on the first
    // frame. This is the
    // CLI counterpart to
    // `Action::CreateNote`:
    // same dialog, same
    // submission path, just
    // pre-populated. We open
    // it AFTER the
    // `App::new` /
    // `session_clear_and_refresh`
    // dance above so the
    // dialog is the topmost
    // overlay on the very
    // first paint (no
    // one-frame flash of
    // the bare list view).
    if open_create_note_on_start {
        match create_note_prefill {
            Some((title, content)) => app.open_note_create_dialog_prefilled(title, content),
            None => app.open_note_create_dialog(),
        }
    }

    // Apply CLI overrides for pane
    // visibility, panes-filter, and
    // pane height. The CLI flags
    // take precedence over the
    // session file and the
    // defaults. The corresponding
    // session fields are also
    // gated on these flags via
    // `cli_overrides` so a one-off
    // `smarthistory tui --pane-height
    // 20` invocation doesn't
    // leak into the next plain
    // launch.
    if let Some(v) = override_pane_visibility
        && let Some(pv) = crate::tui::state::PaneVisibility::parse(v)
    {
        app.pane_visibility = pv;
    }
    if let Some(f) = override_panes_filter
        && let Some(pf) = crate::tui::state::PanesFilter::parse(f)
    {
        app.panes_filter = pf;
    }
    if let Some(h) = override_pane_height
        && let Some(ph) = crate::tui::state::PaneHeight::parse(h)
    {
        app.pane_height = ph;
    }

    // Load the per-mode query history from
    // `<db_dir>/query_history.json` (if it exists). Done
    // AFTER all `App::new` / config-merge / CLI-override
    // steps so the loaded entries are the final state the
    // user will navigate. A missing or corrupt file is a
    // no-op (handled inside `load_mode_history_from_disk`)
    // so a partial write from a previous crash never
    // blocks the TUI from launching.
    app.load_mode_history_from_disk();
    app.load_global_history_from_disk();

    // Buffer the TUI's output. Stderr is unbuffered, so without this
    // every escape sequence and text run of a frame became its own
    // `write()` (~3000 for a full first paint) and the terminal painted
    // the frame piecemeal, which showed up as a flicker right after
    // C-r. Ratatui flushes the backend at the end of every `draw`, so
    // each frame still reaches the terminal promptly, in one go.
    let mut render = std::io::BufWriter::with_capacity(1 << 16, std::io::stderr());
    crossterm::terminal::enable_raw_mode()?;
    // `queue!`, not `execute!`: the alternate-screen switch stays in
    // the buffer and goes out together with the first frame, so the
    // user never sees a blank alternate screen while that frame is
    // being computed.
    crossterm::queue!(
        render,
        crossterm::terminal::EnterAlternateScreen,
        crossterm::cursor::Hide,
        crossterm::event::EnableMouseCapture
    )?;

    let backend = CrosstermBackend::new(render);
    let mut terminal = Terminal::new(backend)?;
    let result = run_loop(&mut terminal, &mut app);

    let _ = crossterm::execute!(
        terminal.backend_mut(),
        crossterm::terminal::LeaveAlternateScreen,
        crossterm::cursor::Show,
        crossterm::event::DisableMouseCapture
    );
    let _ = crossterm::terminal::disable_raw_mode();

    result?;
    // Compute the active mode char BEFORE taking the
    // selection so the immutable borrow of `app.query` /
    // `app.query_prefixes` is released before the
    // `&mut self`-style `app.selection.take()` call.
    // `MODE_NONE` (`'\0'`) means the no-prefix history
    // mode — the only case where we DON'T prepend a space
    // (see `maybe_prefix_selection_with_space`).
    let mode_char = query_mode_char(&app.query, &app.query_prefixes);
    let selection = if app.cancelled {
        None
    } else if let Some(sel) = app.selection.take() {
        let pm = app.pick_mode.unwrap_or(PickMode::Run).exit_code();
        // Mode-aware space prefixing. In history mode
        // (no leading prefix char) the selection is
        // returned unchanged so the command IS recorded
        // in the smarthistory DB (it's a history replay —
        // recording it keeps the frequency stats and
        // `Ctrl-S` next-probable-command suggestions
        // accurate). Every other mode prepends a single
        // space (zsh `HIST_NO_STORE` convention) so the
        // command stays out of both the shell history
        // and the smarthistory DB. See
        // [`maybe_prefix_selection_with_space`] for the
        // full rationale.
        //
        // A locked file- or process-completion picker
        // (`file_picker_lock` / `process_picker_lock`) is the one
        // exception: its result isn't a standalone command line at
        // all — it's a fragment the calling zsh widget splices into
        // the MIDDLE of the buffer, in place of the glob word or the
        // `kill`/`cd` argument (`_smarthistory_globcomplete_accept`,
        // e.g. `LBUFFER="${LBUFFER%"${word}"}${result}"`). Prepending
        // a space here would land as a stray double space at the
        // splice point (`vi ` + ` /path/file.md` = `vi  /path/file.md`),
        // not a meaningful "don't record this" signal — that
        // convention only makes sense for a result printed and used
        // as a whole line.
        let sel = if app.file_picker_lock.is_some() || app.process_picker_lock.is_some() {
            sel
        } else {
            maybe_prefix_selection_with_space(sel, mode_char)
        };
        let run_here = runs_staged_command_itself(
            mode_char,
            &app.query_prefixes,
            pm,
            std::io::IsTerminal::is_terminal(&std::io::stdout()),
        );
        Some((sel, pm, run_here))
    } else {
        None
    };

    // Persist the user's TUI preferences so the next invocation can
    // restore them. The session file lives at
    // ~/.cache/smarthistory/session.
    // Persist the user's TUI preferences so the next
    // invocation can restore them. The session file lives
    // at `~/.cache/smarthistory/session`.
    //
    // Per-field CLI-override policy: a field is
    // persisted ONLY if the user did NOT pass the
    // corresponding CLI flag on this invocation.
    // `CliOverrides` carries the set of flags that were
    // supplied (or implied via env var / config file
    // fallback). When a flag was set, we write `None`
    // for the corresponding field — the previous
    // persisted value is dropped, and the next plain
    // `smarthistory tui` launch falls back to the
    // config-file default rather than inheriting the
    // one-off CLI choice.
    //
    // Concrete example: a herdr keybinding launches
    // `smarthistory tui --prefix '*'`. The TUI starts in
    // panes mode, the user picks a pane, the TUI exits.
    // Without this policy the session file would now
    // contain `query=*` and the user's next plain
    // `Ctrl-R` would also land in panes mode — a
    // confusing regression caused by a one-off keybinding.
    // With the policy the session is saved without a
    // `query=` line, and the next launch lands on the
    // default history view.
    let session = TuiSession {
        // `--mode <SCOPE>` was passed (or implied via
        // `$SMARTHISTORY_TUI_MODE` / `$SMARTHISTORY_MODE`
        // / config-file `initialmode=...`): don't
        // persist the resulting scope. Plain
        // `smarthistory tui` next time falls back to
        // the user's preferred default (config-file
        // `initialmode`, else `SESS`).
        mode: if cli_overrides.mode {
            None
        } else {
            Some(match app.mode {
                Mode::Sess => "SESS".to_string(),
                Mode::Dir => "DIR".to_string(),
                Mode::Global => "GLOBAL".to_string(),
                Mode::Stats => "STATS".to_string(),
            })
        },
        // `--prefix <char>` (or a positional
        // `--query <text>`) was passed: don't persist
        // the resulting query. Plain `smarthistory tui`
        // next time falls back to the default empty
        // query (the user lands on the last-used
        // search field of the default history view).
        query: if cli_overrides.query {
            None
        } else {
            Some(app.query.clone())
        },
        duplicate_filter: Some(app.duplicate_filter),
        // Persist only when the user has changed the filter
        // away from the default — same policy as the other
        // session fields (we only remember what differs from
        // the config-file defaults, so deleting the file resets
        // the user to the same state they'd get on first run).
        exit_filter: if app.exit_filter == ExitFilter::default() {
            None
        } else {
            Some(app.exit_filter.as_str().to_string())
        },
        // Persist only when the user has changed the
        // order away from the default — same policy as
        // the other session fields (we only remember
        // what differs from the defaults, so deleting
        // the file resets the user to the same state
        // they'd get on first run).
        sort_order: if app.sort_order == SortOrder::default() {
            None
        } else {
            Some(app.sort_order.as_str().to_string())
        },
        // Persist only when the user has toggled away from the
        // default (`Substring`) — same persist-only-if-non-default
        // policy as `sort_order` / `exit_filter`. This is what makes
        // the `C-f` algorithm choice stick across TUI invocations.
        match_algorithm: if app.match_algorithm == MatchAlgorithm::default() {
            None
        } else {
            Some(app.match_algorithm.as_str().to_string())
        },
        theme: Some(app.theme.slug().to_string()),
        // Same persist-only-if-non-default
        // policy as `sort_order`
        // and `exit_filter`:
        // only remember the
        // user's choice when
        // it's not the
        // default. Deleting
        // the session file
        // resets the user to
        // `All`.
        directory_source: if app.directory_source == crate::tui::state::DirectorySource::All {
            None
        } else {
            Some(
                match app.directory_source {
                    crate::tui::state::DirectorySource::All => "all",
                    crate::tui::state::DirectorySource::Tmux => "tmux",
                    crate::tui::state::DirectorySource::Config => "config",
                }
                .to_string(),
            )
        },
        // Persist only when the user has changed the pane
        // visibility away from the default (`Both`). Same
        // policy as the other session fields.
        //
        // Exception: if the user passed `--pane <LAYOUT>`
        // on the CLI, the value the TUI ran with came
        // from the command line, not from the user's
        // interactive choice. Don't persist it (so the
        // next plain `smarthistory tui` launch falls
        // back to the previously-persisted layout, or
        // the default `both` if none was set).
        pane_visibility: if cli_overrides.pane_visibility
            || app.pane_visibility == crate::tui::state::PaneVisibility::Both
        {
            None
        } else {
            Some(app.pane_visibility.as_str().to_string())
        },
        pane_height: if cli_overrides.pane_height
            || app.pane_height == crate::tui::state::PaneHeight::default()
        {
            // CLI override (e.g. `--pane-height 14`) OR
            // the value is the default. Both cases write
            // `None` so the session file either doesn't
            // mention pane height (default is implicit) or
            // doesn't carry the user's one-off CLI choice
            // into the next launch.
            None
        } else {
            Some(app.pane_height.as_str())
        },
        // Persist only when the user has toggled away from the
        // default (`Bottom`) — same persist-only-if-non-default
        // policy as `pane_visibility` above. This is what makes the
        // `Action::TogglePaneLayout` choice stick across launches.
        pane_layout: if app.pane_layout == crate::tui::state::PaneLayout::default() {
            None
        } else {
            Some(app.pane_layout.as_str().to_string())
        },
        // Persist only when the right-column width differs from the
        // default — same persist-only-if-non-default policy as
        // `pane_height`. Session-only (no config/CLI key).
        pane_width: if app.pane_width == crate::tui::state::PaneWidth::default() {
            None
        } else {
            Some(app.pane_width.as_str())
        },
        // Persist only when the user has toggled away
        // from the default (`Dark`) — same
        // persist-only-if-non-default policy as
        // `sort_order` / `exit_filter` /
        // `directory_source`. This is what makes
        // `Action::ToggleColorScheme` stick across TUI
        // invocations instead of resetting to `Dark`
        // on every launch.
        scheme: if app.detected_scheme == crate::tui::theme::ColorScheme::default() {
            None
        } else {
            Some(app.detected_scheme.label().to_string())
        },
        // Per-pane `last_touched` map. Persist when
        // non-empty: an empty map is the
        // "user hasn't focused any pane yet"
        // state, and serialising it as a no-op
        // line would just bloat the session
        // file. `save_to` handles the actual
        // per-pane line emission; here we just
        // hand the map over. The map is pruned
        // to the current snapshot in `save_to`
        // so deleted panes don't accumulate
        // forever.
        pane_last_touched: app.pane_last_touched.clone(),
        // Always persisted (no "only if non-default" gate — an empty
        // history is already the implicit default, same as an empty
        // `pane_last_touched` map).
        command_menu_recent: app
            .command_menu_recent
            .iter()
            .map(|a| a.config_key().to_string())
            .collect(),
    };
    session.save();

    // Persist the per-mode query history to
    // `<db_dir>/query_history.json`. Done AFTER
    // `session.save()` so a write failure on one doesn't
    // block the other. Only the history vectors are
    // persisted — drafts and recall positions are
    // session-local and reset on the next launch.
    app.persist_mode_history_to_disk();
    app.persist_global_history_to_disk();

    Ok(selection)
}

/// Text lines a full-screen bordered overlay shows on a terminal of
/// `height` rows.
fn overlay_page_size(height: u16) -> usize {
    height.saturating_sub(2).max(1) as usize
}

/// Timeout for asking whether more input is already waiting. Not zero:
/// crossterm's `use-dev-tty` reader then answers "no" without looking.
const QUEUED_INPUT_POLL: Duration = Duration::from_micros(100);

/// Decides when `run_loop` repaints. The loop itself runs every 100 ms
/// (and after every key) because it also drives debounces and collects
/// background results, but most passes have nothing new to show.
struct FramePacer {
    /// Something happened since the last frame.
    changed: bool,
    last_input: std::time::Instant,
    /// `None` until the first frame.
    last_frame: Option<std::time::Instant>,
}

impl FramePacer {
    /// While keys are queued (a paste, a held key), paint at most this
    /// often instead of once per key.
    const QUEUED_INPUT_INTERVAL: Duration = Duration::from_millis(50);
    /// Keep painting every pass for this long after the last input. It
    /// covers the search debounces (at most `LLM_DEBOUNCE`), which
    /// change state without any background request to notice.
    const ACTIVE_PERIOD: Duration = Duration::from_secs(2);
    /// Repaint interval when nothing is known to have changed: relative
    /// times move on, and previewed files change on disk.
    const IDLE_INTERVAL: Duration = Duration::from_secs(1);

    fn new(now: std::time::Instant) -> Self {
        Self { changed: true, last_input: now, last_frame: None }
    }

    fn input(&mut self, now: std::time::Instant) {
        self.changed = true;
        self.last_input = now;
    }

    fn drawn(&mut self, now: std::time::Instant) {
        self.changed = false;
        self.last_frame = Some(now);
    }

    fn should_draw(&self, now: std::time::Instant, input_waiting: bool, background: bool) -> bool {
        let Some(last_frame) = self.last_frame else {
            return true;
        };
        let since_frame = now.saturating_duration_since(last_frame);
        if input_waiting {
            return since_frame >= Self::QUEUED_INPUT_INTERVAL;
        }
        self.changed
            || background
            || now.saturating_duration_since(self.last_input) < Self::ACTIVE_PERIOD
            || since_frame >= Self::IDLE_INTERVAL
    }
}

fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<std::io::BufWriter<std::io::Stderr>>>,
    app: &mut App,
) -> Result<()> {
    let mut pacer = FramePacer::new(std::time::Instant::now());
    loop {
        let input_waiting = match crossterm::event::poll(QUEUED_INPUT_POLL) {
            Ok(waiting) => waiting,
            Err(e) => {
                app.set_status_message(format!("input poll error: {e}"));
                pacer.changed = true;
                false
            }
        };
        // Taken before the results below are applied: work that is
        // pending now may finish in this pass and change the screen.
        let background = app.background_work_pending();
        let draw = pacer.should_draw(std::time::Instant::now(), input_waiting, background);
        if draw || !input_waiting {
            app.run_deferred_search();
        }
        // Tags mode loads source context lazily. Make sure
        // the row under the cursor has its preview before
        // each draw so the details/output pane never stays
        // empty just because selection changed through a
        // path we didn't instrument explicitly.
        // Done for skipped frames too: the next key may act on it.
        let context_start = std::time::Instant::now();
        if !app.search_deferred {
            crate::tui::mode::ensure_selected_context(app);
        }
        let context_elapsed = context_start.elapsed();
        let draw_start = std::time::Instant::now();
        if draw {
            // Synchronized update (DEC mode 2026): terminals that support
            // it hold the screen until the end marker, so a frame is shown
            // whole rather than torn mid-paint. Others ignore the markers.
            let _ = crossterm::queue!(terminal.backend_mut(), crossterm::terminal::BeginSynchronizedUpdate);
            let drawn = terminal.draw(|f| render::ui(f, app)).map(|_| ());
            let _ = crossterm::execute!(terminal.backend_mut(), crossterm::terminal::EndSynchronizedUpdate);
            if let Err(e) = drawn {
                return Err(anyhow::anyhow!("terminal draw failed: {}", e));
            }
            pacer.drawn(std::time::Instant::now());
        }
        pacer.changed |= background;
        let draw_elapsed = draw_start.elapsed();
        if context_elapsed.as_millis() >= PERF_LOG_THRESHOLD_MS
            || draw_elapsed.as_millis() >= PERF_LOG_THRESHOLD_MS
        {
            perf_debug_log(&format!(
                "frame: ensure_selected_context={}ms draw={}ms mode={:?} query_len={}",
                context_elapsed.as_millis(),
                draw_elapsed.as_millis(),
                app.mode,
                app.query.chars().count(),
            ));
        }

        // Check for LLM result from background thread.
        if let Some(request) = app.llm_request.as_ref()
            && let Ok(result) = request.receiver.try_recv()
        {
            // Take ownership of the request before processing.
            if let Some(request) = app.llm_request.take() {
                app.process_llm_result(request, result);
            }
        }

        // Check for JIRA result from background thread
        // (mirrors the LLM poll above).
        if let Some(request) = app.jira_request.as_ref()
            && let Ok(result) = request.receiver.try_recv()
            && let Some(request) = app.jira_request.take()
        {
            app.process_jira_result(request, result);
        }

        // Check for files-mode walk chunks streamed from the
        // background thread pool (mirrors the JIRA search poll
        // above, but the walk sends MANY small per-directory chunks
        // instead of one final result — see `crate::files::spawn_walk`
        // — so the list fills in as the walk progresses instead of
        // staying empty until the whole tree is done). Drain
        // everything currently buffered so a burst of chunks in one
        // tick doesn't trickle in one-per-frame; a `Disconnected`
        // receiver means every worker thread has exited, i.e. the
        // walk is fully complete.
        if app.files_state.request.is_some() {
            let mut chunks = Vec::new();
            let mut done = false;
            if let Some(request) = app.files_state.request.as_ref() {
                loop {
                    match request.receiver.try_recv() {
                        Ok(chunk) => chunks.push(chunk),
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            done = true;
                            break;
                        }
                    }
                }
            }
            if !chunks.is_empty() || done {
                app.apply_files_walk_update(chunks, done);
            }
        }

        // Check for paperless-mode search result from
        // background thread. Mirrors the files-mode poll above.
        if let Some(request) = app.paperless_state.request.as_ref()
            && let Ok(result) = request.receiver.try_recv()
            && let Some(request) = app.paperless_state.request.take() {
                app.process_paperless_result(request, result);
            }

        // Check for browser-mode read result from
        // background thread. Mirrors the files-mode poll above.
        if let Some(request) = app.browser_state.request.as_ref()
            && let Ok(result) = request.receiver.try_recv()
            && let Some(request) = app.browser_state.request.take() {
                app.process_browser_result(request, result);
            }

        // Check for ag-mode search result
        // from background thread. Mirrors the
        // files-mode poll above.
        if let Some(request) = app.ag_state.request.as_ref()
            && let Ok(result) = request.receiver.try_recv()
            && let Some(request) = app.ag_state.request.take() {
                app.process_ag_result(request, result);
            }

        // Check for segments-mode search result
        // from background thread. Mirrors the
        // ag-mode poll above.
        if let Some(request) = app.segments_state.request.as_ref()
            && let Ok(result) = request.receiver.try_recv()
            && let Some(request) = app.segments_state.request.take() {
                app.process_segments_result(request, result);
            }

        // Check for similar-mode search result from background
        // thread. Mirrors the segments-mode poll above.
        if let Some(request) = app.similar_state.request.as_ref()
            && let Ok(result) = request.receiver.try_recv()
            && let Some(request) = app.similar_state.request.take() {
                app.process_similar_result(request, result);
            }

        // Check for JIRA comments-fetch result
        // from background thread (mirrors the
        // search poll above). When the
        // comments arrive, build the overlay
        // text and open the show-output view
        // on the same row the user pressed
        // Ctrl+L on.
        if let Some(request) = app.jira_comments_request.as_ref()
            && let Ok(result) = request.receiver.try_recv()
        {
            // The row that initiated the
            // fetch is keyed by `request.key`.
            // We need to clone the row's data
            // (command, mode, output) because
            // `process_jira_comments_result`
            // takes `&mut self`. Same pattern
            // as the search-result path: the
            // row is in `jira_rows` and we
            // can find it by key.
            let key = request.key.clone();
            if let Some(request) = app.jira_comments_request.take() {
                let row = app.jira_rows.iter().find(|r| r.command == key).cloned();
                if let Some(row) = row {
                    app.process_jira_comments_result(request, row, result);
                } else {
                    // The row was selected when
                    // the user pressed Ctrl+L
                    // but it's no longer in
                    // `jira_rows`. Discard
                    // the result and surface
                    // a status message so
                    // the user knows the
                    // overlay didn't open.
                    app.jira_comments_in_flight = false;
                    app.set_status_message("JIRA row no longer available for comments".to_string());
                }
            }
        }

        // Check for JIRA add-comment
        // POST result from background
        // thread (mirrors the comments
        // poll above). When the POST
        // returns, either clear the
        // buffer (success) or surface
        // an error message (failure).
        if let Some(request) = app.jira_add_comment_request.as_ref()
            && let Ok(result) = request.receiver.try_recv()
        {
            // The key and body are on
            // the request struct (we
            // need them for status
            // messages that reference
            // the issue). Clone the
            // data we need before
            // moving the request
            // out of `app`.
            let key = request.key.clone();
            if let Some(request) = app.jira_add_comment_request.take() {
                app.process_jira_add_comment_result(request, key, result);
            }
        }

        // Check for a "create JIRA issue" submit result. Mirrors the
        // add-comment poll above.
        if let Some(request) = app.create_jira_issue_request.as_ref()
            && let Ok(result) = request.receiver.try_recv()
            && let Some(request) = app.create_jira_issue_request.take()
        {
            app.process_create_jira_issue_result(request, result);
        }

        // Check for the "create JIRA issue" dialog's source-issue
        // prefill fetch result. The key is on the DIALOG (not the
        // request struct — nothing about the fetch itself needs to
        // remember it beyond matching results back to the right
        // dialog), so it's read from there before the request is
        // taken.
        if let Some(request) = app.jira_prefill_fetch_request.as_ref()
            && let Ok(result) = request.receiver.try_recv()
        {
            let source_key = app
                .create_jira_issue_dialog
                .as_ref()
                .and_then(|d| d.source_key.clone());
            if let Some(request) = app.jira_prefill_fetch_request.take()
                && let Some(source_key) = source_key
            {
                app.process_jira_prefill_fetch_result(request, source_key, result);
            }
        }

        // Check for "create JIRA template from issue"'s fetch result.
        // The template name is on `App` (`pending_jira_template_name`,
        // not the request struct or a still-open dialog — the prompt
        // that carried it is already closed by the time this fetch
        // resolves), same "read before taking the request" shape as
        // the prefill-fetch block above.
        if let Some(request) = app.jira_template_fetch_request.as_ref()
            && let Ok(result) = request.receiver.try_recv()
        {
            let name = app.pending_jira_template_name.take();
            if let Some(request) = app.jira_template_fetch_request.take()
                && let Some(name) = name
            {
                app.process_jira_template_fetch_result(request, name, result);
            }
        }

        // Drain the background pane-cmdline lookup
        // (only in the herdr backend). Each ready
        // `(pane_id, cmdline)` pair patches the
        // matching pane row's `command` field in
        // place and triggers a merged-rows
        // rebuild so the next draw reflects
        // the cmdline (e.g. `nvim config.toml`,
        // `ssh har@host`) instead of just the
        // agent name.
        //
        // The poll is unconditional (not gated on
        // `is_panes_query`) so a lookup that was
        // in flight when the user left `*` mode
        // is still drained — the stale-result
        // guard in `process_pane_cmdlines` drops
        // anything that doesn't match the
        // current snapshot.
        app.process_pane_cmdlines();
        app.process_live_panes();
        app.process_pane_previews();
        app.process_worktree_listing();
        if app.process_source_job() {
            return Ok(());
        }

        // Drain the background host-reachability
        // monitor and (re-)spawn it if the
        // configured host list has changed. Also
        // unconditional — the monitor keeps
        // pinging (and `render_row` keeps showing
        // the last-known red/green status) even
        // while the user isn't looking at `*`
        // mode, so the indicator is already
        // up to date the moment they switch to it.
        pacer.changed |= app.process_host_reachability();

        // Drive the various debounce timers (LLM / JIRA / files / ag
        // auto-calls) on the no-input path.
        // crossterm 0.29 can return `Err` from `event::poll` / `event::read`
        // for sequences it doesn't recognise — notably the malformed
        // Shift+Return encoding `ESC[27;5;13~` some terminals emit
        // (first param `27` isn't in crossterm's legacy `~`-terminated
        // special-key table, so the parser raises
        // `could_not_parse_event_error`). `?` would propagate that out
        // and the TUI would exit; instead we surface a status message
        // so the user can see their key wasn't decodable and rebind via
        // `key.<action>=<spec>` in the config file.
        let poll_result = crossterm::event::poll(Duration::from_millis(100));
        match poll_result {
            Ok(false) => {
                // No input ready. Still a chance to drive the
                // LLM auto-call debounce: if the user is in LLM
                // mode and has paused typing for at least
                // `LLM_DEBOUNCE`, this is when the suggestion
                // gets generated. We deliberately do this on the
                // "no event" path (rather than only after a
                // keypress) so the debounce works even if the
                // user just stares at the screen after typing
                // their last character — the worst case is that
                // we wait one extra 100ms tick before firing.
                app.llm_maybe_autocall();
                // Same debounce drive for JIRA search-as-you-
                // type: fires the JQL query after
                // `JIRA_DEBOUNCE` of quiet typing in `-` mode.
                app.jira_maybe_autocall();
                // Same debounce drive for files-mode
                // walks: spawns the background
                // directory walk after
                // `FILES_DEBOUNCE` of quiet typing
                // in `/` mode. Without this the
                // walk would never fire (no other
                // edit path arms the debounce).
                app.files_maybe_autocall();
                // Same debounce drive for ag-mode
                // searches: spawns the background
                // ag search after `AG_DEBOUNCE` of
                // quiet typing in `,` mode.
                app.ag_maybe_autocall();
                // Same debounce drive for segments-mode
                // searches: spawns the background
                // search after `SEGMENTS_DEBOUNCE` of
                // quiet typing in `:` mode.
                app.segments_maybe_autocall();
                // Same debounce drive for similar-mode
                // searches: spawns the background embed +
                // search after `SIMILAR_DEBOUNCE` of quiet
                // typing in `"` mode.
                app.similar_maybe_autocall();
                // Same debounce drive for paperless-mode
                // searches: spawns the background REST
                // search after `PAPERLESS_DEBOUNCE` of quiet
                // typing in `<` mode.
                app.paperless_maybe_autocall();
                // Same debounce drive for browser-mode reads:
                // spawns the background bookmarks/history read
                // after `BROWSER_DEBOUNCE` of quiet typing in `^`
                // mode.
                app.browser_maybe_autocall();
                continue;
            }
            Ok(true) => {}
            Err(e) => {
                app.set_status_message(format!("input poll error: {e}"));
                pacer.changed = true;
                continue;
            }
        }
        // Whatever it is, it may change the screen (a resize does too).
        pacer.input(std::time::Instant::now());
        let event = match event::read() {
            Ok(ev) => ev,
            Err(e) => {
                app.set_status_message(format!(
                    "unrecognised key sequence (crossterm parse error: {e}); rebind via key.<action>=<spec> in config"
                ));
                continue;
            }
        };
        // Anything but more query text acts on the rows, so they have to
        // match the query first.
        let text_key = matches!(&event, Event::Key(k) if is_query_text_key(app, k));
        if !text_key {
            app.run_deferred_search();
        }
        let key = match event {
            Event::Key(k) => k,
            Event::Mouse(mouse) => {
                app.handle_mouse_event(mouse);
                continue;
            }
            _ => continue,
        };

        // If an LLM request is in flight, check if this is a
        // cancel key. If so, cancel the request without leaving
        // the TUI.
        if app.llm_request.is_some()
            && let Some(action) = action_for_key(&app.bindings, &key, crate::tui::mode::active_mode(app))
            && matches!(action, Action::Cancel)
            && app.cancel_llm_request()
        {
            continue;
        }

        // Same cancel handling for an in-flight JIRA search.
        if app.jira_request.is_some()
            && let Some(action) = action_for_key(&app.bindings, &key, crate::tui::mode::active_mode(app))
            && matches!(action, Action::Cancel)
        {
            if let Some(request) = app.jira_request.take() {
                request.cancelled.store(true, Ordering::Relaxed);
            }
            app.jira_in_flight = false;
            app.set_status_message("JIRA search cancelled".to_string());
            continue;
        }

        // Same cancel handling for an in-flight
        // JIRA comments fetch. The `Cancel`
        // action (default `Esc`) sets the
        // cancelled flag on the worker thread
        // (which checks the flag just before
        // sending the result, so a fetch that
        // completes between the user's Esc and
        // the flag check is dropped, not
        // delivered).
        if app.jira_comments_request.is_some()
            && let Some(action) = action_for_key(&app.bindings, &key, crate::tui::mode::active_mode(app))
            && matches!(action, Action::Cancel)
        {
            if let Some(request) = app.jira_comments_request.take() {
                request.cancelled.store(true, Ordering::Relaxed);
            }
            app.jira_comments_in_flight = false;
            app.set_status_message("JIRA comments cancelled".to_string());
            continue;
        }

        // Same cancel handling for an in-flight
        // JIRA add-comment POST. The POST
        // is in flight because the user saved
        // the comment buffer on a JIRA row;
        // pressing `Esc` while it's pending
        // sets the cancelled flag on the
        // worker thread and surfaces a status
        // message. The buffer is preserved
        // so the user can
        // decide whether to retry (another
        // `Enter`) or cancel
        // out of the buffer entirely
        // (another `Esc`, which triggers
        // `cancel_comment_edit` next).
        if app.jira_add_comment_request.is_some()
            && let Some(action) = action_for_key(&app.bindings, &key, crate::tui::mode::active_mode(app))
            && matches!(action, Action::Cancel)
        {
            if let Some(request) = app.jira_add_comment_request.take() {
                request.cancelled.store(true, Ordering::Relaxed);
            }
            app.jira_add_comment_in_flight = false;
            app.set_status_message("JIRA add-comment cancelled".to_string());
            continue;
        }

        // Same cancel handling for an in-flight "create JIRA issue"
        // submit.
        if app.create_jira_issue_request.is_some()
            && let Some(action) = action_for_key(&app.bindings, &key, crate::tui::mode::active_mode(app))
            && matches!(action, Action::Cancel)
        {
            if let Some(request) = app.create_jira_issue_request.take() {
                request.cancelled.store(true, Ordering::Relaxed);
            }
            app.create_jira_issue_in_flight = false;
            app.set_status_message("JIRA create-issue cancelled".to_string());
            continue;
        }

        // Same cancel handling for an in-flight "create JIRA issue"
        // dialog's source-issue prefill fetch. Cancelling this alone
        // (Esc while the dialog itself is still open, before it's
        // resolved) doesn't close the dialog — closing the dialog is
        // `close_create_jira_issue_dialog`'s job, reached via
        // `handle_create_jira_issue_dialog_key`'s own `Esc` arm,
        // which cancels this same request itself; this block only
        // matters when a NON-dialog overlay's `Esc` handling
        // happened to run first and this request is still somehow
        // live (defensive, matches the belt-and-suspenders style of
        // the other cancel blocks here).
        if app.jira_prefill_fetch_request.is_some()
            && let Some(action) = action_for_key(&app.bindings, &key, crate::tui::mode::active_mode(app))
            && matches!(action, Action::Cancel)
        {
            if let Some(request) = app.jira_prefill_fetch_request.take() {
                request.cancelled.store(true, Ordering::Relaxed);
            }
            app.jira_prefill_fetch_in_flight = false;
            continue;
        }

        // Same cancel handling for an in-flight "create JIRA template
        // from issue" fetch. Unlike the prefill fetch, there's no
        // still-open dialog to route Esc through once the name prompt
        // has been answered and closed — this is the only cancel path
        // for the window between submitting the prompt and the fetch
        // resolving.
        if app.jira_template_fetch_request.is_some()
            && let Some(action) = action_for_key(&app.bindings, &key, crate::tui::mode::active_mode(app))
            && matches!(action, Action::Cancel)
        {
            if let Some(request) = app.jira_template_fetch_request.take() {
                request.cancelled.store(true, Ordering::Relaxed);
            }
            app.jira_template_fetch_in_flight = false;
            app.pending_jira_template_name = None;
            app.set_status_message("Create-template cancelled".to_string());
            continue;
        }

        // Any OTHER key while that same fetch is in flight: the
        // `TemplateNamePrompt` overlay that used to own the keymap is
        // already closed by this point (`start_jira_template_fetch`
        // clears it before spawning the background thread), and there's
        // no replacement modal to route input through — so without this
        // guard, a stray keypress (most importantly Enter/`Run`) falls
        // through all the way to the normal dispatch below and
        // stages-and-exits on the currently selected JIRA row before the
        // background fetch — and the template file write it triggers —
        // gets a chance to finish. That's the reported "opens the
        // previous ticket instead of writing the template" bug: the
        // process exits before `process_jira_template_fetch_result` ever
        // runs, so the template is never written. `Action::Cancel` is
        // still handled above this block, same "check the specific case
        // first" ordering every other in-flight guard here uses.
        if app.jira_template_fetch_request.is_some() {
            continue;
        }

        // Same cancel handling for an in-flight
        // ag search. Pressing Esc sets the
        // cancelled flag on the worker thread.
        if app.ag_state.request.is_some()
            && let Some(action) = action_for_key(&app.bindings, &key, crate::tui::mode::active_mode(app))
            && matches!(action, Action::Cancel)
        {
            if let Some(request) = app.ag_state.request.take() {
                request.cancelled.store(true, Ordering::Relaxed);
            }
            app.ag_state.in_flight = false;
            app.set_status_message("search cancelled".to_string());
            continue;
        }

        // Same cancel handling for an in-flight
        // segments search.
        if app.segments_state.request.is_some()
            && let Some(action) = action_for_key(&app.bindings, &key, crate::tui::mode::active_mode(app))
            && matches!(action, Action::Cancel)
        {
            if let Some(request) = app.segments_state.request.take() {
                request.cancelled.store(true, Ordering::Relaxed);
            }
            app.segments_state.in_flight = false;
            app.set_status_message("segments search cancelled".to_string());
            continue;
        }

        // Same cancel handling for an in-flight similar-phrase
        // search (the embed call is the slow part, and unlike a
        // plain SQL query it can genuinely take a few seconds).
        if app.similar_state.request.is_some()
            && let Some(action) = action_for_key(&app.bindings, &key, crate::tui::mode::active_mode(app))
            && matches!(action, Action::Cancel)
        {
            if let Some(request) = app.similar_state.request.take() {
                request.cancelled.store(true, Ordering::Relaxed);
            }
            app.similar_state.in_flight = false;
            app.set_status_message("similar search cancelled".to_string());
            continue;
        }

        // Lines the full-screen overlays below show: the terminal's
        // current height (it can be resized) minus the two borders.
        let page_size = terminal
            .size()
            .map(|s| overlay_page_size(s.height))
            .unwrap_or(20);

        if app.is_output_viewing() {
            handle_output_view_key(app, key, page_size);
            // If the overlay was closed AND a selection has been
            // staged (e.g. by pressing ^E to open the captured
            // output in an external editor), exit the TUI so the
            // parent shell can run the staged command.
            if !app.is_output_viewing() && app.selection.is_some() {
                return Ok(());
            }
            continue;
        }

        if app.is_describe_viewing() {
            handle_describe_view_key(app, key, page_size);
            // The describe overlay never stages a
            // selection — it just shows the LLM's
            // response and lets the user scroll / close.
            // We don't auto-exit on close.
            continue;
        }

        if app.is_question_viewing() {
            // The question overlay shows the LLM's
            // answer to a general question. It never
            // stages a selection — the user just reads
            // the answer and closes the overlay.
            crate::tui::mode::question::handle_question_view_key(app, key, page_size);
            continue;
        }

        if app.is_correct_viewing() {
            // The correct overlay is modal:
            // `Enter` accepts (stages the
            // corrected command and exits the
            // TUI), `Esc` cancels (closes the
            // overlay, returns to the list
            // without staging anything). The
            // dispatcher's `true` return on
            // accept is what actually triggers
            // the TUI exit.
            if handle_correct_view_key(app, key) {
                return Ok(());
            }
            continue;
        }

        let key_start = std::time::Instant::now();
        app.more_input_queued =
            text_key && crossterm::event::poll(QUEUED_INPUT_POLL).unwrap_or(false);
        let terminate = handle_key(app, key);
        app.more_input_queued = false;
        let key_elapsed = key_start.elapsed();
        if key_elapsed.as_millis() >= PERF_LOG_THRESHOLD_MS {
            perf_debug_log(&format!(
                "handle_key: {}ms mode={:?} query_len={}",
                key_elapsed.as_millis(),
                app.mode,
                app.query.chars().count(),
            ));
        }
        if terminate {
            return Ok(());
        }
    }
}

/// Shared key-handling for a locked completion picker session
/// (`file_picker_lock` / `process_picker_lock` — see `handle_key`'s
/// two call sites). Both picker kinds intercept the same three
/// things ahead of normal dispatch: a hardcoded `Ctrl-A`
/// "select all visible" shortcut (or, per `ctrl_a_swallow_message`,
/// a swallow-with-status-message instead — used by the directory
/// picker, where multi-selecting doesn't mean anything), Enter/
/// Left/Right confirming the selection via `confirm_selection`
/// (insert-only, never "run"), and `PickPrefix`/`SmartOpen` being
/// swallowed since a locked session may never switch modes. Any
/// other action dispatches normally, then the query is clamped
/// back to the bare `prefix` if it fell victim to Backspace/
/// ClearQuery/etc., so the locked prefix character can never be
/// deleted.
///
/// Returns `Some(terminate)` if the key was handled by the picker
/// (the caller should return `terminate` from `handle_key`
/// immediately), or `None` if the key didn't resolve to a bound
/// action at all (the caller should fall through to whatever
/// follows the picker check).
fn handle_picker_lock_key(
    app: &mut App,
    key: KeyEvent,
    prefix: char,
    ctrl_a_swallow_message: Option<&'static str>,
    confirm_selection: impl FnOnce(&mut App),
) -> Option<bool> {
    if key.code == KeyCode::Char('a') && key.modifiers.contains(KeyModifiers::CONTROL) {
        if let Some(message) = ctrl_a_swallow_message {
            app.set_status_message(message.to_string());
        } else {
            app.picker_select_all();
        }
        return Some(false);
    }
    // `Ctrl-N` / `Ctrl-P` move through the candidates, as in every other
    // completion list, instead of recalling earlier queries.
    let action = match action_for_key(&app.bindings, &key, crate::tui::mode::active_mode(app))? {
        Action::NextHistory => Action::Down,
        Action::PreviousHistory => Action::Up,
        action => action,
    };
    match action {
        Action::Run | Action::EditStart | Action::EditEnd => {
            confirm_selection(app);
            return Some(app.selection.is_some());
        }
        Action::PickPrefix | Action::SmartOpen => {
            app.set_status_message("Not available in the completion picker".to_string());
            return Some(false);
        }
        _ => {}
    }
    let terminate = dispatch_action(app, action);
    // A plain keystroke can't cause this: `push_char` always
    // inserts at the END of the query in every non-LLM mode, never
    // before position 0. This only clamps Backspace / DeleteWordBackward
    // / ClearQuery (or any other query-mutating action) back to the
    // bare prefix instead of silently falling through to History mode.
    if !app.query.starts_with(prefix) {
        app.query = prefix.to_string();
        app.query_cursor = 1;
        app.refresh();
    }
    Some(terminate)
}

/// Whether `key` is an ordinary character with no action bound to it,
/// which `handle_key` adds to the query when no overlay is open.
fn is_query_text_key(app: &App, key: &KeyEvent) -> bool {
    matches!(key.code, KeyCode::Char(_))
        && !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        && action_for_key(&app.bindings, key, crate::tui::mode::active_mode(app)).is_none()
}

/// Returns `true` if the app should exit (selection made or cancelled).
/// The captured-output overlay is handled directly in the run loop
/// so that it can launch an external editor.
fn handle_key(app: &mut App, key: KeyEvent) -> bool {
    // The status message is ticked
    // here (vs. in the run loop
    // above) so it disappears as
    // soon as the user interacts
    // again — the "X" key for
    // delete, for example, clears
    // it and disappears as soon as
    // they interact again.
    app.tick_status_message();

    // The command palette sits above the help overlay so it can
    // dispatch actions (including open-help) without the overlay
    // intercepting keys.
    if app.is_command_menu_open() {
        return handle_command_menu_key(app, key);
    }

    // The prefix-syntax help overlay (`F3`) can be opened FROM the
    // prefix picker (to show the highlighted row's query syntax
    // without switching mode), so it must take priority over the
    // picker's own key routing below — otherwise its Esc/scroll keys
    // would be swallowed by the picker's char-filter instead of
    // closing the help view and returning to the still-open picker.
    if app.is_prefix_help_viewing() {
        return handle_prefix_help_view_key(app, key);
    }

    // The prefix picker is a
    // sibling to the command
    // palette: it also sits
    // above the help overlay so
    // the user can dismiss it
    // with their `Cancel`
    // binding without
    // accidentally scrolling
    // the help text underneath.
    if app.is_prefix_picker_open() {
        return handle_prefix_picker_key(app, key);
    }

    // The CodeGraph relations picker is a sibling overlay: it
    // also sits above the help overlay so the user can dismiss
    // it with `Cancel` without scrolling the help text underneath.
    if app.is_codegraph_relations_picker_open() {
        return crate::tui::mode::codegraph::handle_codegraph_relations_picker_key(app, key);
    }

    // The completion menu is a
    // sibling of the command
    // palette and prefix picker:
    // it also sits above the help
    // overlay so the user can
    // dismiss it with their
    // `Cancel` binding without
    // accidentally scrolling the
    // help text underneath. The
    // menu is shown when the user
    // presses `Tab` and the
    // completion is ambiguous
    // (multiple matches). The
    // user can navigate the
    // candidates and pick one
    // with `Enter`, or dismiss
    // with `Esc` / `Cancel` to
    // keep typing.
    if app.is_completion_menu_open() {
        return handle_completion_menu_key(app, key);
    }

    // The theme picker also takes precedence over the help
    // overlay so it can receive the same arrow / Ctrl-N / Ctrl-P
    // keys that the cycling actions use.
    if app.is_theme_picker_open() {
        return handle_theme_picker_key(app, key);
    }

    // The key-bindings editor is a sibling of the theme picker: also
    // takes precedence over the help overlay for the same reason (its
    // own capture/conflict sub-states need arrow keys and printable
    // characters routed to it, not treated as a query edit).
    if app.is_key_bindings_editor_open() {
        return handle_key_bindings_editor_key(app, key);
    }

    // When the help overlay is open, route all input to its handler
    // (Esc / q / Enter / Ctrl-C close it, arrows scroll).
    if app.is_help_viewing() {
        return handle_help_view_key(app, key);
    }

    // When prompting whether to save a zoxide-mode directory as a
    // `session.<id>` entry, only allow 'y'/'n'/Enter or Esc/Ctrl+C —
    // same "modal overlay takes over the keymap" precedence as
    // `confirm_delete` right below.
    if app.zoxide_save_prompt.is_some() {
        return handle_zoxide_save_prompt_key(app, key);
    }

    // Same modal-overlay precedence as the zoxide save prompt above:
    // while asking "started how many minutes ago?", only digit
    // entry/editing and Enter/Esc/Ctrl+C are meaningful.
    if app.project_since_prompt.is_some() {
        return handle_project_since_prompt_key(app, key);
    }

    // Same modal-overlay precedence: while asking "Template name?", only
    // text entry/editing and Enter/Esc/Ctrl+C are meaningful.
    if app.template_name_prompt.is_some() {
        return handle_template_name_prompt_key(app, key);
    }

    // Same modal-overlay precedence: the "create a new worktree"
    // dialog also takes over the keymap while open — list
    // navigation, filter text entry, and Enter/Esc/Ctrl+C.
    if app.worktree_create_flow.is_some() {
        return handle_worktree_create_flow_key(app, key);
    }

    if app.source_picker.is_some() {
        return handle_source_picker_key(app, key);
    }

    // When prompting for deletion, only allow 'y' or 'n' or Esc/Ctrl+C.
    if let Some(ref mode) = app.confirm_delete {
        return handle_confirm_delete_key(app, key, mode.clone());
    }

    // When prompting to send a signal to a process, only allow
    // 'y'/'n'/Tab/Shift-Tab or Esc/Ctrl+C — same "modal overlay takes
    // over the keymap" precedence as `confirm_delete` above.
    if app.confirm_signal.is_some() {
        return handle_confirm_signal_key(app, key);
    }

    // When editing a comment, most keys go to the comment buffer.
    if app.is_comment_editing() {
        return handle_comment_edit_key(app, key);
    }

    // The add-session / add-host
    // dialog takes precedence
    // over the action dispatch
    // so printable characters
    // type into the focused
    // field rather than into
    // the search query. Enter
    // commits (or surfaces a
    // validation error), Tab
    // / Shift+Tab move between
    // fields, Esc cancels.
    if app.is_add_entry_dialog_open() {
        return handle_add_entry_dialog_key(app, key);
    }

    // The "create JIRA issue" dialog is a sibling of the add-entry
    // dialog: same precedence, same reasoning (printable characters
    // type into the focused field, not the search query).
    if app.create_jira_issue_dialog.is_some() {
        return handle_create_jira_issue_dialog_key(app, key);
    }

    // The "create JIRA issue from template" picker — same precedence as
    // the dialog it opens.
    if app.jira_template_picker.is_some() {
        return handle_jira_template_picker_key(app, key);
    }

    // The note/todo compose overlay is a sibling of the
    // add-entry dialog: it also takes precedence over action
    // dispatch so printable characters (AND `Enter`, which
    // inserts a newline here rather than committing) go to the
    // compose buffer.
    if app.is_note_compose_open() {
        return handle_note_compose_key(app, key);
    }

    // The two-field
    // `create-note` dialog
    // is a sibling of the
    // note/todo compose
    // overlay: it also takes
    // precedence over
    // action dispatch so
    // printable characters
    // AND `Enter` (which
    // inserts a newline in
    // the Content field)
    // go to the active
    // field, not the query
    // line. `Tab` toggles
    // between Title and
    // Content; `Ctrl-S`
    // commits.
    //
    // The dialog's own
    // completion menu (for
    // `@`-prefixed note
    // links and `#`-prefixed
    // tags) sits ABOVE the
    // dialog keymap: while
    // the menu is open, ALL
    // input is routed to the
    // completion handler
    // (arrow keys move the
    // selection, `Enter`
    // commits, `Esc` /
    // `Cancel` dismisses).
    // Without this override,
    // the arrow keys would
    // fall through to the
    // dialog's `Left` / `Right`
    // cursor handlers and
    // the user couldn't
    // navigate the
    // candidates.
    //
    // The "save or drop?" confirmation overlay (`Esc`/`Ctrl-C` with
    // unsaved text — see `App::note_create_confirm_discard_if_dirty`)
    // sits ABOVE even the completion menu: once it's showing, every
    // key answers the confirmation (`Enter` saves, `d` drops, Cancel
    // backs out, `Ctrl-C` force-quits) rather than reaching the
    // menu's or the dialog's own keymap.
    if app.is_note_create_open()
        && app
            .note_create
            .as_ref()
            .map(|d| d.confirm_discard)
            .unwrap_or(false)
    {
        return handle_note_create_confirm_key(app, key);
    }
    if app.is_note_create_open()
        && app
            .note_create
            .as_ref()
            .map(|d| d.completion.is_some())
            .unwrap_or(false)
    {
        return handle_note_create_completion_key(app, key);
    }
    if app.is_note_create_open() {
        return handle_note_create_key(app, key);
    }

    // Locked file-completion picker session (`smarthistory tui
    // --glob-complete <word>`, launched from the new zsh Tab
    // widget) — gated on `file_picker_lock.is_some()` so every
    // other session sees byte-for-byte identical `handle_key`
    // behavior. Files-only: multi-selecting directories doesn't
    // mean anything (you can only `cd` into one at a time), so a
    // directory-picker session swallows `Ctrl-A` with a status
    // message instead of `picker_select_all()` — see
    // `handle_picker_lock_key`'s `ctrl_a_swallow_message`.
    if let Some(lock) = app.file_picker_lock.clone() {
        let ctrl_a_swallow_message = (lock.kind == FilePickerKind::Directories)
            .then_some("Select a single directory with Enter");
        if let Some(terminate) = handle_picker_lock_key(
            app,
            key,
            lock.prefix,
            ctrl_a_swallow_message,
            |app| app.file_picker_confirm_selection(),
        ) {
            return terminate;
        }
    }

    // Locked process-completion picker session (`smarthistory tui
    // --pid-complete <PATTERN>`, launched from the zsh Tab widget
    // when the command being completed is `kill`) — same shape as
    // the file-completion picker guard above, but simpler: no
    // root-scoping, and `Ctrl-A` always marks (multi-select IS
    // meaningful for `kill`, unlike the `cd` directory picker).
    // Enter/Left/Right confirming here crucially never reaches
    // `dispatch_action`/`select_for_run`, so it can never open the
    // normal processes-mode signal-confirmation dialog
    // (`stage_process_signal_prompt`).
    if let Some(lock) = app.process_picker_lock.clone()
        && let Some(terminate) = handle_picker_lock_key(
            app,
            key,
            lock.prefix,
            None,
            |app| app.process_picker_confirm_selection(),
        )
    {
        return terminate;
    }

    // Action-based dispatch: look up the user-configured binding
    // for this key. Anything not explicitly bound falls through to
    // the default "type a character into the query" behavior.
    if let Some(action) = action_for_key(&app.bindings, &key, crate::tui::mode::active_mode(app)) {
        return dispatch_action(app, action);
    }

    match panes_number_jump(app, &key) {
        Some(Some(idx)) => {
            app.list_state.select(Some(idx));
            crate::tui::mode::ensure_selected_context(app);
            return dispatch_action(app, Action::Run);
        }
        Some(None) => return false,
        None => {}
    }

    // Unbound characters extend the query. We accept any plain
    // printable character (Shift is allowed — terminals report
    // uppercase letters as `Char('G')` + `SHIFT`, so excluding
    // SHIFT would silently swallow every uppercase letter and
    // every shifted symbol). Ctrl / Alt are still ignored so we
    // don't accidentally trigger terminal-specific shortcuts.
    if !key.modifiers.contains(KeyModifiers::CONTROL)
        && !key.modifiers.contains(KeyModifiers::ALT)
        && let KeyCode::Char(c) = key.code
    {
        app.push_char(c);
        if let Some(idx) = panes_session_shortcut(app) {
            return run_session_shortcut(app, idx);
        }
    }
    false
}

/// The configured session whose `shortcut` the `*` filter now equals
/// exactly (spaces included), if any. A shortcut that is the start of
/// a longer one (`" h"` vs `" ho"`) never fires on its own, since the
/// user may still be typing the longer one.
fn panes_session_shortcut(app: &App) -> Option<usize> {
    if app.comment_edit.is_some() {
        return None;
    }
    let typed = session_shortcut_typed(app)?;
    if typed.is_empty() {
        return None;
    }
    let (shortcut, idx) = app.session_shortcuts.iter().find(|(s, _)| s == typed)?;
    let is_prefix_of_another = app
        .session_shortcuts
        .iter()
        .any(|(s, _)| s.len() > shortcut.len() && s.starts_with(shortcut.as_str()));
    (!is_prefix_of_another).then_some(*idx)
}

/// The shortcut text typed so far, when the `*` filter is in shortcut
/// mode: the filter starts with `panes.shortcutprefix` (`""` right
/// after the prefix itself). With an empty prefix the whole filter is
/// the shortcut text. `None` when not in `*` mode, no session has a
/// shortcut, or the filter doesn't start with the prefix.
pub(crate) fn session_shortcut_typed(app: &App) -> Option<&str> {
    if !app.is_panes_query() || app.session_shortcuts.is_empty() {
        return None;
    }
    let body = crate::tui::mode::panes::pattern(app);
    if app.session_shortcut_prefix.is_empty() {
        return Some(body);
    }
    body.strip_prefix(app.session_shortcut_prefix.as_str())
}

/// Whether the `*` view shows the shortcut list instead of the
/// normal panes view (prefix typed, prefix non-empty).
pub(crate) fn in_shortcut_list(app: &App) -> bool {
    !app.session_shortcut_prefix.is_empty() && session_shortcut_typed(app).is_some()
}

impl App {
    /// The shortcut of a configured-session row, if it has one.
    pub(crate) fn shortcut_for_row(&self, row: &HistoryRow) -> Option<&str> {
        if row.mode != "session" {
            return None;
        }
        let idx = self
            .sessions
            .iter()
            .position(|s| s.command == row.command && s.directory == row.directory)?;
        self.session_shortcuts
            .iter()
            .find(|(_, i)| *i == idx)
            .map(|(s, _)| s.as_str())
    }
}

/// Run configured session `idx` exactly as if its row had been
/// selected and Enter pressed: switch to its workspace when one is
/// running, else create it. The filter is reset to the bare `*`
/// first, so the session's row is in the list (the shortcut text
/// itself would usually filter it out); if it is still hidden (a
/// collapsed group, F7/F8 filter), the row is appended for the run.
fn run_session_shortcut(app: &mut App, idx: usize) -> bool {
    let Some(session) = app.sessions.get(idx).cloned() else {
        return false;
    };
    app.query = app.query_prefixes.panes.to_string();
    app.query_cursor = 1;
    app.refresh();
    let pos = app
        .merged_rows
        .iter()
        .position(|r| r.mode == "session" && r.command == session.command && r.directory == session.directory);
    let pos = match pos {
        Some(p) => p,
        None => {
            app.merged_rows.push(HistoryRow {
                session_id: session.command.clone(),
                ..session
            });
            app.merged_rows.len() - 1
        }
    };
    app.list_state.select(Some(pos));
    dispatch_action(app, Action::Run)
}

/// `*` (panes) mode number keys: the first ten visible rows carry a
/// `1`..`9`, `0` badge, and pressing that digit activates the row
/// right away, like selecting it and pressing Enter.
///
/// A plain digit only jumps while the filter body is still empty
/// (`*` alone), so `*w4` / `*2024` keep typing into the filter;
/// Alt+digit always jumps. Returns `None` when the key isn't a jump
/// (the caller types it as usual), `Some(Some(idx))` for the row's
/// data index, and `Some(None)` for a jump digit with no row behind
/// it, which is ignored rather than typed.
fn panes_number_jump(app: &App, key: &KeyEvent) -> Option<Option<usize>> {
    let KeyCode::Char(c) = key.code else {
        return None;
    };
    let digit = c.to_digit(10)? as usize;
    if !app.is_panes_query()
        || app.comment_edit.is_some()
        || key.modifiers.contains(KeyModifiers::CONTROL)
        || in_shortcut_list(app)
    {
        return None;
    }
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    if !alt && !app.panes_pattern().trim().is_empty() {
        return None;
    }
    let k = if digit == 0 { 9 } else { digit - 1 };
    let (first, end) = app.panes_visible;
    Some(panes_jump_targets(app.merged_rows(), first, end).get(k).copied())
}

/// The rows that get a number key in `*` mode: the first ten destinations
/// in the visible window `first..end`, skipping collapsible headings.
/// Position `k` in the result
/// is digit `k + 1` (`0` for the tenth).
pub(crate) fn panes_jump_targets(rows: &[HistoryRow], first: usize, end: usize) -> Vec<usize> {
    (first..end.min(rows.len()))
        .filter(|&i| !is_pane_group(&rows[i]))
        .take(10)
        .collect()
}

/// Section headings toggle visibility. A live workspace switches sessions.
fn is_pane_group(row: &HistoryRow) -> bool {
    row.mode == "workspace" && row.source != "workspace"
}

/// Execute a single `Action`. Returns `true` when the action
/// terminates the TUI (selection made or cancelled); `false`
/// otherwise. Mirrors the structure of the previous hand-written
/// match blocks but is now driven entirely by the binding table.
fn dispatch_action(app: &mut App, action: Action) -> bool {
    match action {
        Action::Cancel => {
            // If an LLM request is in flight, cancel it without
            // leaving the TUI.
            if app.cancel_llm_request() {
                return false;
            }
            // Same for every other debounced background search
            // (`crate::debounce::cancel_in_flight`) — none of these
            // should force the whole TUI to exit just because the
            // ONLY way to interrupt a slow one (an embedding HTTP
            // round-trip on an overloaded machine, in particular) used
            // to be "quit everything." Only one prefix mode is ever
            // active at a time, so at most one of these actually has
            // anything to cancel; order doesn't matter beyond that.
            if crate::debounce::cancel_in_flight(&mut app.similar_state) {
                app.set_status_message("Similarity search cancelled".to_string());
                return false;
            }
            if crate::debounce::cancel_in_flight(&mut app.segments_state) {
                app.set_status_message("Segment search cancelled".to_string());
                return false;
            }
            if crate::debounce::cancel_in_flight(&mut app.paperless_state) {
                app.set_status_message("Paperless search cancelled".to_string());
                return false;
            }
            if crate::debounce::cancel_in_flight(&mut app.ag_state) {
                app.set_status_message("Search cancelled".to_string());
                return false;
            }
            if crate::debounce::cancel_in_flight(&mut app.browser_state) {
                app.set_status_message("Browser search cancelled".to_string());
                return false;
            }
            app.cancelled = true;
            true
        }
        Action::CycleMode => {
            app.cycle_mode();
            false
        }
        Action::CycleNavPrefix => {
            app.cycle_nav_prefix();
            false
        }
        Action::CycleRecentPrefixes => {
            app.cycle_recent_prefix_modes();
            false
        }
        Action::ToggleDuplicateFilter => {
            app.toggle_duplicate_filter();
            false
        }
        Action::ToggleColorScheme => {
            app.toggle_color_scheme();
            false
        }
        Action::EditComment => {
            app.start_comment_edit();
            false
        }
        Action::ShowOutput => {
            app.show_output_view();
            false
        }
        Action::YankSelection => {
            app.yank_to_clipboard();
            false
        }
        Action::EditFileReference => {
            // The action stages `$EDITOR <path>` as the next
            // selection. When `selection` is set, the TUI is
            // done and the parent shell runs the command. When
            // the action is a no-op (no row, no path, …) the
            // status message has been set and the TUI stays
            // open so the user can react to the feedback.
            app.edit_referenced_file();
            app.selection.is_some()
        }
        Action::OpenHelp => {
            app.open_help();
            false
        }
        Action::PrefixHelp => {
            // Prefer the prefix picker's highlighted row (if open)
            // over the currently typed query, so browsing the
            // picker with F1 and pressing F3 on a highlighted entry
            // shows THAT mode's syntax, not whatever was typed
            // before the picker opened.
            let mode = if let Some(picker) = &app.prefix_picker {
                picker
                    .selected()
                    .and_then(|opt| crate::tui::mode::mode_kind_by_display_name(opt.name))
                    .filter(|m| *m != crate::tui::mode::ModeKind::History)
            } else {
                let m = crate::tui::mode::active_mode(app);
                (m != crate::tui::mode::ModeKind::History).then_some(m)
            };
            app.open_prefix_help(mode);
            false
        }
        Action::DeleteSelected => {
            // In directories mode, deleting a row means
            // deleting ALL history entries in that directory.
            // Show a special confirmation dialog with the count.
            if app.is_directories_query() {
                if let Some(row) = app.selected_row() {
                    let dir = row.directory.clone();
                    let count: usize = app
                        .conn
                        .query_row(
                            "SELECT COUNT(*) FROM history WHERE directory = ?1",
                            params![&dir],
                            |row| row.get::<_, i64>(0),
                        )
                        .map(|n| n as usize)
                        .unwrap_or(0);
                    app.confirm_delete = Some(ConfirmMode::DeleteDirectory {
                        directory: dir,
                        count,
                    });
                }
            } else if app.is_source_query() {
                if let Some(row) = app.selected_row() {
                    app.confirm_delete =
                        Some(ConfirmMode::DeleteSource { path: row.directory.clone() });
                }
            } else {
                app.confirm_delete = Some(ConfirmMode::DeleteSelected);
            }
            false
        }
        Action::DeleteMatching => {
            app.confirm_delete = Some(ConfirmMode::DeleteMatching);
            false
        }
        Action::ToggleMark => {
            app.toggle_mark();
            false
        }
        Action::ClearMarks => {
            app.clear_marks();
            false
        }
        Action::BulkDeleteMarked => {
            if app.marked_ids.is_empty() {
                app.set_status_message("No marked rows to delete".to_string());
            } else {
                app.confirm_delete = Some(ConfirmMode::DeleteMarked {
                    count: app.marked_ids.len(),
                });
            }
            false
        }
        Action::ClearQuery => {
            app.clear_query();
            false
        }
        Action::CycleExitFilter => {
            app.cycle_exit_filter();
            false
        }
        Action::CycleSortOrder => {
            app.cycle_sort_order();
            false
        }
        Action::CycleDirectorySource => {
            app.cycle_directory_source();
            false
        }
        Action::Describe => {
            app.start_describe();
            false
        }
        Action::Correct => {
            app.start_correct();
            false
        }
        Action::DownloadJiraIssue => {
            // Downloading a JIRA issue as a
            // note is only meaningful inside
            // the JIRA search mode (`-...`)
            // where the selected row's
            // `command` field carries the
            // issue key (e.g. `PROJ-42`).
            // Outside of JIRA mode the
            // action is a no-op with a
            // status message so the user
            // understands why their key
            // did nothing — the `Ctrl-M-s`
            // key fires regardless of mode
            // (so it's a discoverable key
            // binding) but the *effect* is
            // gated. The helper itself
            // re-checks the mode so a stray
            // test or future caller can't
            // stage the wrong command from
            // outside JIRA mode.
            if !app.is_jira_query() {
                app.set_status_message(
                    "Download-JIRA-issue is only available in JIRA search (type `-`)".to_string(),
                );
                return false;
            }
            app.download_jira_issue();
            // Stay in the TUI if no row
            // was selected / the key was
            // empty so the user sees the
            // status message; exit
            // (returning `true`) once a
            // command is staged so the
            // parent shell can run it.
            app.selection.is_some()
        }
        Action::CreateJiraTemplateFromIssue => {
            // Same mode gate as `DownloadJiraIssue`, for the same
            // reason. Opening the "Template name:" prompt is never
            // itself a reason to exit the TUI — unlike the download
            // actions, this one doesn't stage a shell command.
            if !app.is_jira_query() {
                app.set_status_message(
                    "Create-JIRA-template-from-issue is only available in JIRA search (type `-`)"
                        .to_string(),
                );
                return false;
            }
            app.create_jira_template_from_issue();
            false
        }
        Action::CreateWorktree => {
            // Same mode gate shape as `DownloadJiraIssue`, adapted to
            // worktree mode. Also reachable from `-` (JIRA) mode —
            // not just to select something to act ON (this doesn't
            // need a selected row; it creates a *new* worktree
            // either way), but because `open_worktree_create_flow`
            // pre-fills the branch-name filter from a selected JIRA
            // row's key/type when one is selected. Without this arm
            // the gate below would refuse the action before that
            // logic ever runs.
            if !app.is_worktree_query() && !app.is_jira_query() {
                app.set_status_message(
                    "Create-worktree is only available in worktree search (type `;`) or JIRA search (type `-`)".to_string(),
                );
                return false;
            }
            app.open_worktree_create_flow();
            false
        }
        Action::DisposeWorktree => {
            // Same mode gate as `CreateWorktree`, but this one does
            // need a selected row — it disposes the row under the
            // cursor, not "a" worktree in the abstract.
            if !app.is_worktree_query() {
                app.set_status_message(
                    "Dispose-worktree is only available in worktree search (type `;`)".to_string(),
                );
                return false;
            }
            app.open_worktree_dispose_confirm();
            false
        }
        Action::DownloadJiraMatching => {
            // Same mode gate as `DownloadJiraIssue`, for the
            // same reason — a stray key press outside JIRA
            // mode should surface a status message, not a
            // silent no-op.
            if !app.is_jira_query() {
                app.set_status_message(
                    "Download-JIRA-matching is only available in JIRA search (type `-`)"
                        .to_string(),
                );
                return false;
            }
            app.download_jira_matching();
            // Stay in the TUI on an undefined-fragment
            // no-op so the user sees the diagnostic; exit
            // once the bulk command is staged.
            app.selection.is_some()
        }
        Action::ToggleSearchMode => {
            app.cycle_search_mode();
            false
        }
        Action::MarkTodoDone => {
            // Marking a todo done is only
            // meaningful inside the todo
            // search mode (`!...`). Outside
            // of it, the action is a no-op
            // with a status message so the
            // user understands why their
            // `Ctrl-X` did nothing — the
            // `Ctrl-X` key fires regardless
            // of mode (so it's a
            // discoverable key binding),
            // but the *effect* is gated.
            if !app.is_todo_query() {
                app.set_status_message(
                    "Mark-todo-done is only available in todo search (type `!`)".to_string(),
                );
                return false;
            }
            app.mark_todo_done();
            // Always stay in the TUI so
            // the user can see the result
            // (status message + re-fetched
            // todo list with the row
            // gone).
            false
        }
        Action::Run => {
            app.select_for_run();
            app.selection.is_some()
        }
        Action::EditStart => {
            app.select_for_edit_start();
            app.selection.is_some()
        }
        Action::EditEnd => {
            app.select_for_edit_end();
            app.selection.is_some()
        }
        // Movement keys share a "user is navigating, so the cached
        // prefilled query should be appended to" side effect.
        Action::Up => {
            app.move_selection(1);
            app.query_prefilled = false;
            false
        }
        Action::Down => {
            app.move_selection(-1);
            app.query_prefilled = false;
            false
        }
        Action::MoveCursorLeft => {
            // Move the cursor one
            // character to the left
            // inside the search query.
            // Saturates at position
            // 0 so pressing Left at
            // the very start of the
            // query is a no-op. The
            // query string is
            // unchanged; only the
            // cursor position moves.
            app.move_query_cursor_left();
            false
        }
        Action::MoveCursorRight => {
            // Move the cursor one
            // character to the right
            // inside the search query.
            // Saturates at the end of
            // the query so pressing
            // Right past the last
            // character is a no-op.
            app.move_query_cursor_right();
            false
        }
        Action::PageUp => {
            app.move_selection(10);
            app.query_prefilled = false;
            false
        }
        Action::PageDown => {
            app.move_selection(-10);
            app.query_prefilled = false;
            false
        }
        Action::Home => {
            if !app.rows.is_empty() {
                app.list_state.select(Some(app.rows.len() - 1));
            }
            app.query_prefilled = false;
            false
        }
        Action::End => {
            if !app.rows.is_empty() {
                app.list_state.select(Some(0));
            }
            app.query_prefilled = false;
            false
        }
        Action::Backspace => {
            app.backspace();
            false
        }
        Action::DeleteWordBackward => {
            app.delete_word_backward();
            false
        }
        Action::CommandAction => {
            app.open_command_menu();
            false
        }
        Action::ThemePicker => {
            app.open_theme_picker();
            false
        }
        Action::KeyBindingsEditor => {
            app.open_key_bindings_editor();
            false
        }
        Action::AddSession => {
            // Open the add-entry
            // dialog in "session"
            // mode. The dialog
            // itself handles the
            // no-row case (status
            // message, no
            // `add_entry_dialog`
            // set).
            app.open_add_entry_dialog(crate::tui::state::AddEntryKind::Session);
            false
        }
        Action::AddHost => {
            // Same, but in "host"
            // mode. Host (and User,
            // when present) is
            // pre-filled from an
            // SSH/SCP/etc. target
            // found in the selected
            // row's command, when
            // there is one — see
            // `extract_ssh_target`.
            // Otherwise Host falls
            // back to the selected
            // row's directory
            // basename.
            app.open_add_entry_dialog(crate::tui::state::AddEntryKind::Host);
            false
        }
        Action::CreatePersistentSession => {
            // Save the session the TUI is running inside as a
            // persistent `session.<id>` entry — no row selection
            // involved, unlike AddSession/AddHost above.
            app.open_create_persistent_session_dialog();
            false
        }
        Action::ComposeNoteEntry => {
            app.open_note_compose_dialog();
            false
        }
        Action::CreateNote => {
            app.open_note_create_dialog();
            false
        }
        Action::CreateJiraIssue => {
            app.open_create_jira_issue_dialog();
            false
        }
        Action::CreateJiraIssueFromTemplate => {
            app.open_jira_template_picker();
            false
        }
        Action::FilterPanesWindows => {
            app.toggle_panes_filter(PanesFilter::Windows);
            false
        }
        Action::FilterPanesHosts => {
            app.toggle_panes_filter(PanesFilter::Hosts);
            false
        }
        Action::FilterPanesSessions => {
            app.toggle_panes_filter(PanesFilter::Sessions);
            false
        }
        Action::TogglePaneVisibility => {
            // Cycle through: BOTH → Details → OutputPreview → Hidden → BOTH.
            app.pane_visibility = app.pane_visibility.next();
            app.set_status_message(format!("Pane layout: {}", app.pane_visibility.label()));
            false
        }
        Action::IncreasePaneHeight => {
            // "Grow the detail panes" — the same keys drive both
            // layouts: the bottom row's HEIGHT in `Bottom`, the right
            // column's WIDTH (percentage) in `Right`.
            if app.pane_layout == crate::tui::state::PaneLayout::Right {
                app.pane_width = app.pane_width.increase();
                app.set_status_message(format!("Pane width: {}", app.pane_width.label()));
            } else {
                // Grow by one line, clamped so the history list
                // keeps a few lines of its own. `crossterm`'s
                // current terminal size is queried directly
                // (mirrors the `page_size` fallback pattern used
                // at the top of `run_loop`) since `dispatch_action`
                // doesn't otherwise have the render area's height
                // in scope. Persisted in the session file so the
                // user's chosen height carries over to the next
                // TUI startup.
                let page_size = crossterm::terminal::size()
                    .map(|(_, rows)| rows as usize)
                    .unwrap_or(20);
                app.pane_height = app.pane_height.increase(page_size);
                app.set_status_message(format!("Pane height: {}", app.pane_height.label()));
            }
            false
        }
        Action::DecreasePaneHeight => {
            // Mirror of the increase arm: shrink the right column's
            // width in `Right`, else the bottom row's height (never
            // below a single visible line, `PaneHeight::FLOOR`).
            if app.pane_layout == crate::tui::state::PaneLayout::Right {
                app.pane_width = app.pane_width.decrease();
                app.set_status_message(format!("Pane width: {}", app.pane_width.label()));
            } else {
                app.pane_height = app.pane_height.decrease();
                app.set_status_message(format!("Pane height: {}", app.pane_height.label()));
            }
            false
        }
        Action::TogglePaneLayout => {
            // Flip detail-pane placement: BOTTOM (detail row below the
            // list) ↔ RIGHT (list left, Details-over-Output column).
            app.pane_layout = app.pane_layout.next();
            app.set_status_message(format!("Pane layout: {}", app.pane_layout.label()));
            false
        }
        Action::ToggleCompactDisplay => {
            // Retired: the compact bundle is the only display now, so
            // there is nothing to toggle. Kept as a no-op (with a
            // message) rather than an unknown action, because an
            // existing `key.toggle-compact-display=` binding in a
            // user's config would otherwise stop being recognised.
            app.set_status_message(
                "compact display is always on now (tui.compact was removed)".to_string(),
            );
            false
        }
        Action::JiraFieldComplete => {
            // Tab-completion of JQL field
            // names inside the JIRA
            // search mode; tag / link
            // names inside the notes
            // (`@`), todos (`!`),
            // segments (`:`), and
            // similar (`"`) modes; tag /
            // correspondent names inside
            // paperless (`<`) mode; and
            // mode-name expansion inside
            // the meta-prefix mode
            // (`'`). The add-entry dialog
            // handles its own Tab as
            // field-next INSIDE the
            // dialog, so the paths never
            // collide. In question mode
            // (`?`) Tab isn't completion
            // at all — it submits the
            // question to the LLM, same
            // as `Action::Run` (Enter)
            // already does, so the user
            // can send a question without
            // reaching for Enter.
            if app.is_jira_query() {
                app.jira_field_complete_at_cursor();
                false
            } else if app.is_notes_query()
                || app.is_todo_query()
                || app.is_segments_query()
                || app.is_similar_query()
            {
                app.notes_tab_complete_at_cursor();
                false
            } else if app.is_paperless_query() {
                app.paperless_tab_complete_at_cursor();
                false
            } else if app.is_meta_query() {
                app.meta_tab_complete_at_cursor();
                false
            } else if app.is_question_query() {
                app.select_for_run();
                app.selection.is_some()
            } else {
                // Outside all these
                // modes, Tab is a
                // no-op.
                false
            }
        }
        Action::PickPrefix => {
            // Open the prefix picker.
            // The user gets a centred
            // list of every configured
            // prefix mode and can
            // choose one with
            // Up/Down + Enter. The
            // picker pre-selects the
            // row matching the
            // current query's leading
            // char (or the "no
            // prefix" row).
            //
            // Outside of the
            // prefixable state
            // (e.g. inside the
            // comment editor or
            // the add-entry
            // dialog) the action
            // is a no-op so the
            // key doesn't
            // interfere with
            // anything else.
            if app.comment_edit.is_some() || app.add_entry_dialog.is_some() {
                return false;
            }
            app.open_prefix_picker();
            false
        }
        Action::CodegraphRelations => {
            // Open the callers/callees picker for the selected
            // `&` / `$` (codegraph-backed) row. A no-op (with a
            // status message) outside codegraph / tags mode, when
            // no row is selected, or when the selected row has no
            // CodeGraph node id. The picker takes over key
            // routing until the user picks a relation (Enter →
            // open file + exit) or cancels (Esc → close overlay).
            app.open_codegraph_relations();
            false
        }
        Action::SmartOpen => {
            // Context-aware "dive" key (default C-]):
            // adapt to the active prefix mode. The
            // per-mode behaviour is dispatched through
            // the `ModeKind` enum so adding a new mode
            // only requires one new match arm here
            // (the if/else version grew to 5 arms
            // before this refactor and would have kept
            // growing).
            match crate::tui::mode::active_mode(app) {
                crate::tui::mode::ModeKind::Codegraph | crate::tui::mode::ModeKind::Tags => {
                    // In `&` / `$` (codegraph-backed) symbol
                    // mode, open the callers/callees picker
                    // (same as `Action::CodegraphRelations`).
                    app.open_codegraph_relations();
                    false
                }
                crate::tui::mode::ModeKind::Jira => {
                    // In `-` (JIRA) mode, open the
                    // selected issue's browse URL in
                    // the system browser **in the
                    // background** (same as pressing
                    // Enter, but spawned detached so
                    // the TUI stays open).
                    app.open_jira_in_background();
                    false
                }
                crate::tui::mode::ModeKind::Todo => {
                    // In `!` (Todo) mode, toggle the
                    // checkbox of the selected todo
                    // (same as `Action::MarkTodoDone`
                    // / `Ctrl-X`) — a "smart"
                    // companion to the existing "open
                    // the file at the line"
                    // behaviour of `Enter` (which the
                    // fallback also handles).
                    // `mark_todo_done` is no-op-safe
                    // (it surfaces a status message
                    // rather than staging a
                    // selection when no row is
                    // selected, or when the
                    // selection is not a todo row,
                    // or when `notes.dir` is unset),
                    // so dispatching directly is
                    // safe. Returning `false` (don't
                    // exit the TUI) matches the
                    // other SmartOpen branches'
                    // semantics — the user stays in
                    // the todo list to see the
                    // result (row removed / marker
                    // flipped) and can keep
                    // navigating.
                    app.mark_todo_done();
                    false
                }
                crate::tui::mode::ModeKind::Files => {
                    // File-type-aware open. Looks up
                    // the selected file's extension
                    // in `app.smart_open_file_commands`
                    // (populated from
                    // `smart-open.<ext>=<cmd>` config
                    // lines) and stages the configured
                    // command with the file path
                    // appended. Returns
                    // `Some((staged, true))` on a
                    // match (we exit so the parent
                    // shell runs the staged command)
                    // or `None` on no match / no row
                    // / non-file (the caller falls
                    // through to the `Run` action —
                    // open in `$EDITOR`).
                    let (exited, quit) = match app.smart_open_for_file() {
                        Some((_, quit)) => (true, quit),
                        None => (false, false),
                    };
                    if !exited {
                        app.select_for_run();
                        app.selection.is_some()
                    } else {
                        quit
                    }
                }
                crate::tui::mode::ModeKind::Browser => {
                    // In `^` (browser) mode, convert the selected
                    // bookmark/history entry's URL into a local
                    // markdown note (`note_search convert <url>`)
                    // instead of the default "open the URL" — that's
                    // still what plain `Enter` does, unaffected.
                    app.download_browser_entry_as_note();
                    app.selection.is_some()
                }
                // Everywhere else, fall through to
                // the normal `Run` action (select
                // row / open editor / fire LLM),
                // so the key is an ergonomic Enter
                // replacement across all modes.
                _ => {
                    app.select_for_run();
                    app.selection.is_some()
                }
            }
        }
        Action::PreviousHistory => {
            // Per-mode input-history recall (readline
            // `previous-history`). No-op outside the query
            // input state (comment edit, add-entry dialog,
            // overlays, help view, etc. all have their own
            // key handling routed earlier in `handle_key`,
            // so we only land here on the bare-query path).
            app.history_previous();
            false
        }
        Action::NextHistory => {
            // Mirror of PreviousHistory. `app.history_next()`
            // restores the saved draft when navigating past
            // the newest entry (i.e. back to "live" mode).
            app.history_next();
            false
        }
        Action::PreviousGlobalHistory => {
            // Cross-mode counterpart to PreviousHistory: rotates
            // through every query submitted across ALL modes
            // instead of just the active one.
            app.global_history_previous();
            false
        }
        Action::NextGlobalHistory => {
            // Mirror of PreviousGlobalHistory.
            app.global_history_next();
            false
        }
    }
}

/// Key handler for the `zoxide_save_prompt` overlay ("save this
/// directory to your Directories list?" — see
/// `crate::tui::state::ZoxideSavePrompt`'s doc comment). Unlike
/// `handle_confirm_delete_key`, this isn't a destructive-action
/// gate: BOTH answers complete the original directory selection
/// (create/focus the tmux/herdr session) — `y`/`n` only decide
/// whether that directory ALSO gets saved as a `session.<id>` entry
/// first. `Enter` is the default action (per how the user described
/// the feature — a "should I save this?" prompt one just presses
/// Enter through) and answers "yes", same as `y`/`Y`.
///
/// - `Enter` / `y` / `Y`: save, then stage the directory selection.
/// - `n` / `N` / the configured Cancel binding: skip saving, still
///   stage the directory selection — declining to save never blocks
///   the jump the user pressed `Enter` for in the first place.
/// - `Ctrl-C`: aborts the whole TUI immediately without staging
///   anything, matching every other confirmation overlay's
///   panic-button semantics.
/// - Any other key is ignored, so a stray keypress can't silently
///   answer the prompt.
fn handle_zoxide_save_prompt_key(app: &mut App, key: KeyEvent) -> bool {
    let is_cancel_key = is_cancel_key(&app.bindings, &key);
    match key.code {
        KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
            app.answer_zoxide_save_prompt(true);
            app.selection.is_some()
        }
        KeyCode::Char('n') | KeyCode::Char('N') => {
            app.answer_zoxide_save_prompt(false);
            app.selection.is_some()
        }
        // Ctrl-C is the panic button (quits the whole TUI) and must
        // stay reachable even though Cancel's default binding also
        // includes `C-c` — checked before the general Cancel-binding
        // arm below so a rebound Cancel can't swallow it.
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.zoxide_save_prompt = None;
            app.cancelled = true;
            true
        }
        _ if is_cancel_key => {
            app.answer_zoxide_save_prompt(false);
            app.selection.is_some()
        }
        _ => false,
    }
}

/// Key handler for the `project_since_prompt` overlay ("started how
/// many minutes ago?"). `Char(c)` only inserts `c.is_ascii_digit()` —
/// every other printable character is silently swallowed rather than
/// typed, so `prompt.buffer` can never hold anything but digits (no
/// parse-error state to handle in `answer_project_since_prompt`).
/// `Backspace`/`Left`/`Right`/`Home`/`End` are the usual single-line
/// editing primitives. `Enter` commits (blank buffer = "just now",
/// same as before this prompt existed); `Esc`/`Ctrl-C` cancel —
/// `Ctrl-C` additionally quits the whole TUI, the same panic-button
/// convention every other overlay in the TUI uses.
fn handle_project_since_prompt_key(app: &mut App, key: KeyEvent) -> bool {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        app.project_since_prompt = None;
        app.cancelled = true;
        return true;
    }
    if is_cancel_key(&app.bindings, &key) {
        app.project_since_prompt = None;
        return false;
    }
    let Some(prompt) = app.project_since_prompt.as_mut() else {
        return false;
    };
    match key.code {
        KeyCode::Enter => {
            app.answer_project_since_prompt();
            app.selection.is_some()
        }
        KeyCode::Backspace => {
            if prompt.cursor > 0 {
                let byte_idx = char_to_byte_idx(&prompt.buffer, prompt.cursor - 1);
                if let Some(next) = prompt.buffer[byte_idx..].chars().next() {
                    prompt.buffer.replace_range(byte_idx..byte_idx + next.len_utf8(), "");
                }
                prompt.cursor -= 1;
            }
            false
        }
        KeyCode::Left => {
            prompt.cursor = prompt.cursor.saturating_sub(1);
            false
        }
        KeyCode::Right => {
            prompt.cursor = (prompt.cursor + 1).min(prompt.buffer.chars().count());
            false
        }
        KeyCode::Home => {
            prompt.cursor = 0;
            false
        }
        KeyCode::End => {
            prompt.cursor = prompt.buffer.chars().count();
            false
        }
        // Capped at 15 digits — comfortably covers any realistic
        // backdate in minutes (15 nines is ~1.9 billion years) while
        // staying well under u64::MAX's 20 digits, so `.parse::<u64>()`
        // in `answer_project_since_prompt` can never overflow from
        // anything the user actually typed here.
        KeyCode::Char(c)
            if c.is_ascii_digit()
                && !key.modifiers.contains(KeyModifiers::CONTROL)
                && prompt.buffer.chars().count() < 15 =>
        {
            let byte_idx = char_to_byte_idx(&prompt.buffer, prompt.cursor);
            prompt.buffer.insert(byte_idx, c);
            prompt.cursor += 1;
            false
        }
        _ => false,
    }
}

/// Key handler for `TemplateNamePrompt` — same overlay shape as
/// `handle_project_since_prompt_key`, with two differences: `Char(c)`
/// accepts any non-control character (a template name, not a digit-only
/// minute count), and `Enter` on a blank/whitespace-only buffer is a
/// validation error (shown inline, dialog stays open) rather than a
/// valid default.
fn handle_template_name_prompt_key(app: &mut App, key: KeyEvent) -> bool {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        app.template_name_prompt = None;
        app.cancelled = true;
        return true;
    }
    if is_cancel_key(&app.bindings, &key) {
        app.template_name_prompt = None;
        return false;
    }
    let Some(prompt) = app.template_name_prompt.as_mut() else {
        return false;
    };
    match key.code {
        KeyCode::Enter => {
            let name = prompt.buffer.trim().to_string();
            if name.is_empty() {
                prompt.error = Some("Template name is required".to_string());
                return false;
            }
            let source_key = prompt.source_key.clone();
            app.template_name_prompt = None;
            app.start_jira_template_fetch(source_key, name);
            false
        }
        KeyCode::Backspace => {
            if prompt.cursor > 0 {
                let byte_idx = char_to_byte_idx(&prompt.buffer, prompt.cursor - 1);
                if let Some(next) = prompt.buffer[byte_idx..].chars().next() {
                    prompt.buffer.replace_range(byte_idx..byte_idx + next.len_utf8(), "");
                }
                prompt.cursor -= 1;
            }
            prompt.error = None;
            false
        }
        KeyCode::Left => {
            prompt.cursor = prompt.cursor.saturating_sub(1);
            false
        }
        KeyCode::Right => {
            prompt.cursor = (prompt.cursor + 1).min(prompt.buffer.chars().count());
            false
        }
        KeyCode::Home => {
            prompt.cursor = 0;
            false
        }
        KeyCode::End => {
            prompt.cursor = prompt.buffer.chars().count();
            false
        }
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            let byte_idx = char_to_byte_idx(&prompt.buffer, prompt.cursor);
            prompt.buffer.insert(byte_idx, c);
            prompt.cursor += 1;
            prompt.error = None;
            false
        }
        _ => false,
    }
}

/// Key handler for the `Action::CreateWorktree` dialog
/// (`WorktreeCreateFlow`). Most of its steps
/// (`PickBranch`/`PickBaseBranch`/`PickLocation`/`PickProject`) are
/// "pick from a filtered list or type something new" pickers — `Up`/`Down`
/// move the highlight, printable characters edit the filter, `Enter`
/// advances via `App::advance_worktree_create_flow`. `ConfirmCarryOver`
/// is a plain `y`/`n` prompt, handled directly here rather than through
/// the list machinery.
fn handle_worktree_create_flow_key(app: &mut App, key: KeyEvent) -> bool {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        app.worktree_create_flow = None;
        app.cancelled = true;
        return true;
    }
    if is_cancel_key(&app.bindings, &key) {
        app.worktree_create_flow = None;
        return false;
    }
    let Some(flow) = app.worktree_create_flow.as_ref() else {
        return false;
    };
    if flow.step == crate::tui::state::WorktreeCreateStep::ConfirmCarryOver {
        return match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                app.worktree_create_confirm_carry_over(crate::tui::state::CarryOver::Move);
                false
            }
            KeyCode::Char('c') | KeyCode::Char('C') => {
                app.worktree_create_confirm_carry_over(crate::tui::state::CarryOver::Copy);
                false
            }
            KeyCode::Char('n') | KeyCode::Char('N') => {
                app.worktree_create_confirm_carry_over(crate::tui::state::CarryOver::None);
                false
            }
            _ => false,
        };
    }
    match key.code {
        KeyCode::Enter => app.advance_worktree_create_flow(),
        KeyCode::Up => {
            if let Some(f) = app.worktree_create_flow.as_mut() {
                f.selected = f.selected.saturating_sub(1);
            }
            false
        }
        KeyCode::Down => {
            let filtered_len = app
                .worktree_create_flow
                .as_ref()
                .map(|f| crate::tui::state::worktree_create_filtered_options(f).len())
                .unwrap_or(0);
            if let Some(f) = app.worktree_create_flow.as_mut()
                && filtered_len > 0
            {
                f.selected = (f.selected + 1).min(filtered_len - 1);
            }
            false
        }
        KeyCode::Backspace => {
            if let Some(f) = app.worktree_create_flow.as_mut() {
                if f.cursor > 0 {
                    let byte_idx = char_to_byte_idx(&f.filter, f.cursor - 1);
                    if let Some(next) = f.filter[byte_idx..].chars().next() {
                        f.filter.replace_range(byte_idx..byte_idx + next.len_utf8(), "");
                    }
                    f.cursor -= 1;
                }
                f.selected = 0;
                f.error = None;
            }
            false
        }
        KeyCode::Left => {
            if let Some(f) = app.worktree_create_flow.as_mut() {
                f.cursor = f.cursor.saturating_sub(1);
            }
            false
        }
        KeyCode::Right => {
            if let Some(f) = app.worktree_create_flow.as_mut() {
                f.cursor = (f.cursor + 1).min(f.filter.chars().count());
            }
            false
        }
        KeyCode::Home => {
            if let Some(f) = app.worktree_create_flow.as_mut() {
                f.cursor = 0;
            }
            false
        }
        KeyCode::End => {
            if let Some(f) = app.worktree_create_flow.as_mut() {
                f.cursor = f.filter.chars().count();
            }
            false
        }
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            if let Some(f) = app.worktree_create_flow.as_mut() {
                let byte_idx = char_to_byte_idx(&f.filter, f.cursor);
                f.filter.insert(byte_idx, c);
                f.cursor += 1;
                f.selected = 0;
                f.error = None;
            }
            false
        }
        _ => false,
    }
}

/// Keys for the `|` (source) overlay. Cancel works in every phase.
/// Everything else applies only while the worktree list is showing.
fn handle_source_picker_key(app: &mut App, key: KeyEvent) -> bool {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        app.source_picker = None;
        app.source_job = None;
        app.cancelled = true;
        return true;
    }
    if is_cancel_key(&app.bindings, &key) {
        app.source_picker = None;
        app.source_job = None;
        return false;
    }
    if key.code == KeyCode::Enter {
        app.confirm_source_picker();
        return false;
    }
    let Some(picker) = app.source_picker.as_mut() else {
        return false;
    };
    if picker.phase != crate::tui::state::SourcePickerPhase::Pick {
        return false;
    }
    match key.code {
        KeyCode::Up => picker.selected = picker.selected.saturating_sub(1),
        KeyCode::Down => {
            let len = crate::tui::state::source_picker_filtered(picker).len();
            picker.selected = (picker.selected + 1).min(len.saturating_sub(1));
        }
        KeyCode::Left => picker.cursor = picker.cursor.saturating_sub(1),
        KeyCode::Right => {
            picker.cursor = (picker.cursor + 1).min(picker.filter.chars().count());
        }
        KeyCode::Home => picker.cursor = 0,
        KeyCode::End => picker.cursor = picker.filter.chars().count(),
        KeyCode::Backspace if picker.cursor > 0 => {
            let byte_idx = char_to_byte_idx(&picker.filter, picker.cursor - 1);
            picker.filter.remove(byte_idx);
            picker.cursor -= 1;
            picker.selected = 0;
            picker.error = None;
        }
        KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
            let byte_idx = char_to_byte_idx(&picker.filter, picker.cursor);
            picker.filter.insert(byte_idx, c);
            picker.cursor += 1;
            picker.selected = 0;
            picker.error = None;
        }
        _ => {}
    }
    false
}

fn handle_confirm_delete_key(app: &mut App, key: KeyEvent, mode: ConfirmMode) -> bool {
    // The destructive confirmation
    // dialog answers "yes" (`y`)
    // or "no" (`n`, the Cancel
    // binding, or `Ctrl+C`). We
    // look up the user's `Cancel`
    // binding dynamically so the
    // displayed dialog and the
    // actual close keys stay in
    // sync — `n` is always a
    // valid "no" answer (it's
    // mnemonic for "no" and
    // doesn't share a key with
    // anything else the user
    // might rebind Cancel to).
    let is_cancel_key = is_cancel_key(&app.bindings, &key);
    match key.code {
        KeyCode::Char('y') | KeyCode::Char('Y') => {
            match &mode {
                ConfirmMode::DeleteSelected => {
                    let _ = app.delete_selected();
                }
                ConfirmMode::DeleteMatching => {
                    let _ = app.delete_matching();
                }
                ConfirmMode::DeleteDirectory { directory, .. } => {
                    let dir = directory.clone();
                    let _ = app.delete_directory(&dir);
                }
                ConfirmMode::DeleteSource { path } => {
                    let path = path.clone();
                    app.confirm_delete = None;
                    if let Err(e) = app.delete_source_row(&path) {
                        app.set_status_message(format!("could not remove source: {e}"));
                    }
                }
                ConfirmMode::DeleteMarked { .. } => {
                    let _ = app.delete_marked();
                }
                ConfirmMode::DisposeWorktree { repo_root, path, dirty, .. } => {
                    let repo_root = repo_root.clone();
                    let path = path.clone();
                    let shown_dirty = *dirty;
                    app.dispose_worktree(&repo_root, &path, shown_dirty);
                }
            }
            false
        }
        KeyCode::Char('n') | KeyCode::Char('N') => {
            app.confirm_delete = None;
            false
        }
        // Ctrl-C is the panic button (quits the whole TUI) and must
        // stay reachable even though Cancel's default binding also
        // includes `C-c` — checked before the general Cancel-binding
        // arm below so a rebound Cancel can't swallow it.
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.cancelled = true;
            true
        }
        _ if is_cancel_key => {
            // User-configured Cancel
            // binding (default `Esc`,
            // configurable via
            // `key.cancel=...`). Closes
            // the dialog without
            // running the destructive
            // action.
            app.confirm_delete = None;
            false
        }
        _ => false,
    }
}

/// Key handler for the `%` (processes) mode signal-confirmation
/// dialog (`app.confirm_signal`). Hardcoded overlay-local keys, same
/// convention `handle_confirm_delete_key` uses (only `Cancel` is
/// looked up dynamically through the bindings table): `y`/`Y` sends
/// the currently-selected signal and reports success/failure via
/// `set_status_message` (no panics — a permission-denied kill is an
/// expected, not exceptional, outcome); `n`/`N`/Cancel dismisses
/// without signaling; `Tab`/`BackTab` cycle the signal without
/// confirming or cancelling — this is the outcome `ConfirmMode`'s
/// simpler y/n/cancel shape has no room for, which is why this
/// dialog uses its own parallel `confirm_signal` field instead of a
/// `ConfirmMode` variant (see `App::confirm_signal`'s doc comment).
fn handle_confirm_signal_key(app: &mut App, key: KeyEvent) -> bool {
    let is_cancel_key = is_cancel_key(&app.bindings, &key);
    match key.code {
        KeyCode::Char('y') | KeyCode::Char('Y') => {
            if let Some(s) = app.confirm_signal.take() {
                let result = app.send_signal(s.pid, s.signal.to_sysinfo());
                match result {
                    Ok(()) => app.set_status_message(format!(
                        "Sent {} to pid {} ({})",
                        s.signal.label(),
                        s.pid,
                        s.name
                    )),
                    Err(e) => app.set_status_message(format!(
                        "Failed to send {} to pid {}: {}",
                        s.signal.label(),
                        s.pid,
                        e
                    )),
                }
                // Re-snapshot the process list so the row the user just
                // signalled disappears (or, on a failed send, a row for
                // a process that had already exited does). Nothing else
                // on the idle run-loop path re-fetches `%` rows, so
                // without this the list only catches up the next time
                // the query text changes. Run for both outcomes — see
                // `refresh_processes_after_signal`.
                app.refresh_processes_after_signal();
            }
            false
        }
        KeyCode::Char('n') | KeyCode::Char('N') => {
            app.confirm_signal = None;
            false
        }
        // Ctrl-C is the panic button (quits the whole TUI) and must
        // stay reachable even though Cancel's default binding also
        // includes `C-c` — checked before the general Cancel-binding
        // arm below so a rebound Cancel can't swallow it.
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.cancelled = true;
            true
        }
        _ if is_cancel_key => {
            app.confirm_signal = None;
            false
        }
        KeyCode::Tab => {
            if let Some(s) = app.confirm_signal.as_mut() {
                s.signal = s.signal.next();
            }
            false
        }
        KeyCode::BackTab => {
            if let Some(s) = app.confirm_signal.as_mut() {
                s.signal = s.signal.prev();
            }
            false
        }
        _ => false,
    }
}

/// Key handler used while the help overlay is open. Returns `true`
/// only when the user aborts the whole TUI with Ctrl+C.
fn handle_help_view_key(app: &mut App, key: KeyEvent) -> bool {
    match key.code {
        // Ctrl-C is the panic button (quits the whole TUI) and must
        // stay reachable even though Cancel's default binding also
        // includes `C-c` — checked before the general Cancel-binding
        // arm below so a rebound Cancel can't swallow it.
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.cancelled = true;
            app.close_help();
            true
        }
        _ if is_cancel_key(&app.bindings, &key)
            || matches!(key.code, KeyCode::Enter | KeyCode::Char('q')) =>
        {
            app.close_help();
            false
        }
        KeyCode::Up => {
            if let Some(ref mut view) = app.help_view {
                view.scroll = view.scroll.saturating_sub(1);
            }
            false
        }
        KeyCode::Down => {
            if let Some(ref mut view) = app.help_view {
                view.scroll = view.scroll.saturating_add(1);
            }
            false
        }
        KeyCode::PageUp => {
            if let Some(ref mut view) = app.help_view {
                view.scroll = view.scroll.saturating_sub(10);
            }
            false
        }
        KeyCode::PageDown => {
            if let Some(ref mut view) = app.help_view {
                view.scroll = view.scroll.saturating_add(10);
            }
            false
        }
        KeyCode::Home => {
            if let Some(ref mut view) = app.help_view {
                view.scroll = 0;
            }
            false
        }
        KeyCode::End => {
            // Clamped on render. We just push the scroll forward so
            // the user can always reach the bottom.
            if let Some(ref mut view) = app.help_view {
                view.scroll = view.scroll.saturating_add(usize::MAX / 2);
            }
            false
        }
        _ => false,
    }
}

/// Key handler used while the prefix query-syntax help overlay is
/// open. Mirrors `handle_help_view_key` exactly (same Ctrl-C /
/// Cancel / scroll behavior); a separate function because it's
/// backed by a different `Option` field (`prefix_help_view`, not
/// `help_view`). Returns `true` only when the user aborts the whole
/// TUI with Ctrl+C.
fn handle_prefix_help_view_key(app: &mut App, key: KeyEvent) -> bool {
    match key.code {
        // Ctrl-C is the panic button (quits the whole TUI) and must
        // stay reachable even though Cancel's default binding also
        // includes `C-c` — checked before the general Cancel-binding
        // arm below so a rebound Cancel can't swallow it.
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.cancelled = true;
            app.close_prefix_help();
            true
        }
        _ if is_cancel_key(&app.bindings, &key)
            || matches!(key.code, KeyCode::Enter | KeyCode::Char('q')) =>
        {
            app.close_prefix_help();
            false
        }
        KeyCode::Up => {
            if let Some(ref mut view) = app.prefix_help_view {
                view.scroll = view.scroll.saturating_sub(1);
            }
            false
        }
        KeyCode::Down => {
            if let Some(ref mut view) = app.prefix_help_view {
                view.scroll = view.scroll.saturating_add(1);
            }
            false
        }
        KeyCode::PageUp => {
            if let Some(ref mut view) = app.prefix_help_view {
                view.scroll = view.scroll.saturating_sub(10);
            }
            false
        }
        KeyCode::PageDown => {
            if let Some(ref mut view) = app.prefix_help_view {
                view.scroll = view.scroll.saturating_add(10);
            }
            false
        }
        KeyCode::Home => {
            if let Some(ref mut view) = app.prefix_help_view {
                view.scroll = 0;
            }
            false
        }
        KeyCode::End => {
            // Clamped on render. We just push the scroll forward so
            // the user can always reach the bottom.
            if let Some(ref mut view) = app.prefix_help_view {
                view.scroll = view.scroll.saturating_add(usize::MAX / 2);
            }
            false
        }
        _ => false,
    }
}

/// Key handler used while viewing captured output. Returns `true` only
/// when the user aborts the whole TUI with Ctrl+C.
/// Result of handling a key event in the captured-output overlay.
enum OutputViewResult {
    /// Stay in the overlay and keep the loop running.
    Continue,
    /// Close the overlay and continue the main loop.
    Close,
}

/// Key handler used while the command palette is open. Mirrors
/// the help-overlay pattern but executes the highlighted action
/// instead of scrolling.
fn handle_command_menu_key(app: &mut App, key: KeyEvent) -> bool {
    // The palette closes only on
    // keys mapped to the user's
    // `Cancel` action. Looking it
    // up dynamically (rather than
    // hard-coding `Esc` / `q` /
    // `Q`) means:
    //
    // - If the user rebinds
    //   `key.cancel=F1` in their
    //   config, `F1` now closes
    //   the palette (and `Esc`
    //   no longer does — the
    //   rest of the TUI still
    //   honours the binding via
    //   `action_for_key`).
    // - The letter `q` is no
    //   longer special: it's
    //   just a printable
    //   character that types
    //   into the palette's
    //   filter box. Pressing it
    //   while typing a filter
    //   name like "quit" works
    //   instead of closing the
    //   palette out from under
    //   the user.
    // - Multi-key bindings
    //   (`key.cancel=Esc,F1`)
    //   all close the palette.
    // Ctrl-C is the panic button (quits the whole TUI) and must stay
    // reachable even though Cancel's default binding also includes
    // `C-c` — checked before the general Cancel-binding check below
    // so a rebound Cancel can't swallow it.
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        app.cancelled = true;
        app.close_command_menu();
        return true;
    }
    if is_cancel_key(&app.bindings, &key) {
        app.close_command_menu();
        return false;
    }

    // Capture a mutable borrow of the menu once so the closures
    // below can use it without conflicting with the immutable
    // borrow on `app`.
    let menu = match app.command_menu.as_mut() {
        Some(m) => m,
        None => return false,
    };

    match key.code {
        KeyCode::Enter => {
            // Run the highlighted action.
            let indices = menu.filtered_indices();
            if let Some(&idx) = indices.get(menu.selected) {
                let action = menu.actions[idx];
                // Record it as most-recently-used BEFORE closing —
                // move-to-front, deduplicated — so the next palette
                // open shows it at the top.
                app.command_menu_recent.retain(|a| *a != action);
                app.command_menu_recent.insert(0, action);
                // Close the palette BEFORE dispatching so the
                // action runs against the un-modified app state.
                app.close_command_menu();
                return dispatch_action(app, action);
            }
            // Empty list — just close the palette.
            app.close_command_menu();
            false
        }
        KeyCode::Up => {
            if menu.selected > 0 {
                menu.selected -= 1;
            }
            false
        }
        KeyCode::Down => {
            let n = menu.filtered_indices().len();
            if n > 0 && menu.selected + 1 < n {
                menu.selected += 1;
            }
            false
        }
        KeyCode::PageUp => {
            menu.selected = menu.selected.saturating_sub(5);
            menu.clamp_selection();
            false
        }
        KeyCode::PageDown => {
            let n = menu.filtered_indices().len();
            menu.selected = (menu.selected + 5).min(n.saturating_sub(1));
            false
        }
        KeyCode::Home => {
            menu.selected = 0;
            false
        }
        KeyCode::End => {
            let n = menu.filtered_indices().len();
            if n > 0 {
                menu.selected = n - 1;
            }
            false
        }
        KeyCode::Backspace => {
            if !menu.query.is_empty() {
                menu.touched = true;
                menu.query.pop();
                menu.clamp_selection();
            }
            false
        }
        KeyCode::Char(c) => {
            // Allow plain printable characters; ignore Ctrl/Alt
            // so we don't trigger accidental shortcuts.
            if !key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT)
            {
                if menu.query_prefilled_replacement_armed() {
                    menu.query.clear();
                }
                menu.touched = true;
                menu.query.push(c);
                menu.clamp_selection();
            }
            false
        }
        _ => false,
    }
}

impl CommandMenu {
    /// Internal helper: `true` when the user has just opened the
    /// palette and not yet typed anything, so the first character
    /// should replace any prefilled value rather than append.
    /// (We always start with an empty query, so this is currently
    /// a synonym for `!self.touched`, but keeping the indirection
    /// leaves room for future "last-used query" support.)
    fn query_prefilled_replacement_armed(&self) -> bool {
        !self.touched && !self.query.is_empty()
    }
}

/// Key handler for the theme picker. Up/Down (and the Ctrl-N /
/// Ctrl-P shortcuts that also drive the live cycling) move the
/// selection and immediately apply the new theme via
/// `install_palette`. Enter commits, Esc reverts to the original
/// theme, Home/End jump to the first/last entry.
/// Key handler for the tab-completion menu.
/// `Up` / `Down` / `Ctrl-N` / `Ctrl-P`
/// navigate the candidate list; `Enter`
/// commits the selected candidate
/// (replaces the original prefix with
/// the formatted completion); the user's
/// `Cancel` binding (e.g. `Esc` or
/// `Ctrl-C`) closes the menu without
/// changing the query.
fn handle_completion_menu_key(app: &mut App, key: KeyEvent) -> bool {
    // Dismiss on the user's `Cancel`
    // binding.
    // Ctrl-C is the panic button (quits the whole TUI) and must stay
    // reachable even though Cancel's default binding also includes
    // `C-c` — checked before the general Cancel-binding check below
    // so a rebound Cancel can't swallow it.
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        app.cancelled = true;
        app.close_completion_menu();
        return true;
    }
    if is_cancel_key(&app.bindings, &key) {
        app.close_completion_menu();
        return false;
    }

    match key.code {
        KeyCode::Enter => {
            // Commit the selected
            // candidate. Read the
            // menu fields, then close
            // it and apply the
            // replacement.
            let (replace_start_byte, replace_end_byte, replace_start_char, formatted) = {
                let Some(menu) = app.completion_menu.as_ref() else {
                    return false;
                };
                let formatted = menu.format_selected();
                (
                    menu.replace_start_byte,
                    menu.replace_end_byte,
                    menu.replace_start_char,
                    formatted,
                )
            };
            app.close_completion_menu();
            if !formatted.is_empty() {
                // Replace the
                // original prefix
                // range with the
                // formatted
                // completion. The
                // byte indices are
                // exact so the
                // replacement is
                // O(1) regardless
                // of how long the
                // prefix was.
                app.query
                    .replace_range(replace_start_byte..replace_end_byte, &formatted);
                let formatted_chars = formatted.chars().count();
                app.query_cursor = replace_start_char + formatted_chars;
                // Re-arm the search
                // debounce and
                // refresh so the
                // new query fires
                // its search
                // immediately.
                // Mirrors the
                // single-match
                // tab-completion
                // path.
                app.llm_touch();
                app.recompile_regex();
                app.refresh();
            }
            false
        }
        KeyCode::Up => {
            if let Some(menu) = app.completion_menu.as_mut()
                && menu.selected > 0
            {
                menu.selected -= 1;
            }
            false
        }
        KeyCode::Down => {
            if let Some(menu) = app.completion_menu.as_mut() {
                let n = menu.candidates.len();
                if n > 0 && menu.selected + 1 < n {
                    menu.selected += 1;
                }
            }
            false
        }
        KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            if let Some(menu) = app.completion_menu.as_mut() {
                let n = menu.candidates.len();
                if n > 0 && menu.selected + 1 < n {
                    menu.selected += 1;
                }
            }
            false
        }
        KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            if let Some(menu) = app.completion_menu.as_mut()
                && menu.selected > 0
            {
                menu.selected -= 1;
            }
            false
        }
        KeyCode::Char('j') => {
            if let Some(menu) = app.completion_menu.as_mut() {
                let n = menu.candidates.len();
                if n > 0 && menu.selected + 1 < n {
                    menu.selected += 1;
                }
            }
            false
        }
        KeyCode::Char('k') => {
            if let Some(menu) = app.completion_menu.as_mut()
                && menu.selected > 0
            {
                menu.selected -= 1;
            }
            false
        }
        KeyCode::Home => {
            if let Some(menu) = app.completion_menu.as_mut() {
                menu.selected = 0;
            }
            false
        }
        KeyCode::End => {
            if let Some(menu) = app.completion_menu.as_mut() {
                let n = menu.candidates.len();
                if n > 0 {
                    menu.selected = n - 1;
                }
            }
            false
        }
        _ => false,
    }
}

/// Key handler for the prefix picker. Up/Down
/// (and `j`/`k` / `Ctrl-N` / `Ctrl-P`) move
/// the selection; Enter commits (applies the
/// selected prefix); the user's `Cancel`
/// binding (e.g. Esc or Ctrl-C) dismisses the
/// picker without changing the query.
fn handle_prefix_picker_key(app: &mut App, key: KeyEvent) -> bool {
    // Dismiss on the user's `Cancel` binding.
    // Ctrl-C is the panic button (quits the whole TUI) and must stay
    // reachable even though Cancel's default binding also includes
    // `C-c` — checked before the general Cancel-binding check below
    // so a rebound Cancel can't swallow it.
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        app.cancelled = true;
        app.close_prefix_picker();
        return true;
    }
    if is_cancel_key(&app.bindings, &key) {
        app.close_prefix_picker();
        return false;
    }

    // Checked via the binding table (not a hardcoded `KeyCode::F(3)`)
    // so a user-rebound `key.prefix-help=...` still works here. The
    // picker's own `match` below only recognises a fixed set of
    // literal `KeyCode`s with an unconditional `_ => false` catch-all
    // — without this check, `PrefixHelp` would be silently swallowed
    // as a no-op instead of reaching `dispatch_action`, which is the
    // only place that knows how to resolve the highlighted row into
    // a `ModeKind` and open the overlay. Delegates to `dispatch_action`
    // rather than duplicating its picker-aware mode resolution here.
    if action_for_key(&app.bindings, &key, crate::tui::mode::active_mode(app)) == Some(Action::PrefixHelp) {
        return dispatch_action(app, Action::PrefixHelp);
    }

    // Capture a mutable borrow of the picker once.
    let picker = match app.prefix_picker.as_mut() {
        Some(p) => p,
        None => return false,
    };

    match key.code {
        KeyCode::Enter => {
            if let Some(opt) = picker.selected().copied() {
                let activate_only = picker.activate_only;
                app.close_prefix_picker();
                if activate_only {
                    app.apply_prefix_activate_only(opt.prefix);
                } else {
                    app.apply_prefix(opt.prefix);
                }
            } else {
                app.close_prefix_picker();
            }
            false
        }
        KeyCode::Up => {
            if picker.selected > 0 {
                picker.selected -= 1;
            }
            false
        }
        KeyCode::Down => {
            let n = picker.options.len();
            if n > 0 && picker.selected + 1 < n {
                picker.selected += 1;
            }
            false
        }
        KeyCode::PageUp => {
            picker.selected = picker.selected.saturating_sub(5);
            if picker.options.is_empty() {
                picker.selected = 0;
            } else if picker.selected >= picker.options.len() {
                picker.selected = picker.options.len() - 1;
            }
            false
        }
        KeyCode::PageDown => {
            let n = picker.options.len();
            picker.selected = (picker.selected + 5).min(n.saturating_sub(1));
            false
        }
        KeyCode::Home => {
            picker.selected = 0;
            false
        }
        KeyCode::End => {
            let n = picker.options.len();
            if n > 0 {
                picker.selected = n - 1;
            }
            false
        }
        KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            let n = picker.options.len();
            if n > 0 && picker.selected + 1 < n {
                picker.selected += 1;
            }
            false
        }
        KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            if picker.selected > 0 {
                picker.selected -= 1;
            }
            false
        }
        _ => false,
    }
}


fn handle_theme_picker_key(app: &mut App, key: KeyEvent) -> bool {
    // Ctrl-C is the panic button (quits the whole TUI) and is
    // checked before the general Cancel-binding check below, so a
    // rebound Cancel can't swallow it (Cancel's default binding
    // happens to include `C-c` too). Both revert the theme.
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        app.cancelled = true;
        app.close_theme_picker_revert();
        return true;
    }
    if is_cancel_key(&app.bindings, &key) {
        app.close_theme_picker_revert();
        return false;
    }

    // Enter commits the currently-highlighted theme. The live
    // preview is already in effect because we apply each move
    // immediately, so "commit" just means "close the overlay".
    if key.code == KeyCode::Enter {
        app.close_theme_picker_commit();
        return false;
    }

    // Backspace removes the last character from the search
    // query; the filtered list widens accordingly.
    if key.code == KeyCode::Backspace {
        if let Some(picker) = app.theme_picker.as_mut() {
            picker.backspace();
            app.theme = picker.current();
            install_palette(app.theme);
        }
        return false;
    }

    // Printable characters extend the search query. The
    // filtered list narrows live, matching the command-
    // palette UX.
    if !key.modifiers.contains(KeyModifiers::CONTROL)
        && !key.modifiers.contains(KeyModifiers::ALT)
        && let KeyCode::Char(c) = key.code
    {
        if let Some(picker) = app.theme_picker.as_mut() {
            picker.push_char(c);
            app.theme = picker.current();
            install_palette(app.theme);
        }
        return false;
    }

    // Determine the navigation delta. We treat the same keys as the
    // standalone cycling actions so muscle memory works either way:
    //   Down / C-n  -> next theme
    //   Up / C-p    -> previous theme
    //   Home        -> first theme (the manual "no theme" entry)
    //   End         -> last theme
    let delta: Option<isize> = match key.code {
        KeyCode::Down => Some(1),
        KeyCode::Up => Some(-1),
        KeyCode::PageDown => Some(5),
        KeyCode::PageUp => Some(-5),
        KeyCode::Home => {
            if let Some(picker) = app.theme_picker.as_mut() {
                picker.selected = 0;
                app.theme = picker.current();
                install_palette(app.theme);
            }
            return false;
        }
        KeyCode::End => {
            if let Some(picker) = app.theme_picker.as_mut() {
                picker.selected = picker.filtered().len().saturating_sub(1);
                app.theme = picker.current();
                install_palette(app.theme);
            }
            return false;
        }
        KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(1),
        KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => Some(-1),
        _ => None,
    };

    if let Some(delta) = delta
        && let Some(picker) = app.theme_picker.as_mut()
    {
        picker.move_by(delta);
        app.theme = picker.current();
        install_palette(app.theme);
    }
    false
}

/// Key handler for the `Action::KeyBindingsEditor` overlay. Three
/// sub-states live on one `KeyBindingsEditor` (see its doc comment in
/// `src/tui/state.rs`): browsing the filtered action list, capturing a
/// new key for the highlighted action, and — only reachable from
/// capturing — confirming a binding that collides with another action
/// whose scope can genuinely compete for it (`scopes_conflict`).
///
/// Each branch below re-borrows `app.key_bindings_editor` locally
/// rather than holding one borrow across the whole function, so the
/// branches that need `&mut App` (to call `commit_key_binding`/
/// `unbind_key_binding`, which also touch `app.bindings` and
/// `app.status_message`) don't fight the borrow checker — same
/// per-branch-local-borrow shape `handle_theme_picker_key` uses just
/// above.
fn handle_key_bindings_editor_key(app: &mut App, key: KeyEvent) -> bool {
    // Ctrl-C is the panic button everywhere in this TUI, checked before
    // anything else (including the sub-state branches below) so a
    // rebound Cancel can't swallow it.
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        app.cancelled = true;
        app.close_key_bindings_editor();
        return true;
    }

    // --- Conflict-confirmation sub-state ---
    if let Some((action, spec, other)) =
        app.key_bindings_editor.as_ref().and_then(|e| e.pending_conflict)
    {
        if matches!(key.code, KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y')) {
            app.commit_key_binding_over_conflict(action, spec, other);
            if let Some(editor) = app.key_bindings_editor.as_mut() {
                editor.capturing = None;
                editor.pending_conflict = None;
            }
            return false;
        }
        if is_cancel_key(&app.bindings, &key)
            || matches!(key.code, KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Backspace)
        {
            // Back out of the conflict prompt, not the whole capture —
            // the user gets another try at a different key rather than
            // losing their place and having to re-open the editor.
            if let Some(editor) = app.key_bindings_editor.as_mut() {
                editor.pending_conflict = None;
            }
        }
        // Any other key is ignored while the conflict prompt is up —
        // only y/Enter/n/Cancel/Backspace are meaningful answers.
        return false;
    }

    // --- Capture sub-state ---
    if let Some(action) = app.key_bindings_editor.as_ref().and_then(|e| e.capturing) {
        if is_cancel_key(&app.bindings, &key) {
            // Abort capture, back to browsing — no change made. Must be
            // checked before treating the keypress as a candidate
            // binding, or the user could give away their only way to
            // close the editor.
            if let Some(editor) = app.key_bindings_editor.as_mut() {
                editor.capturing = None;
            }
            return false;
        }
        let spec = KeySpec { code: key.code, modifiers: key.modifiers };
        // Scan every OTHER action currently holding this exact key —
        // not just the first one found — and flag the first one that
        // actually conflicts (`scopes_conflict`). A key can legitimately
        // be held by several disjoint-mode-scoped actions at once; if
        // the FIRST holder found happens to be one of those, but a
        // LATER holder genuinely conflicts (same scope / overlapping
        // modes), that real conflict must still surface.
        let conflict = ALL_ACTIONS.iter().copied().filter(|&other| {
            other != action
                && app
                    .bindings
                    .specs(other)
                    .iter()
                    .any(|s| s.code == spec.code && s.modifiers == spec.modifiers)
        }).find(|&other| scopes_conflict(action.scope(), other.scope()));
        match conflict {
            Some(other) => {
                if let Some(editor) = app.key_bindings_editor.as_mut() {
                    editor.pending_conflict = Some((action, spec, other));
                }
            }
            // No other action holds this key, or every action that does
            // is scoped to a disjoint prefix mode (`scopes_conflict` is
            // false for all of them) — the tiered `action_for_key`
            // resolution already makes that case unambiguous, so
            // there's nothing to warn about; commit straight away.
            None => {
                app.commit_key_binding(action, spec);
                if let Some(editor) = app.key_bindings_editor.as_mut() {
                    editor.capturing = None;
                }
            }
        }
        return false;
    }

    // --- Browse sub-state ---
    if is_cancel_key(&app.bindings, &key) {
        app.close_key_bindings_editor();
        return false;
    }
    if key.code == KeyCode::Enter {
        let action = app.key_bindings_editor.as_ref().and_then(|editor| {
            let indices = editor.filtered_indices();
            indices.get(editor.selected).map(|&idx| ALL_ACTIONS[idx])
        });
        if let Some(action) = action
            && let Some(editor) = app.key_bindings_editor.as_mut()
        {
            editor.capturing = Some(action);
        }
        return false;
    }
    if key.code == KeyCode::Delete {
        let action = app.key_bindings_editor.as_ref().and_then(|editor| {
            let indices = editor.filtered_indices();
            indices.get(editor.selected).map(|&idx| ALL_ACTIONS[idx])
        });
        if let Some(action) = action {
            app.unbind_key_binding(action);
        }
        return false;
    }
    if key.code == KeyCode::Backspace {
        if let Some(editor) = app.key_bindings_editor.as_mut()
            && !editor.query.is_empty()
        {
            editor.query.pop();
            editor.clamp_selection();
        }
        return false;
    }
    if !key.modifiers.contains(KeyModifiers::CONTROL)
        && !key.modifiers.contains(KeyModifiers::ALT)
        && let KeyCode::Char(c) = key.code
    {
        if let Some(editor) = app.key_bindings_editor.as_mut() {
            editor.query.push(c);
            editor.clamp_selection();
        }
        return false;
    }
    if let Some(editor) = app.key_bindings_editor.as_mut() {
        match key.code {
            KeyCode::Up => {
                if editor.selected > 0 {
                    editor.selected -= 1;
                }
            }
            KeyCode::Down => {
                let n = editor.filtered_indices().len();
                if n > 0 && editor.selected + 1 < n {
                    editor.selected += 1;
                }
            }
            KeyCode::PageUp => {
                editor.selected = editor.selected.saturating_sub(5);
                editor.clamp_selection();
            }
            KeyCode::PageDown => {
                let n = editor.filtered_indices().len();
                editor.selected = (editor.selected + 5).min(n.saturating_sub(1));
            }
            KeyCode::Home => {
                editor.selected = 0;
            }
            KeyCode::End => {
                let n = editor.filtered_indices().len();
                if n > 0 {
                    editor.selected = n - 1;
                }
            }
            _ => {}
        }
    }
    false
}

/// Key handler used while viewing captured output. Returns a result
/// describing what the run loop should do next.
fn handle_output_view_key(app: &mut App, key: KeyEvent, page_size: usize) -> OutputViewResult {
    // Helper to compute the max valid scroll offset.
    let max_scroll = |text: &str| -> usize {
        let total = text.lines().count();
        total.saturating_sub(page_size.max(1))
    };

    // The output view closes only
    // on the user's `Cancel`
    // binding (default `Esc`,
    // configurable via
    // `key.cancel=...`) or on
    // the toggle key that opened
    // it (`Action::ShowOutput`,
    // default `Ctrl+L`). This
    // matches every other
    // sub-window (command
    // palette, help, question,
    // theme picker, confirm
    // delete, describe, correct)
    // and keeps the title's
    // close hint in sync with
    // the actual keys. `q` and
    // `Enter` no longer close
    // here — `q` was previously
    // a hardcoded "close"
    // affordance that swallowed
    // any `q` the user typed
    // looking for output
    // containing "quit" or
    // "query"; `Enter` had no
    // meaningful meaning in a
    // read-only view. `Ctrl+C`
    // still closes *and* aborts
    // the TUI session, mirroring
    // the convention used
    // elsewhere.
    let is_cancel_key = is_cancel_key(&app.bindings, &key);
    let is_toggle_key = action_for_key(&app.bindings, &key, crate::tui::mode::ModeKind::History) == Some(Action::ShowOutput);
    let is_close = is_cancel_key || is_toggle_key;
    match key.code {
        // Ctrl-C is the panic button (quits the whole TUI) and must
        // stay reachable even though Cancel's default binding also
        // includes `C-c` — checked before the general close-key arm
        // below so a rebound Cancel can't swallow it.
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.cancelled = true;
            app.close_output_view();
            OutputViewResult::Close
        }
        _ if is_close => {
            // The runner loop at the
            // top level ignores the
            // `OutputViewResult` for
            // the Close case (it
            // only watches for
            // `selection.is_some()` to
            // exit the TUI on the
            // edit-comment path), so
            // we have to actually
            // close the view here.
            // The previous version
            // forgot this too — the
            // Esc/q/Enter close keys
            // silently did nothing
            // because they returned
            // `Close` without
            // mutating `app.output_view`.
            app.close_output_view();
            OutputViewResult::Close
        }
        KeyCode::Char('e') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            // Write the captured output to a temporary file and stage
            // the editor invocation as the next "selection". The TUI
            // will exit normally, printing the editor command on
            // stdout, and the parent shell runs it like any other
            // command. This avoids all TUI terminal-mode juggling.
            if let Some(ref view) = app.output_view {
                let path = std::env::temp_dir().join(format!(
                    "smarthistory-output-{}.txt",
                    generate_tui_pane_id()
                ));
                if std::fs::write(&path, &view.text).is_ok() {
                    let editor = std::env::var("EDITOR")
                        .ok()
                        .filter(|e| !e.is_empty())
                        .unwrap_or_else(|| "vi".to_string());
                    let cmd = format!("{} {}", editor, path.display());
                    app.select_for_editor(cmd);
                    return OutputViewResult::Close;
                }
            }
            OutputViewResult::Continue
        }
        KeyCode::Up | KeyCode::Char('k') => {
            if let Some(ref mut view) = app.output_view {
                view.scroll = view.scroll.saturating_sub(1);
            }
            OutputViewResult::Continue
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if let Some(ref mut view) = app.output_view {
                let max = max_scroll(&view.text);
                view.scroll = (view.scroll + 1).min(max);
            }
            OutputViewResult::Continue
        }
        KeyCode::PageUp | KeyCode::Char('K') => {
            if let Some(ref mut view) = app.output_view {
                view.scroll = view.scroll.saturating_sub(page_size.max(1));
            }
            OutputViewResult::Continue
        }
        KeyCode::PageDown | KeyCode::Char('J') => {
            if let Some(ref mut view) = app.output_view {
                let max = max_scroll(&view.text);
                view.scroll = (view.scroll + page_size.max(1)).min(max);
            }
            OutputViewResult::Continue
        }
        KeyCode::Home => {
            if let Some(ref mut view) = app.output_view {
                view.scroll = 0;
            }
            OutputViewResult::Continue
        }
        KeyCode::End => {
            if let Some(ref mut view) = app.output_view {
                view.scroll = max_scroll(&view.text);
            }
            OutputViewResult::Continue
        }
        _ => OutputViewResult::Continue,
    }
}

/// Key handler for the LLM "describe" overlay.
///
/// The shape mirrors the captured-output handler
/// (`handle_output_view_key`) but the action set is
/// smaller: there's no "open in editor" or "open
/// in pager" — the describe overlay is purely a
/// read-only viewer for a short piece of prose.
///
/// Close keys: `Esc`, `Enter`, `q`, `Ctrl-C`,
/// `Ctrl-K` (re-pressing the action that opened the
/// overlay is a natural way to dismiss it). Scroll
/// keys: `Up` / `Down` for one line, `PageUp` /
/// `PageDown` for a page, `Home` / `End` for the
/// extremes.
///
/// Returns `true` only when the user aborts the
/// whole TUI with `Ctrl-C` (matching the convention
/// used by the other overlay handlers). The overlay
/// itself is closed by mutating `app.describe_view`
/// directly here; the run loop's overlay check
/// (`app.is_describe_viewing()`) takes care of the
/// dispatch fall-through.
fn handle_describe_view_key(app: &mut App, key: KeyEvent, page_size: usize) -> bool {
    // Compute the max valid scroll offset for the
    // current description text. Most responses are
    // short and fit on a single screen, in which
    // case `max_scroll` returns 0 and Up/PageUp
    // are no-ops.
    let max_scroll = |text: &str| -> usize {
        let total = text.lines().count();
        total.saturating_sub(page_size.max(1))
    };
    // The dedicated Ctrl-C abort check runs before the general
    // Cancel-binding check below: Ctrl-C is always the panic button
    // that quits the whole TUI, regardless of what the user has
    // `key.cancel=...` bound to (Cancel's own default binding
    // happens to include `C-c`, but that must not let a rebound
    // Cancel silently swallow the panic button here).
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        app.cancelled = true;
        app.close_describe();
        return true;
    }
    let is_close = is_cancel_key(&app.bindings, &key)
        || matches!(key.code, KeyCode::Enter | KeyCode::Char('q'))
        || (key.code == KeyCode::Char('k') && key.modifiers.contains(KeyModifiers::CONTROL));
    if is_close {
        app.close_describe();
        return false;
    }
    match key.code {
        KeyCode::Up => {
            if let Some(ref mut view) = app.describe_view {
                view.scroll = view.scroll.saturating_sub(1);
            }
        }
        KeyCode::Down => {
            if let Some(ref mut view) = app.describe_view {
                let max = view.text.lines().count().saturating_sub(page_size.max(1));
                view.scroll = (view.scroll + 1).min(max);
            }
        }
        KeyCode::PageUp => {
            if let Some(ref mut view) = app.describe_view {
                view.scroll = view.scroll.saturating_sub(page_size.max(1));
            }
        }
        KeyCode::PageDown => {
            if let Some(ref mut view) = app.describe_view {
                let max = view.text.lines().count().saturating_sub(page_size.max(1));
                view.scroll = (view.scroll + page_size.max(1)).min(max);
            }
        }
        KeyCode::Home => {
            if let Some(ref mut view) = app.describe_view {
                view.scroll = 0;
            }
        }
        KeyCode::End => {
            if let Some(ref mut view) = app.describe_view {
                view.scroll = max_scroll(&view.text);
            }
        }
        _ => {}
    }
    false
}


/// Key handler for the LLM "correct" modal overlay.
///
/// The action set is smaller than the describe
/// overlay: there are no scroll keys (the corrected
/// command is a single line of text, so scrolling
/// doesn't apply) and the only meaningful inputs
/// are:
///
/// - `Enter` — accept. Stages the corrected
///   command (inserts it into history with the
///   original as the comment) and returns `true`
///   so the run loop exits. The parent shell
///   then runs the corrected command.
/// - The user's `Cancel` binding (default `Esc`) / `q` — cancel.
///   Closes the overlay, returns `false` so the TUI stays open
///   with the user's original list state intact.
/// - `Ctrl-C` — abort the entire TUI (mirrors the
///   other overlay handlers' convention). Sets
///   `cancelled = true` and returns `true` so the
///   run loop exits.
fn handle_correct_view_key(app: &mut App, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Enter => {
            // Accept: stage the corrected command
            // and let the run loop exit. The status
            // message set inside `accept_corrected_command`
            // is the last thing the user sees
            // before the TUI tears down.
            app.accept_corrected_command();
            true
        }
        // Ctrl-C is the panic button (quits the whole TUI) and must
        // stay reachable even though Cancel's default binding also
        // includes `C-c` — checked before the general Cancel-binding
        // arm below so a rebound Cancel can't swallow it.
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.cancelled = true;
            app.close_correct();
            true
        }
        _ if is_cancel_key(&app.bindings, &key) || key.code == KeyCode::Char('q') => {
            app.close_correct();
            false
        }
        // All other keys are no-ops. The user can
        // only accept or cancel; we don't expose
        // the corrected command for editing in
        // this overlay (the LLM's output is the
        // proposal, the user either takes it or
        // leaves it). If the user wants to edit
        // the corrected command, they can press
        // `Esc` to cancel, then `Left`/`Right` on
        // the original row to prefill the line
        // editor, and edit there.
        _ => false,
    }
}

/// Parse one line of
/// `tmux list-windows -a -F
/// '#{pane_id} |
///  #{pane_current_path} |
///  active:#{window_active}
///  | Layout:
///  #{window_layout}'`
/// output into a
/// `TmuxWindowInfo`. Returns
/// `None` if the line is
/// malformed, the active flag
/// isn't `1`, or any required
/// field is empty.
///
/// **Why a 4-field format**:
/// the user's request was
/// specifically the format
/// `tmux list-windows -a -F
/// "#{pane_id} |
///  #{pane_current_path}
///  | active:#{window_active}
///  | Layout:
///  #{window_layout}" |
/// grep "active:1"`. We don't
/// pipe through `grep` (a second
/// subprocess) — we read all
/// lines and filter in-process.
/// The `active:1` filter has
/// to be a substring match on
/// the third field, with the
/// `active:` prefix and
/// exactly one character (`0`
/// or `1`) following. The
/// `|` separator is preserved
/// because tmux lets session
/// names contain spaces and
/// reserves `:`, `,`, `;`,
/// `\`, ` ` as field separators
/// in some commands; `|` is
/// safe in all current
/// formats.
///
/// **A subtle bug we hit
/// during development**: tmux
/// format strings use
/// `#`-prefixed placeholders
/// (`#S`, `#{pane_current_path}`),
/// with **the `#` always
/// required**. Writing
/// `"{S}"` instead of `"#S"`
/// silently renders an empty
/// first column, then any
/// strict parser that skips
/// empty fields throws the
/// whole line away. The
/// `FORMAT` constant in
/// `fetch_tmux_windows` is
/// tested by
/// `tmux list-windows -a -F`;
/// the regression test below
/// pins the correct format.
/// Build the home-prefix list
/// used by both
/// `directory_tmux_pane_id`
/// and `fetch_directories`.
/// Returns `$HOME` followed by `cfg`'s `homemap=...`
/// entries, sorted longest-first so the most-specific
/// home wins. Same convention as `shorten_home_path` /
/// `expand_home_with_config`.
///
/// Takes `cfg` by reference rather than calling
/// `Config::load()` itself — the two production call
/// sites (`run_tui_to_stdout`, `run_check`) already have
/// a loaded `Config` in scope and pass it in, and `App::new`
/// takes the result as a plain `Vec<String>` parameter
/// rather than computing it internally. This used to load
/// `Config` (and therefore read `~/.config/smarthistory/config`
/// off disk) from inside the `App` constructor itself,
/// which every test that builds an `App` — i.e. nearly the
/// whole suite — triggered unconditionally, making test
/// output depend on whatever `homemap=` the machine running
/// the tests happens to have configured. Test helpers now
/// pass an empty `Vec` by default (a hermetic, machine-
/// independent home list) and the handful of tests that
/// need specific entries set `app.home_list` directly.
fn build_home_list(cfg: &Config) -> Vec<String> {
    let mut homes: Vec<String> = std::iter::once(std::env::var("HOME").unwrap_or_default())
        .chain(
            cfg.home_map()
                .iter()
                .filter_map(|p| p.to_str().map(str::to_string)),
        )
        .filter(|s| !s.is_empty())
        .collect();
    homes.sort_by_key(|s| std::cmp::Reverse(s.len()));
    homes
}

/// Write a debug line to
/// `~/.local/cache/smarthistory/tmux-filter-debug.log`
/// when the
/// `SMARTHISTORY_DEBUG_TMUX`
/// env var is set. The TUI
/// renders to stderr (so
/// `eprintln!` output is
/// *absorbed* by the TUI's
/// render path and never
/// reaches the user's
/// terminal), so we use a
/// dedicated log file
/// instead. The user can
/// `tail -f` the file from
/// another terminal to see
/// which tmux panes are
/// being filtered / kept
/// and why.
///
/// `message` already
/// contains the pane id and
/// the rejected
/// `pane_current_path`.
/// This helper only adds a
/// timestamp and the
/// `[smarthistory]` prefix.
/// Best-effort: any I/O
/// error is silently
/// ignored (the debug log
/// is non-critical).
fn tmux_filter_debug_log(message: &str) {
    if std::env::var("SMARTHISTORY_DEBUG_TMUX").is_err() {
        return;
    }
    let home = match std::env::var("HOME") {
        Ok(h) => h,
        Err(_) => return,
    };
    let path = std::path::Path::new(&home)
        .join(".local")
        .join("cache")
        .join("smarthistory")
        .join("tmux-filter-debug.log");
    // Create the parent dir
    // in case the user has
    // never run the TUI
    // before (the cache dir
    // is normally created by
    // the history-recording
    // path, but the tmux
    // filter logs early in
    // App construction and
    // may run before any
    // history is written).
    let _ = std::fs::create_dir_all(path.parent().unwrap_or(std::path::Path::new(".")));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = format!("[{}] [smarthistory] {}\n", now, message);
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
}

/// Mirror of
/// `tmux_filter_debug_log`
/// for the herdr
/// multiplexer. Activated
/// by `SMARTHISTORY_DEBUG_HERDR=1` in
/// the environment. Writes
/// to
/// `~/.local/cache/smarthistory/herdr-snapshot-debug.log`
/// so the user can `tail -f`
/// it from a separate
/// terminal to see what
/// `herdr pane list` /
/// `herdr workspace list`
/// actually return when
/// the TUI is running — in
/// particular when the TUI
/// is itself a herdr
/// popup. The popup case
/// is a known sharp edge
/// (herdr may or may not
/// return data for the
/// popup pane itself
/// depending on the
/// version, and the
/// parsing layers in
/// `src/multiplexer.rs`
/// silently drop panes
/// without a `cwd`),
/// so a dedicated log
/// file is the right
/// debugging tool.
pub(crate) fn herdr_snapshot_debug_log(message: &str) {
    if std::env::var("SMARTHISTORY_DEBUG_HERDR").is_err() {
        return;
    }
    let home = match std::env::var("HOME") {
        Ok(h) => h,
        Err(_) => return,
    };
    let path = std::path::Path::new(&home)
        .join(".local")
        .join("cache")
        .join("smarthistory")
        .join("herdr-snapshot-debug.log");
    let _ = std::fs::create_dir_all(path.parent().unwrap_or(std::path::Path::new(".")));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = format!("[{}] [smarthistory] {}\n", now, message);
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
}

/// Elapsed time worth logging via `perf_debug_log` — below this,
/// per-frame/per-key jitter is noise, not a responsiveness problem
/// worth capturing.
pub(crate) const PERF_LOG_THRESHOLD_MS: u128 = 30;

/// Debug-log helper for investigating reported segments-mode
/// responsiveness issues: typing a multi-word query, and separately
/// navigating/selecting a result, can make the whole TUI stall.
/// Gated behind `SMARTHISTORY_DEBUG_PERF` — same env-gated file-log
/// pattern as `herdr_snapshot_debug_log`, since this is a diagnostic
/// tool for one reported issue rather than a permanent logging
/// feature. Callers only log once elapsed time crosses
/// `PERF_LOG_THRESHOLD_MS`, so a normal session produces an empty
/// (or near-empty) file; only the actual stalls show up. Writes to
/// `~/.local/cache/smarthistory/perf-debug.log`, millisecond epoch
/// timestamps (finer-grained than `herdr_snapshot_debug_log`'s
/// second resolution, needed to compare sub-frame timings).
pub(crate) fn perf_debug_log(message: &str) {
    if std::env::var("SMARTHISTORY_DEBUG_PERF").is_err() {
        return;
    }
    let home = match std::env::var("HOME") {
        Ok(h) => h,
        Err(_) => return,
    };
    let path = std::path::Path::new(&home)
        .join(".local")
        .join("cache")
        .join("smarthistory")
        .join("perf-debug.log");
    let _ = std::fs::create_dir_all(path.parent().unwrap_or(std::path::Path::new(".")));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let line = format!("[{}] {}\n", now, message);
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
}

/// Debug-log helper for investigating a reported "key bindings
/// changed without editing them" issue. Every actual write to the
/// config file's `key.*` lines goes through
/// `write_key_binding_to_config` — logging every call here, gated
/// behind `SMARTHISTORY_DEBUG_KEYBINDINGS`, turns "I have the
/// impression bindings changed" into hard evidence: either the log
/// shows an unexpected write (a real bug to chase down) or it stays
/// empty across a session where the user nonetheless sees a changed
/// binding, which would point at binding lookup/parsing instead of
/// writing. Writes to
/// `~/.local/cache/smarthistory/keybindings-debug.log`.
pub(crate) fn keybinding_debug_log(message: &str) {
    if std::env::var("SMARTHISTORY_DEBUG_KEYBINDINGS").is_err() {
        return;
    }
    let home = match std::env::var("HOME") {
        Ok(h) => h,
        Err(_) => return,
    };
    let path = std::path::Path::new(&home)
        .join(".local")
        .join("cache")
        .join("smarthistory")
        .join("keybindings-debug.log");
    let _ = std::fs::create_dir_all(path.parent().unwrap_or(std::path::Path::new(".")));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = format!("[{}] {}\n", now, message);
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
}

/// Walk every
/// `sessiondirs=...` config
/// entry recursively and
/// return the union of all
/// subdirectories found.
/// Used to populate
/// `App::session_subdirs`
/// at construction time.
///
/// Multiple `sessiondirs=`
/// entries are allowed;
/// each is walked
/// independently. A
/// non-existent or
/// unreadable root is
/// silently skipped (a
/// walker that errors would
/// fail the whole TUI
/// startup on a missing
/// mount). The result is
/// deduplicated: a
/// subdirectory that lives
/// under two sessiondirs
/// roots (e.g.
/// `sessiondirs=/Users/har`
/// and
/// `sessiondirs=/Users/har/work`)
/// appears once in the
/// output. Dedup is on
/// canonical paths so
/// symlinks that point to
/// the same physical dir
/// also collapse to one
/// entry.
///
/// Same per-TUI-session-static contract as `build_home_list`:
/// the list is read once at App construction; the user has to
/// restart the TUI for config changes to take effect. Also
/// takes `cfg` by reference rather than calling `Config::load()`
/// itself, for the same test-isolation reason documented on
/// `build_home_list` — this does a REAL recursive filesystem
/// walk of every `sessiondirs=` root, which every test that
/// built an `App` used to trigger unconditionally against
/// whatever `sessiondirs` the machine running the tests
/// happened to have configured.
fn build_session_subdirs(cfg: &Config) -> Vec<std::path::PathBuf> {
    let mut out: Vec<std::path::PathBuf> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for root in cfg.session_dirs() {
        for sub in crate::util::walk_subdirectories(root) {
            // Dedup on
            // canonical
            // path so a
            // symlink
            // and the
            // real path
            // it points
            // to don't
            // produce
            // two rows.
            let key = std::fs::canonicalize(&sub)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|_| sub.to_string_lossy().into_owned());
            if seen.insert(key) {
                out.push(sub);
            }
        }
    }
    out
}

#[allow(dead_code)]
fn parse_tmux_pane_line(line: &str) -> Option<TmuxWindowInfo> {
    // The directory / panes
    // TUI no longer parses
    // raw `tmux list-windows`
    // output here — the
    // configured backend
    // (tmux or herdr) owns
    // the snapshot and the
    // parsing. This helper
    // is retained for unit
    // tests (the
    // `parse_tmux_pane_line_*`
    // tests in the test
    // module still exercise
    // the parsing logic) and
    // as documentation of the
    // tmux format.
    //
    // `split('|')` with trim
    // on each field. Four
    // fields, no quoting, no
    // escaping — `|` is the
    // format separator and
    // never appears inside
    // any of the four fields
    // in real-world tmux
    // output.
    let parts: Vec<&str> = line.split('|').map(str::trim).collect();
    if parts.len() != 4 {
        return None;
    }
    let pane_id = parts[0];
    let path_raw = parts[1];
    let active_field = parts[2];
    let _layout = parts[3];
    // Active-flag check. The
    // `active:` prefix is
    // literal in the format
    // string; the value is
    // either `0` or `1`. We
    // require exactly `1` to
    // match the user's
    // `grep "active:1"` filter,
    // which gives "currently
    // visible" — i.e. the
    // window the user is
    // looking at. `0` (inactive
    // windows) is filtered out
    // so the directories view
    // doesn't mark dirs the
    // user isn't actually using
    // right now.
    if active_field != "active:1" {
        return None;
    }
    if pane_id.is_empty() {
        return None;
    }
    let path = crate::util::canonicalize_directory(path_raw);
    if path.is_empty() {
        return None;
    }
    Some(TmuxWindowInfo {
        pane_id: pane_id.to_string(),
        path,
        // The legacy 4-field
        // format doesn't carry
        // the foreground
        // command or the
        // session name, so
        // both are empty.
        // Real-world snapshots
        // (populated by
        // `fetch_tmux_windows`
        // via the configured
        // backend) carry both
        // — the legacy
        // helper is only
        // exercised by
        // `parse_tmux_pane_line_*`
        // tests.
        current_command: String::new(),
        workspace_label: String::new(),
    })
}

/// A short random ID used in temp file names.
fn generate_tui_pane_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:x}", nanos)
}

/// Key handler used while editing a comment. Returns `true` only when
/// the user aborts the whole TUI with Ctrl+C.
fn handle_comment_edit_key(app: &mut App, key: KeyEvent) -> bool {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('c') => {
                app.cancelled = true;
                return true;
            }
            KeyCode::Char('u') => {
                app.clear_query();
                return false;
            }
            KeyCode::Char('w') => {
                // Same shortcut as the main TUI:
                // delete one word backward from the
                // cursor in the comment buffer.
                // `delete_word_backward` already
                // routes to the comment-edit
                // buffer when one is open, so we
                // can call it directly.
                app.delete_word_backward();
                return false;
            }
            _ => return false,
        }
    }

    if is_cancel_key(&app.bindings, &key) {
        app.cancel_comment_edit();
        return false;
    }
    match key.code {
        KeyCode::Enter => {
            let _ = app.save_comment_edit();
            false
        }
        KeyCode::Backspace => {
            app.backspace();
            false
        }
        KeyCode::Char(c) => {
            app.push_char(c);
            false
        }
        _ => false,
    }
}

/// Input handling for the multi-line note/todo compose overlay
/// (`Action::ComposeNoteEntry`). Unlike every other text-input
/// overlay in the TUI, `Enter` inserts a newline here rather
/// than committing — `Ctrl-S` is the dedicated submit key
/// instead. `Ctrl-Enter`/`Alt-Enter` were considered for
/// "submit" but rejected: like the `S-Return` case documented
/// on `Action::SmartOpen`'s default key, many terminals can't
/// reliably distinguish a modified Enter from plain Enter
/// without the kitty keyboard protocol, and `Ctrl-S` is a
/// single-byte ASCII control char every terminal emits
/// reliably.
fn handle_note_compose_key(app: &mut App, key: KeyEvent) -> bool {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('c') => {
                app.cancelled = true;
                return true;
            }
            KeyCode::Char('s') => {
                return app.note_compose_submit();
            }
            KeyCode::Char('u') => {
                app.note_compose_clear();
                return false;
            }
            KeyCode::Char('w') => {
                app.note_compose_delete_word_backward();
                return false;
            }
            _ => return false,
        }
    }

    if is_cancel_key(&app.bindings, &key) {
        app.note_compose_cancel();
        return false;
    }
    match key.code {
        KeyCode::Enter => {
            app.note_compose_push_char('\n');
            false
        }
        KeyCode::Backspace => {
            app.note_compose_backspace();
            false
        }
        KeyCode::Left => {
            app.note_compose_move_left();
            false
        }
        KeyCode::Right => {
            app.note_compose_move_right();
            false
        }
        KeyCode::Char(c) => {
            app.note_compose_push_char(c);
            false
        }
        _ => false,
    }
}

/// Key handler for the create-note dialog's "save or drop?"
/// confirmation overlay (`dialog.confirm_discard == true`), shown by
/// `Esc`/`Ctrl-C` in the main dialog when either field has unsaved
/// text instead of closing immediately (see
/// `App::note_create_confirm_discard_if_dirty`). Takes over the
/// dialog's keymap while showing, same layering
/// `handle_note_create_completion_key` uses for the inline
/// completion menu.
///
/// - `Enter` is the **default** action (the dialog opens with it
///   already the implied choice, per how this was specified) and
///   saves — same as `Ctrl-S` in the main dialog.
/// - `d` / `D` drops the note (discards it, same as
///   `note_create_cancel`).
/// - The configured Cancel binding (default `Esc`) is the SAFE
///   choice, consistent with every other confirmation in the TUI
///   (e.g. `handle_confirm_delete_key`'s Cancel never deletes): it
///   backs out of the confirmation WITHOUT discarding anything,
///   clearing `confirm_discard` so the user lands back in the main
///   dialog with their text intact.
/// - `Ctrl-C` is the panic button, matching
///   `handle_confirm_delete_key`'s Ctrl-C: it force-quits the whole
///   TUI immediately without saving, bypassing the confirmation
///   entirely.
/// - Any other key is ignored, so a stray keypress can't discard
///   data by accident.
fn handle_note_create_confirm_key(app: &mut App, key: KeyEvent) -> bool {
    let is_cancel_key = is_cancel_key(&app.bindings, &key);
    match key.code {
        KeyCode::Enter => app.note_create_submit(),
        KeyCode::Char('d') | KeyCode::Char('D') => {
            app.note_create_cancel();
            false
        }
        KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.cancelled = true;
            true
        }
        _ if is_cancel_key => {
            if let Some(ref mut dialog) = app.note_create {
                dialog.confirm_discard = false;
            }
            false
        }
        _ => false,
    }
}

/// Key handler for the
/// `create-note` dialog
/// (the rich, two-field
/// Title + Content
/// composer). Routing
/// rules:
///
/// - `Ctrl-S` submits
///   (calls
///   `note_create_submit`).
/// - `Ctrl-C` / `Esc`
///   cancel — but if
///   either field has
///   unsaved text, opens
///   a "save or drop?"
///   confirmation first
///   instead of closing
///   immediately; see
///   `App::note_create_confirm_discard_if_dirty`.
/// - `Ctrl-A` selects
///   the whole active
///   field; while
///   selected, `Ctrl-C`
///   yanks it to the
///   clipboard instead of
///   cancelling and
///   `Backspace` deletes
///   the whole field
///   instead of one
///   character — see the
///   guard at the top of
///   this function.
/// - `Ctrl-U` clears
///   the active field.
/// - `Ctrl-W` deletes
///   the previous word.
/// - `Tab` toggles
///   between Title and
///   Content (the user
///   described the
///   field-switching
///   behavior as
///   "Tab to next field"
///   in
///   `/tmp/notes.md`,
///   which is what
///   `Tab` does in
///   every other
///   two-field dialog
///   in the TUI).
/// - `Backspace` /
///   `Left` / `Right`
///   edit the active
///   field. `Up` / `Down`
///   move a line at a
///   time within Content
///   (preserving column;
///   a no-op in Title,
///   which is always one
///   line) — see
///   `App::note_create_move_up`/`_down`.
///   They do NOT cross
///   into the other
///   field; `Tab` is the
///   only way to switch
///   fields.
/// - `Enter` inserts
///   a newline in
///   the Content
///   field; in the
///   Title field
///   (single-line) it's
///   silently dropped
///   (handled by
///   `note_create_push_char`,
///   so we don't
///   need a special
///   case here).
/// - Printable chars
///   go into the
///   active field.
///
/// Returns `true` when
/// the keypress commits
/// the dialog (`Ctrl-S`),
/// or cancels it
/// (`Esc` / `Ctrl-C`),
/// in which case the
/// run loop should
/// exit the TUI. All
/// other keys return
/// `false` and the dialog
/// stays open.
fn handle_note_create_key(app: &mut App, key: KeyEvent) -> bool {
    // While a field is fully selected (`Ctrl-A` — see
    // `App::note_create_select_all`), `Ctrl-C` yanks the selected
    // text to the clipboard instead of cancelling the dialog, and
    // `Backspace` deletes the whole field instead of one character
    // — the usual "select all, then act on the selection" text-
    // editor convention. Any other key drops the selection (so a
    // stale "everything is selected" state doesn't linger once the
    // user starts typing or navigating again) and falls through to
    // its normal handling below.
    if app.note_create.as_ref().map(|d| d.select_all).unwrap_or(false) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            app.note_create_yank_selected();
            return false;
        }
        if !key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Backspace {
            app.note_create_clear();
            if let Some(dialog) = app.note_create.as_mut() {
                dialog.select_all = false;
            }
            return false;
        }
        if let Some(dialog) = app.note_create.as_mut() {
            dialog.select_all = false;
        }
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('c') => {
                if app.note_create_confirm_discard_if_dirty() {
                    return false;
                }
                app.note_create_cancel();
                app.cancelled = true;
                return true;
            }
            KeyCode::Char('a') => {
                // Select the whole active field (Title or Content).
                // Not a partial-range selection — the dialog only
                // ever has "none" or "everything in the active
                // field" selected. See the guard at the top of this
                // function for what `Ctrl-C` / `Backspace` do while
                // selected.
                app.note_create_select_all();
                return false;
            }
            KeyCode::Char('s') => {
                return app.note_create_submit();
            }
            KeyCode::Char('o') => {
                // Save, then open the daily note in $EDITOR —
                // `note_create_submit`'s sibling for "I want to keep
                // working on this note past what fits in the
                // dialog" instead of just filing it away.
                return app.note_create_submit_and_edit();
            }
            KeyCode::Char('u') => {
                app.note_create_clear();
                return false;
            }
            KeyCode::Char('w') => {
                // Delete one word to the left of the cursor —
                // reuses `delete_word_backward_at_cursor`, the
                // SAME `unix-word-rubout`-style algorithm the main
                // query line and the note-compose dialog use, so
                // the behavior (eat trailing whitespace, then the
                // preceding word) is consistent everywhere in the
                // TUI. A previous hand-rolled version here computed
                // the replace range from the START of the field
                // instead of the start of the last word, deleting
                // everything up to the cursor instead of just one
                // word — caught by
                // `note_create_ctrl_d_n_7_shortcuts_act_like_typed_prefix`'s
                // Ctrl-W regression check.
                let Some(ref mut dialog) = app.note_create else {
                    return false;
                };
                match dialog.active_field {
                    crate::tui::state::NoteCreateField::Title => {
                        let new_cursor =
                            delete_word_backward_at_cursor(&dialog.title, dialog.title_cursor);
                        let start = char_to_byte_index(&dialog.title, new_cursor);
                        let end = char_to_byte_index(&dialog.title, dialog.title_cursor);
                        dialog.title.replace_range(start..end, "");
                        dialog.title_cursor = new_cursor;
                    }
                    crate::tui::state::NoteCreateField::Content => {
                        let new_cursor =
                            delete_word_backward_at_cursor(&dialog.content, dialog.content_cursor);
                        let start = char_to_byte_index(&dialog.content, new_cursor);
                        let end = char_to_byte_index(&dialog.content, dialog.content_cursor);
                        dialog.content.replace_range(start..end, "");
                        dialog.content_cursor = new_cursor;
                    }
                }
                return false;
            }
            KeyCode::Char('d') => {
                // Shortcut for the `@d:` prefix (notes created
                // today) — same as typing `@d:` then Tab: insert the
                // prefix text at the cursor, then trigger the same
                // completion path `try_note_create_completion` uses
                // for manually-typed prefixes, so the menu, the
                // basename narrowing, and the single-match
                // auto-apply all behave identically either way.
                app.note_create_insert_and_complete("@d:");
                return false;
            }
            KeyCode::Char('n') => {
                // Shortcut for the `@n:` prefix (all notes).
                app.note_create_insert_and_complete("@n:");
                return false;
            }
            KeyCode::Char('7') => {
                // Shortcut for the `@7:` prefix (notes from the
                // last 7 days). `Ctrl-W` was already taken by
                // delete-word-backward, so this uses the digit
                // instead — `@7:` and `@w:` are equivalent prefixes
                // (see `try_note_create_completion_inner`), this
                // just always spells out `@7:`.
                app.note_create_insert_and_complete("@7:");
                return false;
            }
            _ => return false,
        }
    }
    match key.code {
        _ if is_cancel_key(&app.bindings, &key) => {
            if app.note_create_confirm_discard_if_dirty() {
                return false;
            }
            app.note_create_cancel();
            false
        }
        KeyCode::Tab => {
            // Tab is overloaded: if
            // the cursor sits on a
            // word that starts with
            // one of the supported
            // completion prefixes
            // (`@p:`, `@e:`, `@d:`,
            // `@7:`, `@w:`, `@n:`,
            // `#`), Tab opens the
            // completion menu
            // (per the spec: "Inside
            // both fields there are
            // tab expansions
            // available"). Otherwise
            // Tab toggles between
            // the Title and Content
            // fields.
            if app.try_note_create_completion() {
                false
            } else {
                app.note_create_toggle_field();
                false
            }
        }
        KeyCode::Enter => {
            // In Content,
            // insert a
            // newline
            // (handled by
            // `push_char`).
            // In Title,
            // also insert
            // a newline
            // (the user
            // asked for a
            // single-line
            // Title; the
            // push_char
            // helper
            // silently
            // drops
            // newlines in
            // Title).
            app.note_create_push_char('\n');
            false
        }
        KeyCode::Backspace => {
            app.note_create_backspace();
            false
        }
        KeyCode::Left => {
            app.note_create_move_left();
            false
        }
        KeyCode::Right => {
            app.note_create_move_right();
            false
        }
        KeyCode::Up => {
            app.note_create_move_up();
            false
        }
        KeyCode::Down => {
            app.note_create_move_down();
            false
        }
        KeyCode::Char(c) => {
            app.note_create_push_char(c);
            false
        }
        _ => false,
    }
}

/// Key handler for the
/// `create-note` dialog's
/// INLINE completion
/// menu. Routed by
/// `handle_key` while
/// `dialog.completion.is_some()`
/// so the user can
/// navigate the candidate
/// list with the arrow
/// keys / `Tab` / `Shift-Tab`,
/// commit with `Enter`, or
/// dismiss with `Esc` /
/// `Cancel`.
///
/// Printable characters and
/// `Backspace` are NOT
/// swallowed — they're
/// inserted into (or
/// removed from) the active
/// field same as normal
/// typing, and the
/// completion is re-run
/// after each keystroke so
/// the candidate list
/// live-narrows as the user
/// types. A narrow that
/// drops to zero matches or
/// walks past the prefix
/// closes the menu (the
/// field keeps whatever was
/// typed); a narrow that
/// drops to exactly one
/// match auto-applies it,
/// same as the initial Tab
/// trigger.
///
/// Commit semantics:
/// `Enter` replaces the
/// prefix word (the text
/// from the most recent
/// whitespace / buffer
/// start to the cursor in
/// the active field) with
/// the selected candidate.
/// The cursor is then
/// positioned at the end
/// of the inserted text.
/// This matches the
/// single-match
/// tab-completion UX of
/// the main query input
/// (the user types `@p:Cla`,
/// presses Tab, picks
/// `[[Claude Setup]]` from
/// the menu, and the
/// `@p:Cla` text is
/// replaced with the link).
pub(crate) fn handle_note_create_completion_key(
    app: &mut App,
    key: KeyEvent,
) -> bool {
    // Dismiss on the user's
    // `Cancel` binding OR
    // `Ctrl-C` — same as the
    // main `CompletionMenu`.
    if is_cancel_key(&app.bindings, &key)
        || (key.code == KeyCode::Char('c')
            && key.modifiers.contains(KeyModifiers::CONTROL))
    {
        // Only dismiss the
        // menu, NOT the
        // dialog. The user
        // is mid-completion;
        // pressing `Esc`
        // should drop the
        // menu and let them
        // keep typing the
        // prefix (or the
        // raw text if they
        // want to bail out
        // of the completion
        // attempt entirely).
        if let Some(ref mut dialog) = app.note_create {
            dialog.completion = None;
        }
        return false;
    }
    // `Tab` / `Shift-Tab` (reported by crossterm as `BackTab`) move
    // the selection down / up, same as the arrow keys — Tab is what
    // opened the menu in the first place, so it stays the natural
    // "next" key instead of doing nothing once the menu is up.
    // `Ctrl-N` / `Ctrl-P` do the same. There are no plain `j`/`k`
    // shortcuts here (unlike the main `CompletionMenu`): those letters are valid narrowing
    // text, and since printable characters live-narrow the list
    // (see the `KeyCode::Char` arm below), treating them as
    // navigation instead would make it impossible to search for a
    // note whose name contains them.
    let n_candidates = app
        .note_create
        .as_ref()
        .and_then(|d| d.completion.as_ref())
        .map(|c| c.candidates.len())
        .unwrap_or(0);
    let code = match key.code {
        KeyCode::Char('n') if key.modifiers.contains(KeyModifiers::CONTROL) => KeyCode::Down,
        KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => KeyCode::Up,
        code => code,
    };
    match code {
        KeyCode::Up | KeyCode::BackTab => {
            if let Some(ref mut dialog) = app.note_create
                && let Some(ref mut menu) = dialog.completion
                && menu.selected > 0
            {
                menu.selected -= 1;
            }
            false
        }
        KeyCode::Down | KeyCode::Tab => {
            if let Some(ref mut dialog) = app.note_create
                && let Some(ref mut menu) = dialog.completion
                && n_candidates > 0
                && menu.selected + 1 < n_candidates
            {
                menu.selected += 1;
            }
            false
        }
        KeyCode::Home => {
            if let Some(ref mut dialog) = app.note_create
                && let Some(ref mut menu) = dialog.completion
            {
                menu.selected = 0;
            }
            false
        }
        KeyCode::End => {
            if let Some(ref mut dialog) = app.note_create
                && let Some(ref mut menu) = dialog.completion
                && n_candidates > 0
            {
                menu.selected = n_candidates - 1;
            }
            false
        }
        KeyCode::Enter => {
            // Commit: snapshot the selected candidate and the
            // active field's text/cursor (can't borrow
            // `app.note_create` mutably for the replace while
            // also reading it for the word-boundary walk), then
            // delegate the actual replace to the same helper the
            // single-match auto-apply path uses.
            let snapshot = {
                let Some(ref dialog) = app.note_create else {
                    return false;
                };
                let Some(ref menu) = dialog.completion else {
                    return false;
                };
                let selected = menu
                    .candidates
                    .get(menu.selected)
                    .cloned()
                    .unwrap_or_default();
                let active_text = match dialog.active_field {
                    crate::tui::state::NoteCreateField::Title => dialog.title.clone(),
                    crate::tui::state::NoteCreateField::Content => dialog.content.clone(),
                };
                let active_cursor = match dialog.active_field {
                    crate::tui::state::NoteCreateField::Title => dialog.title_cursor,
                    crate::tui::state::NoteCreateField::Content => dialog.content_cursor,
                };
                (selected, active_text, active_cursor)
            };
            let (selected, active_text, active_cursor) = snapshot;
            // Walk back from the cursor to the start of the
            // prefix word — whitespace boundary, same definition
            // `try_note_create_completion` uses to detect the
            // prefix.
            let chars: Vec<char> = active_text.chars().collect();
            let mut word_start = active_cursor.min(chars.len());
            while word_start > 0 && !chars[word_start - 1].is_whitespace() {
                word_start -= 1;
            }
            app.note_create_apply_completion(word_start, active_cursor, &selected);
            false
        }
        KeyCode::Backspace => {
            // Live-narrow: remove the last typed character and
            // re-run the completion query. `try_note_create_completion`
            // closes the menu itself if this drops to zero matches
            // or walks back past the prefix, and auto-applies if it
            // narrows to exactly one.
            app.note_create_backspace();
            app.try_note_create_completion();
            false
        }
        KeyCode::Char(c)
            if !key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT) =>
        {
            // Live-narrow: insert the typed character and re-run
            // the completion query, same as Backspace above.
            app.note_create_push_char(c);
            app.try_note_create_completion();
            false
        }
        _ => false,
    }
}

/// Input handling for the
/// add-session / add-host
/// dialog. The dialog is
/// a multi-field text
/// editor with Tab/Shift+Tab
/// to move between fields,
/// Enter to commit, Esc to
/// cancel, and the standard
/// printable-character /
/// Backspace / Left / Right
/// edits inside each field.
///
/// Always returns `false`
/// (the TUI doesn't exit
/// when the dialog
/// commits — the dialog
/// closes itself, and the
/// user is left looking at
/// the refreshed panes
/// view with a status
/// message confirming
/// the new entry).
fn handle_add_entry_dialog_key(app: &mut App, key: KeyEvent) -> bool {
    // The cancel / cancel-buffer
    // shortcuts mirror the
    // comment-edit dialog so
    // the muscle memory is
    // identical: Ctrl-C
    // aborts the whole TUI;
    // the Cancel binding just
    // closes the dialog.
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('c') => {
                app.cancelled = true;
                return true;
            }
            // Ctrl-U clears the
            // focused field. Same
            // shortcut as the main
            // search query.
            KeyCode::Char('u') => {
                if let Some(d) = app.add_entry_dialog.as_mut()
                    && let Some(field) = d.fields.get_mut(d.focused)
                {
                    field.value.clear();
                    field.cursor = 0;
                    d.error = None;
                }
                return false;
            }
            // Ctrl-W deletes one
            // word backward in the
            // focused field.
            KeyCode::Char('w') => {
                if let Some(d) = app.add_entry_dialog.as_mut()
                    && let Some(field) = d.fields.get_mut(d.focused)
                {
                    delete_field_word_backward(field);
                    d.error = None;
                }
                return false;
            }
            _ => return false,
        }
    }

    if is_cancel_key(&app.bindings, &key) {
        // Cancel: close the
        // dialog without
        // writing anything to
        // the config file.
        app.close_add_entry_dialog();
        app.set_status_message("add-entry: cancelled".to_string());
        return false;
    }
    match key.code {
        KeyCode::Enter => {
            // Commit: validate the
            // required fields, then
            // write the entry. The
            // commit method closes
            // the dialog on success
            // and keeps it open (with
            // an error) on failure.
            app.commit_add_entry_dialog();
            false
        }
        KeyCode::Tab => {
            // Next field. Shift+Tab
            // (KeyCode::BackTab)
            // goes the other way.
            if let Some(d) = app.add_entry_dialog.as_mut() {
                d.focus_next();
                d.error = None;
            }
            false
        }
        KeyCode::BackTab => {
            if let Some(d) = app.add_entry_dialog.as_mut() {
                d.focus_prev();
                d.error = None;
            }
            false
        }
        KeyCode::Backspace => {
            if let Some(d) = app.add_entry_dialog.as_mut()
                && let Some(field) = d.fields.get_mut(d.focused)
                && field.cursor > 0
            {
                // Delete the
                // character
                // before the
                // cursor. The
                // cursor is in
                // characters
                // (matching the
                // main query
                // editor), so
                // we walk left
                // one char
                // from the
                // byte index
                // that maps
                // to
                // `cursor - 1`
                // characters.
                let byte_idx = char_to_byte_idx(&field.value, field.cursor - 1);
                // Find the
                // next
                // char
                // boundary
                // after
                // `byte_idx`
                // (i.e. the
                // char
                // that
                // occupies
                // positions
                // `cursor - 1`
                // ).
                if let Some(next) = field.value[byte_idx..].chars().next() {
                    field
                        .value
                        .replace_range(byte_idx..byte_idx + next.len_utf8(), "");
                }
                field.cursor -= 1;
                d.error = None;
            }
            false
        }
        KeyCode::Left => {
            if let Some(d) = app.add_entry_dialog.as_mut()
                && let Some(field) = d.fields.get_mut(d.focused)
                && field.cursor > 0
            {
                field.cursor -= 1;
            }
            false
        }
        KeyCode::Right => {
            if let Some(d) = app.add_entry_dialog.as_mut()
                && let Some(field) = d.fields.get_mut(d.focused)
                && field.cursor < field.value.chars().count()
            {
                field.cursor += 1;
            }
            false
        }
        KeyCode::Home => {
            if let Some(d) = app.add_entry_dialog.as_mut()
                && let Some(field) = d.fields.get_mut(d.focused)
            {
                field.cursor = 0;
            }
            false
        }
        KeyCode::End => {
            if let Some(d) = app.add_entry_dialog.as_mut()
                && let Some(field) = d.fields.get_mut(d.focused)
            {
                field.cursor = field.value.chars().count();
            }
            false
        }
        KeyCode::Char(c) => {
            if !key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT)
                && let Some(d) = app.add_entry_dialog.as_mut()
                && let Some(field) = d.fields.get_mut(d.focused)
            {
                // Insert `c` at
                // the cursor.
                // The cursor
                // is in
                // characters,
                // so convert
                // to a byte
                // index
                // first.
                let byte_idx = char_to_byte_idx(&field.value, field.cursor);
                field.value.insert(byte_idx, c);
                field.cursor += 1;
                d.error = None;
            }
            false
        }
        _ => false,
    }
}

/// Key handling for the "create JIRA issue from template" picker.
/// Deliberately minimal (no search/filter, unlike `handle_theme_picker_key`)
/// — `Up`/`Down` move the selection, `Enter` opens the create-issue
/// dialog pre-filled from the selected template, `Esc`/`Ctrl-C` close the
/// picker without opening anything (`Ctrl-C` additionally quits the TUI,
/// matching every other overlay's panic-button convention).
fn handle_jira_template_picker_key(app: &mut App, key: KeyEvent) -> bool {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        app.jira_template_picker = None;
        app.cancelled = true;
        return true;
    }
    match key.code {
        _ if is_cancel_key(&app.bindings, &key) => {
            app.jira_template_picker = None;
            false
        }
        KeyCode::Up => {
            if let Some(picker) = app.jira_template_picker.as_mut() {
                picker.move_by(-1);
            }
            false
        }
        KeyCode::Down => {
            if let Some(picker) = app.jira_template_picker.as_mut() {
                picker.move_by(1);
            }
            false
        }
        KeyCode::Enter => {
            if let Some((_, path)) = app.jira_template_picker.as_ref().and_then(|p| p.current()) {
                let path = path.clone();
                app.open_create_jira_issue_dialog_from_template(&path);
            }
            false
        }
        _ => false,
    }
}

/// Key handling for the "create JIRA issue" dialog. Same generic
/// text-editing primitives as `handle_add_entry_dialog_key`
/// (Backspace/Ctrl-U/Ctrl-W/Left/Right/Home/End/insert-char) for
/// whichever `DialogField` is focused, plus two differences that
/// dialog doesn't need: `Left`/`Right` cycle the Project/Issue Type
/// selectors instead of moving a text cursor when one of those is
/// focused, and `Enter` inserts a literal newline ONLY in the
/// Description field (it's the one multi-line field — `Ctrl-S` is
/// the commit key here instead, same choice `NoteCreateDialog`/
/// `NoteComposeDialog` already made for the same reason).
fn handle_create_jira_issue_dialog_key(app: &mut App, key: KeyEvent) -> bool {
    use crate::tui::state::CreateJiraIssueFocus;

    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('c') => {
                app.cancelled = true;
                return true;
            }
            KeyCode::Char('s') => {
                return app.create_jira_issue_dialog_submit();
            }
            KeyCode::Char('u') => {
                if let Some(d) = app.create_jira_issue_dialog.as_mut() {
                    if !d.focused_is_read_only()
                        && let Some(field) = d.focused_field_mut()
                    {
                        field.value.clear();
                        field.cursor = 0;
                    }
                    d.error = None;
                }
                return false;
            }
            KeyCode::Char('w') => {
                if let Some(d) = app.create_jira_issue_dialog.as_mut() {
                    if !d.focused_is_read_only()
                        && let Some(field) = d.focused_field_mut()
                    {
                        delete_field_word_backward(field);
                    }
                    d.error = None;
                }
                return false;
            }
            _ => return false,
        }
    }

    if is_cancel_key(&app.bindings, &key) {
        app.close_create_jira_issue_dialog();
        app.set_status_message("create-jira-issue: cancelled".to_string());
        return false;
    }
    match key.code {
        KeyCode::Tab => {
            if let Some(d) = app.create_jira_issue_dialog.as_mut() {
                d.focus_next();
                d.error = None;
            }
            false
        }
        KeyCode::BackTab => {
            if let Some(d) = app.create_jira_issue_dialog.as_mut() {
                d.focus_prev();
                d.error = None;
            }
            false
        }
        KeyCode::Left => {
            if let Some(d) = app.create_jira_issue_dialog.as_mut() {
                match d.focused {
                    CreateJiraIssueFocus::Project => d.cycle_project(false),
                    CreateJiraIssueFocus::IssueType => {
                        d.cycle_issue_type(false);
                        d.sync_epic_name_field();
                    }
                    _ => {
                        if let Some(field) = d.focused_field_mut()
                            && field.cursor > 0
                        {
                            field.cursor -= 1;
                        }
                    }
                }
            }
            false
        }
        KeyCode::Right => {
            if let Some(d) = app.create_jira_issue_dialog.as_mut() {
                match d.focused {
                    CreateJiraIssueFocus::Project => d.cycle_project(true),
                    CreateJiraIssueFocus::IssueType => {
                        d.cycle_issue_type(true);
                        d.sync_epic_name_field();
                    }
                    _ => {
                        if let Some(field) = d.focused_field_mut()
                            && field.cursor < field.value.chars().count()
                        {
                            field.cursor += 1;
                        }
                    }
                }
            }
            false
        }
        KeyCode::Home => {
            if let Some(d) = app.create_jira_issue_dialog.as_mut()
                && let Some(field) = d.focused_field_mut()
            {
                field.cursor = 0;
            }
            false
        }
        KeyCode::End => {
            if let Some(d) = app.create_jira_issue_dialog.as_mut()
                && let Some(field) = d.focused_field_mut()
            {
                field.cursor = field.value.chars().count();
            }
            false
        }
        KeyCode::Up => {
            // Move a line at a time within Description (the one
            // multi-line field), preserving column — same
            // `line_col_from_cursor`/`cursor_from_line_col` pair
            // `note_create_move_up` uses for `NoteCreateDialog`'s
            // Content field. A no-op everywhere else (the other
            // fields are single-line; `Left`/`Right` already cover
            // them, and the selectors use `Left`/`Right` too).
            if let Some(d) = app.create_jira_issue_dialog.as_mut()
                && d.focused == CreateJiraIssueFocus::Description
            {
                let field = &mut d.fields[1];
                let (line, col) = line_col_from_cursor(&field.value, field.cursor);
                if line > 0 {
                    field.cursor = cursor_from_line_col(&field.value, line - 1, col);
                }
            }
            false
        }
        KeyCode::Down => {
            // Mirror of `Up` above.
            if let Some(d) = app.create_jira_issue_dialog.as_mut()
                && d.focused == CreateJiraIssueFocus::Description
            {
                let field = &mut d.fields[1];
                let (line, col) = line_col_from_cursor(&field.value, field.cursor);
                let total_lines = field.value.split('\n').count();
                if line + 1 < total_lines {
                    field.cursor = cursor_from_line_col(&field.value, line + 1, col);
                }
            }
            false
        }
        KeyCode::Backspace => {
            if let Some(d) = app.create_jira_issue_dialog.as_mut()
                && !d.focused_is_read_only()
                && let Some(field) = d.focused_field_mut()
                && field.cursor > 0
            {
                let byte_idx = char_to_byte_idx(&field.value, field.cursor - 1);
                if let Some(next) = field.value[byte_idx..].chars().next() {
                    field.value.replace_range(byte_idx..byte_idx + next.len_utf8(), "");
                }
                field.cursor -= 1;
                d.error = None;
            }
            false
        }
        KeyCode::Enter => {
            // Newline only in Description (index 1, the one
            // multi-line field) — everywhere else Enter is a no-op,
            // Tab is how you move on.
            if let Some(d) = app.create_jira_issue_dialog.as_mut()
                && d.focused == CreateJiraIssueFocus::Description
                && let Some(field) = d.focused_field_mut()
            {
                let byte_idx = char_to_byte_idx(&field.value, field.cursor);
                field.value.insert(byte_idx, '\n');
                field.cursor += 1;
                d.error = None;
            }
            false
        }
        KeyCode::Char(c) => {
            if !key.modifiers.contains(KeyModifiers::CONTROL)
                && !key.modifiers.contains(KeyModifiers::ALT)
                && let Some(d) = app.create_jira_issue_dialog.as_mut()
                && !d.focused_is_read_only()
                && let Some(field) = d.focused_field_mut()
            {
                let byte_idx = char_to_byte_idx(&field.value, field.cursor);
                field.value.insert(byte_idx, c);
                field.cursor += 1;
                d.error = None;
            }
            false
        }
        _ => false,
    }
}

/// Convert a character
/// index in `s` to the
/// corresponding byte
/// index. Returns `s.len()`
/// when `idx` is at or past
/// the end of `s`. Used by
/// the dialog's per-field
/// cursor to translate
/// between the character-
/// oriented cursor (which
/// is what the user
/// perceives) and the
/// byte-oriented `String`
/// API.
fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or_else(|| s.len())
}

/// Strip a leading YAML frontmatter block (a `---` line, a run of
/// metadata lines, then a closing `---` line) from a note's raw
/// content, along with the blank line typically separating it from
/// the body. Used by `open_create_jira_issue_dialog`'s note-sourced
/// prefill — JIRA has no use for a note's `type:`/`created:`/etc.
/// metadata header in the Description, only the actual body (tags are
/// still extracted from the FULL content beforehand, since frontmatter
/// is a common place for `#tags` to live — see the caller).
///
/// Falls back to the original content unchanged when there's no
/// well-formed frontmatter block (missing closing `---`, or the file
/// doesn't start with one at all) — better to show the raw content
/// than to silently discard it on a malformed/absent header.
fn strip_note_frontmatter(content: &str) -> String {
    let mut lines = content.lines();
    let Some(first) = lines.next() else {
        return content.to_string();
    };
    if first.trim_end() != "---" {
        return content.to_string();
    }
    let mut body_lines: Vec<&str> = Vec::new();
    let mut closed = false;
    for line in lines {
        if !closed {
            if line.trim_end() == "---" {
                closed = true;
            }
            continue;
        }
        body_lines.push(line);
    }
    if !closed {
        return content.to_string();
    }
    while body_lines.first().is_some_and(|l| l.trim().is_empty()) {
        body_lines.remove(0);
    }
    body_lines.join("\n")
}

/// Directory scanned by `App::open_jira_template_picker` for "create JIRA
/// issue from template" template files:
/// `$HOME/.config/smarthistory/templates/jira/`. Same `HOME`-based
/// resolution `main::config_path()` uses for
/// `~/.config/smarthistory/config` — a fixed path, not an env var.
pub(crate) fn jira_templates_dir() -> Option<std::path::PathBuf> {
    let home = std::env::var("HOME").ok()?;
    Some(
        std::path::PathBuf::from(home)
            .join(".config")
            .join("smarthistory")
            .join("templates")
            .join("jira"),
    )
}

/// `DialogField::name` is `&'static str` — every existing dialog's field
/// names are compile-time literals, so that's never been a problem
/// before. A "create JIRA issue from template" extra field's name is a
/// frontmatter key read at runtime, which can't naturally be `'static`.
/// Leaking it (`Box::leak`) is the pragmatic fix here rather than
/// widening `DialogField::name` to `String` everywhere it's used
/// (`AddEntryDialog`'s fields included) for a single, bounded-in-practice
/// caller: at most a handful of extra fields, leaked once per dialog
/// open, for a TUI a human opens interactively — not a hot loop, and not
/// unbounded growth.
/// Combine `search`'s result with a best-effort
/// `fetch_custom_fields` call into the `JiraPrefillResult`
/// `App::process_jira_prefill_fetch_result` expects. `search`
/// failing is still fatal (propagated via `?`) — Description/Labels
/// can't prefill without it. `fetch_custom_fields` failing is NOT
/// fatal: cloned fields just come back empty and the rest of the
/// prefill proceeds normally, same "partial success over hard
/// failure" policy `create_and_maybe_link`'s `link_issues` failure
/// already uses. Skipped entirely (no HTTP call) when
/// `clone_field_ids` is empty — the common case, no
/// `JIRA_CLONE_FIELDS` configured.
fn fetch_jira_prefill_result<C: crate::jira::JiraClient + ?Sized>(
    client: &C,
    key: &str,
    clone_field_ids: &[String],
    search_result: Result<crate::jira::JiraIssue, crate::jira::JiraError>,
) -> Result<crate::tui::mode::jira::JiraPrefillResult, crate::jira::JiraError> {
    let issue = search_result?;
    let (clone_fields, clone_fields_error) = if clone_field_ids.is_empty() {
        (Vec::new(), None)
    } else {
        match client.fetch_custom_fields(key, clone_field_ids) {
            Ok(fields) => (fields, None),
            Err(e) => (Vec::new(), Some(e.to_string())),
        }
    };
    Ok(crate::tui::mode::jira::JiraPrefillResult { issue, clone_fields, clone_fields_error })
}

/// Combine `search`'s result with `fetch_all_custom_fields` into the
/// `JiraTemplateFetchResult` `App::process_jira_template_fetch_result`
/// expects. Unlike `fetch_jira_prefill_result`'s clone-fields fetch, this
/// one is NOT best-effort: either call failing fails the whole request
/// (via `?`) — there's no partial template worth writing to disk.
fn fetch_jira_template_result<C: crate::jira::JiraClient + ?Sized>(
    client: &C,
    key: &str,
    search_result: Result<crate::jira::JiraIssue, crate::jira::JiraError>,
) -> Result<crate::tui::mode::jira::JiraTemplateFetchResult, crate::jira::JiraError> {
    let issue = search_result?;
    let custom_fields = client.fetch_all_custom_fields(key)?;
    Ok(crate::tui::mode::jira::JiraTemplateFetchResult { issue, custom_fields })
}

pub(crate) fn leak_field_name(key: &str) -> &'static str {
    Box::leak(key.to_string().into_boxed_str())
}

/// Delete one word backward
/// in a dialog field's
/// value (the readline /
/// bash `Ctrl-W` semantics).
/// First eats trailing
/// whitespace immediately
/// before the cursor, then
/// walks left through the
/// preceding run of
/// non-whitespace characters
/// and removes them.
fn delete_field_word_backward(field: &mut crate::tui::state::DialogField) {
    if field.cursor == 0 {
        return;
    }
    let chars: Vec<char> = field.value.chars().collect();
    let mut new_cursor = field.cursor;
    // Phase 1: skip
    // trailing
    // whitespace
    // immediately
    // before the
    // cursor.
    while new_cursor > 0 && chars[new_cursor - 1].is_whitespace() {
        new_cursor -= 1;
    }
    // Phase 2: walk
    // left through
    // the
    // non-whitespace
    // run.
    while new_cursor > 0 && !chars[new_cursor - 1].is_whitespace() {
        new_cursor -= 1;
    }
    // Convert the
    // new cursor
    // position to a
    // byte index
    // and splice out
    // everything
    // from there to
    // the old
    // cursor.
    let old_byte = char_to_byte_idx(&field.value, field.cursor);
    let new_byte = char_to_byte_idx(&field.value, new_cursor);
    field.value.replace_range(new_byte..old_byte, "");
    field.cursor = new_cursor;
}

#[cfg(test)]
#[path = "tui/tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
mod tui_session_tests {
    use super::TuiSession;

    /// Build a `TuiSession` populated with every field set
    /// to a recognisable value, save it to a temp file, and
    /// read it back. Verifies the on-disk format round-trips
    /// cleanly (no fields lost, no spurious fields
    /// introduced).
    #[test]
    fn session_round_trip() {
        let tmp = std::env::temp_dir().join(format!(
            "smarthistory_session_test_{}.ini",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);
        let original = TuiSession {
            mode: Some("GLOBAL".to_string()),
            query: Some("git status".to_string()),
            duplicate_filter: Some(false),
            exit_filter: Some("err".to_string()),
            sort_order: Some("frequency".to_string()),
            match_algorithm: Some("fuzzy".to_string()),
            theme: Some("dracula".to_string()),
            directory_source: Some("tmux".to_string()),
            pane_visibility: Some("output".to_string()),
            pane_height: Some("20".to_string()),
            pane_layout: Some("right".to_string()),
            pane_width: Some("55".to_string()),
            scheme: Some("light".to_string()),
            pane_last_touched: {
                let mut m = std::collections::HashMap::new();
                m.insert("wB:p1".to_string(), 1_736_200_000);
                m.insert("%5".to_string(), 1_736_200_050);
                m
            },
            command_menu_recent: vec![
                "create-note".to_string(),
                "delete-selected".to_string(),
            ],
        };
        let _ = original.save_to(&tmp);
        let loaded = TuiSession::load_from(&tmp);
        let _ = std::fs::remove_file(&tmp);
        assert_eq!(loaded.mode.as_deref(), Some("GLOBAL"));
        assert_eq!(loaded.query.as_deref(), Some("git status"));
        assert_eq!(loaded.duplicate_filter, Some(false));
        assert_eq!(loaded.exit_filter.as_deref(), Some("err"));
        assert_eq!(loaded.sort_order.as_deref(), Some("frequency"));
        assert_eq!(loaded.match_algorithm.as_deref(), Some("fuzzy"));
        assert_eq!(loaded.theme.as_deref(), Some("dracula"));
        assert_eq!(loaded.directory_source.as_deref(), Some("tmux"));
        assert_eq!(loaded.pane_visibility.as_deref(), Some("output"));
        assert_eq!(loaded.pane_height.as_deref(), Some("20"));
        assert_eq!(loaded.pane_layout.as_deref(), Some("right"));
        assert_eq!(loaded.pane_width.as_deref(), Some("55"));
        assert_eq!(loaded.scheme.as_deref(), Some("light"));
        assert_eq!(
            loaded.pane_last_touched.get("wB:p1").copied(),
            Some(1_736_200_000)
        );
        assert_eq!(
            loaded.pane_last_touched.get("%5").copied(),
            Some(1_736_200_050)
        );
        assert_eq!(loaded.pane_last_touched.len(), 2);
        assert_eq!(
            loaded.command_menu_recent,
            vec!["create-note".to_string(), "delete-selected".to_string()],
            "order must round-trip exactly (most-recent-first)"
        );
    }

    /// The save function should not write a `query=`
    /// line when the corresponding `CliOverrides.query` is
    /// set. This is the core of the one-off CLI flag
    /// policy: a `smarthistory tui --prefix '*'` invocation
    /// must NOT leak `query=*` into the persisted session
    /// (so the next plain `smarthistory tui` doesn't start
    /// in panes mode).
    #[test]
    fn session_save_skips_query_when_cli_overrides_query() {
        use super::CliOverrides;
        let tmp = std::env::temp_dir().join(format!(
            "smarthistory_session_test_query_{}.ini",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);
        // Simulate the state the TUI would have after a
        // `--prefix '*'` launch: the user typed nothing
        // else, then pressed Esc / picked a row / etc.
        // Either way `app.query` ends up as `"*"` (the
        // prefix char). Without the override policy,
        // `query=*` would be persisted.
        let app_query = "*".to_string();
        let overrides = CliOverrides {
            mode: false,
            query: true,
            pane_visibility: false,
            panes_filter: false,
            pane_height: false,
        };
        let session = build_session_for_test(
            &app_query,
            crate::tui::state::PaneVisibility::Both,
            crate::tui::state::PaneHeight::default(),
            &overrides,
        );
        let _ = session.save_to(&tmp);
        let contents = std::fs::read_to_string(&tmp).expect("session file written");
        let _ = std::fs::remove_file(&tmp);
        // The `query=` line must NOT be present.
        assert!(
            !contents.lines().any(|l| l.starts_with("query=")),
            "expected no `query=` line in session when CLI override is set; got:\n{}",
            contents
        );
        // Other fields are still persisted (the user
        // might have changed the theme, sort order, etc.
        // in this same session).
        assert!(
            contents.lines().any(|l| l.starts_with("mode=")),
            "expected `mode=` line to still be present"
        );
    }

    /// Same policy for `mode`: when `--mode` (or an env
    /// var) supplied the initial scope, the resulting mode
    /// is NOT persisted. The next plain launch falls back
    /// to the config-file `initialmode=` (or `SESS`).
    #[test]
    fn session_save_skips_mode_when_cli_overrides_mode() {
        use super::CliOverrides;
        let tmp = std::env::temp_dir().join(format!(
            "smarthistory_session_test_mode_{}.ini",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);
        // Simulate the TUI running with `--mode GLOBAL`.
        let overrides = CliOverrides {
            mode: true,
            query: false,
            pane_visibility: false,
            panes_filter: false,
            pane_height: false,
        };
        let session = build_session_for_test(
            "",
            crate::tui::state::PaneVisibility::Both,
            crate::tui::state::PaneHeight::default(),
            &overrides,
        );
        let _ = session.save_to(&tmp);
        let contents = std::fs::read_to_string(&tmp).expect("session file written");
        let _ = std::fs::remove_file(&tmp);
        assert!(
            !contents.lines().any(|l| l.starts_with("mode=")),
            "expected no `mode=` line in session when CLI override is set; got:\n{}",
            contents
        );
    }

    /// Same policy for `pane_visibility`: when `--pane
    /// <LAYOUT>` was passed, the resulting layout is NOT
    /// persisted.
    #[test]
    fn session_save_skips_pane_visibility_when_cli_overrides_it() {
        use super::CliOverrides;
        let tmp = std::env::temp_dir().join(format!(
            "smarthistory_session_test_pane_{}.ini",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);
        let overrides = CliOverrides {
            mode: false,
            query: false,
            pane_visibility: true,
            panes_filter: false,
            pane_height: false,
        };
        // TUI ran with `--pane output`.
        let session = build_session_for_test(
            "",
            crate::tui::state::PaneVisibility::OutputPreview,
            crate::tui::state::PaneHeight::default(),
            &overrides,
        );
        let _ = session.save_to(&tmp);
        let contents = std::fs::read_to_string(&tmp).expect("session file written");
        let _ = std::fs::remove_file(&tmp);
        assert!(
            !contents.lines().any(|l| l.starts_with("panevisibility=")),
            "expected no `panevisibility=` line in session when CLI override is set; got:\n{}",
            contents
        );
    }

    /// Same policy for `pane_height`: when `--pane-height
    /// <HEIGHT>` was passed, the resulting height is NOT
    /// persisted. This is the "one-off keybinding" use
    /// case — the user maps `Ctrl-Alt-T` to
    /// `smarthistory tui --pane-height 20` from a herdr
    /// keybinding, and the resulting `paneheight=20`
    /// must not leak into the next plain
    /// `smarthistory tui` launch.
    #[test]
    fn session_save_skips_pane_height_when_cli_overrides_it() {
        use super::CliOverrides;
        let tmp = std::env::temp_dir().join(format!(
            "smarthistory_session_test_pane_height_{}.ini",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);
        let overrides = CliOverrides {
            mode: false,
            query: false,
            pane_visibility: false,
            panes_filter: false,
            pane_height: true,
        };
        // TUI ran with `--pane-height 20`.
        let session = build_session_for_test(
            "",
            crate::tui::state::PaneVisibility::Both,
            crate::tui::state::PaneHeight::parse("20").unwrap(),
            &overrides,
        );
        let _ = session.save_to(&tmp);
        let contents = std::fs::read_to_string(&tmp).expect("session file written");
        let _ = std::fs::remove_file(&tmp);
        assert!(
            !contents.lines().any(|l| l.starts_with("paneheight=")),
            "expected no `paneheight=` line in session when CLI override is set; got:\n{}",
            contents
        );
    }

    /// A second one-off value, distinct from both the
    /// default (`8`) and the value used in the sibling
    /// test above (`20`), to make sure the override
    /// policy isn't accidentally keyed off a specific
    /// magic number rather than "not the default".
    #[test]
    fn session_save_skips_pane_height_custom_value_when_cli_overrides_it() {
        use super::CliOverrides;
        let tmp = std::env::temp_dir().join(format!(
            "smarthistory_session_test_pane_height_medium_{}.ini",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);
        let overrides = CliOverrides {
            mode: false,
            query: false,
            pane_visibility: false,
            panes_filter: false,
            pane_height: true,
        };
        // TUI ran with `--pane-height 15`.
        let session = build_session_for_test(
            "",
            crate::tui::state::PaneVisibility::Both,
            crate::tui::state::PaneHeight::parse("15").unwrap(),
            &overrides,
        );
        let _ = session.save_to(&tmp);
        let contents = std::fs::read_to_string(&tmp).expect("session file written");
        let _ = std::fs::remove_file(&tmp);
        assert!(
            !contents.lines().any(|l| l.starts_with("paneheight=")),
            "expected no `paneheight=` line in session when CLI override is set; got:\n{}",
            contents
        );
    }

    /// When the user pressed F11 inside the TUI to
    /// expand the panes (no CLI flag), the resulting
    /// `paneheight=20` SHOULD be persisted. The
    /// CLI-override policy only skips persistence for
    /// explicit `--pane-height` invocations.
    #[test]
    fn session_save_persists_pane_height_when_changed_in_tui() {
        use super::CliOverrides;
        let tmp = std::env::temp_dir().join(format!(
            "smarthistory_session_test_pane_height_interactive_{}.ini",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);
        let overrides = CliOverrides {
            mode: false,
            query: false,
            pane_visibility: false,
            panes_filter: false,
            pane_height: false,
        };
        // TUI ran with no CLI override; the user
        // pressed F11 repeatedly inside the TUI to
        // expand to 20 lines.
        let session = build_session_for_test(
            "",
            crate::tui::state::PaneVisibility::Both,
            crate::tui::state::PaneHeight::parse("20").unwrap(),
            &overrides,
        );
        let _ = session.save_to(&tmp);
        let contents = std::fs::read_to_string(&tmp).expect("session file written");
        let _ = std::fs::remove_file(&tmp);
        assert!(
            contents.lines().any(|l| l.starts_with("paneheight=20")),
            "expected `paneheight=20` line in session when changed via F11; got:\n{}",
            contents
        );
    }

    /// When no CLI flag was set, all fields are persisted
    /// as before. This is the regression test for the
    /// "don't break the normal path" requirement.
    #[test]
    fn session_save_persists_all_fields_when_no_cli_overrides() {
        use super::CliOverrides;
        let tmp = std::env::temp_dir().join(format!(
            "smarthistory_session_test_normal_{}.ini",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&tmp);
        let overrides = CliOverrides::default();
        let session = build_session_for_test(
            "git status",
            crate::tui::state::PaneVisibility::Both,
            crate::tui::state::PaneHeight::default(),
            &overrides,
        );
        let _ = session.save_to(&tmp);
        let contents = std::fs::read_to_string(&tmp).expect("session file written");
        let _ = std::fs::remove_file(&tmp);
        assert!(
            contents.lines().any(|l| l.starts_with("query=")),
            "expected `query=` line in normal path; got:\n{}",
            contents
        );
        assert!(
            contents.lines().any(|l| l.starts_with("mode=")),
            "expected `mode=` line in normal path; got:\n{}",
            contents
        );
    }

    /// Build a `TuiSession` with the same persist-only-if-
    /// non-default policy as `run_tui_to_stdout`'s save
    /// site. We duplicate the policy here (rather than
    /// calling `run_tui_to_stdout`) because that function
    /// spins up a real Terminal + App + run loop, which
    /// isn't suitable for a unit test. The duplication
    /// means: if the policy in `run_tui_to_stdout`
    /// changes, this helper must be updated to match.
    fn build_session_for_test(
        app_query: &str,
        app_pane_visibility: crate::tui::state::PaneVisibility,
        app_pane_height: crate::tui::state::PaneHeight,
        overrides: &super::CliOverrides,
    ) -> TuiSession {
        TuiSession {
            mode: if overrides.mode {
                None
            } else {
                Some("GLOBAL".to_string())
            },
            query: if overrides.query {
                None
            } else {
                Some(app_query.to_string())
            },
            duplicate_filter: Some(true),
            exit_filter: None,
            sort_order: None,
            match_algorithm: None,
            theme: Some("dracula".to_string()),
            directory_source: None,
            pane_visibility: if overrides.pane_visibility
                || app_pane_visibility == crate::tui::state::PaneVisibility::Both
            {
                None
            } else {
                Some(app_pane_visibility.as_str().to_string())
            },
            pane_height: if overrides.pane_height
                || app_pane_height == crate::tui::state::PaneHeight::default()
            {
                // CLI override OR the value is the
                // default. Both cases write `None` so
                // the session file either doesn't
                // mention pane height (default is
                // implicit) or doesn't carry the user's
                // one-off CLI choice into the next
                // launch.
                None
            } else {
                Some(app_pane_height.as_str())
            },
            // The pane-placement toggle ships with no CLI flag, so it
            // is always persisted (only when non-default) — mirror
            // that here with the default (`None`).
            pane_layout: None,
            pane_width: None,
            scheme: None,
            pane_last_touched: std::collections::HashMap::new(),
            command_menu_recent: Vec::new(),
        }
    }
}

#[cfg(test)]
mod write_theme_to_config_tests {
    use super::write_theme_to_config;
    use crate::tui::theme::ColorScheme;

    /// Reuses the crate-wide `ENV_LOCK` (`src/tui/tests.rs`) rather than
    /// a lock private to this module. `write_theme_to_config` mutates the
    /// process-level `$HOME` env var to redirect `config_path()` to a
    /// temp file; a lock scoped to just this module would only serialise
    /// tests against EACH OTHER, not against every other `$HOME`-mutating
    /// test in the crate (`write_key_binding_to_config_tests` in
    /// `src/tui/bindings.rs`, `expand_home_*`/`config_parses_user_file`
    /// in `src/util.rs`/`src/main.rs`, …) — `cargo test` runs the whole
    /// crate's tests in one process, so two independently-locked test
    /// suites can still mutate the same process-level `$HOME` at the same
    /// time. This was exactly that bug: a separate local `HOME_LOCK` here
    /// raced `write_key_binding_to_config_tests`'s own lock under CI's
    /// parallel test runner (no `--test-threads=1`), intermittently
    /// corrupting unrelated tests' `$HOME`-dependent state.
    use crate::tui::tests::ENV_LOCK;

    /// Helper: build a config file with the given
    /// existing contents, run the write, and return
    /// the resulting file text. Uses a temp file so
    /// the test doesn't touch the user's real
    /// config. The `HOME` env var is redirected to a
    /// temp directory for the duration of the test so
    /// `config_path()` finds the temp file instead of
    /// the real one.
    fn run_with_existing(
        existing: &str,
        scheme: ColorScheme,
        new_value: &str,
    ) -> String {
        // Serialise every test that mutates $HOME
        // through this global lock. The lock is
        // released on drop (the guard is held for
        // the lifetime of this function).
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let tmp_home = std::env::temp_dir().join(format!(
            "smarthistory_theme_write_test_{}_{:?}",
            std::process::id(),
            scheme
        ));
        let _ = std::fs::remove_dir_all(&tmp_home);
        std::fs::create_dir_all(&tmp_home).expect("create tmp home");
        let cfg_dir = tmp_home.join(".config/smarthistory");
        std::fs::create_dir_all(&cfg_dir).expect("create cfg dir");
        let cfg_path = cfg_dir.join("config");
        std::fs::write(&cfg_path, existing).expect("write seed config");
        // Redirect $HOME so `config_path()` returns our
        // temp file. We do this by calling the private
        // path lookup via `crate::config_path()`, which
        // reads $HOME at call time.
        let prev_home = std::env::var("HOME").ok();
        // SAFETY: this is a single-threaded test
        // setting an env var for the duration of the
        // test (serialised by ENV_LOCK above). We
        // restore the previous value on the way out.
        // Mutating process-level env is the only
        // way to influence `config_path()` from here
        // without refactoring it to take a path
        // argument.
        unsafe {
            std::env::set_var("HOME", &tmp_home);
        }
        let result = write_theme_to_config(scheme, new_value);
        // Restore HOME regardless of the outcome so
        // parallel tests don't see a polluted env.
        unsafe {
            match prev_home {
                Some(v) => std::env::set_var("HOME", v),
                None => std::env::remove_var("HOME"),
            }
        }
        let contents = std::fs::read_to_string(&cfg_path)
            .expect("read back the written config");
        let _ = std::fs::remove_dir_all(&tmp_home);
        result.expect("write should succeed for valid input");
        contents
    }

    /// Writing a fresh `theme.dark=` line to an empty
    /// config appends it with a leading newline so the
    /// new line is visually separated from any future
    /// prepended comments. The line is `theme.dark=dracula`.
    #[test]
    fn writes_new_line_when_no_existing_match() {
        let result = run_with_existing(
            "",
            ColorScheme::Dark,
            "dracula",
        );
        assert!(
            result.contains("theme.dark=dracula"),
            "expected `theme.dark=dracula` in result; got:\n{}",
            result
        );
    }

    /// Writing a NEW scheme's line to a config that
    /// already has the OTHER scheme's line preserves
    /// the existing line. The classic "user picks a
    /// light theme on a light terminal" case.
    #[test]
    fn other_scheme_value_is_preserved() {
        let seed = "\
# existing config
tuicolor.bg=#1a1a1a
theme.dark=dracula
";
        let result = run_with_existing(
            seed,
            ColorScheme::Light,
            "gruvbox-light",
        );
        // The new light value is present.
        assert!(
            result.contains("theme.light=gruvbox-light"),
            "expected new `theme.light=` line; got:\n{}",
            result
        );
        // The existing dark value is preserved.
        assert!(
            result.contains("theme.dark=dracula"),
            "expected existing `theme.dark=dracula` to be preserved; got:\n{}",
            result
        );
        // The unrelated tuicolor value is preserved.
        assert!(
            result.contains("tuicolor.bg=#1a1a1a"),
            "expected unrelated tuicolor.bg to be preserved; got:\n{}",
            result
        );
    }

    /// Writing a scheme's line when the same scheme is
    /// already set REPLACES the value in place. The
    /// "user picks a new theme" case.
    #[test]
    fn replaces_existing_value_in_place() {
        let seed = "\
theme.light=old-light-theme
theme.dark=dracula
";
        let result = run_with_existing(
            seed,
            ColorScheme::Light,
            "new-light-theme",
        );
        // The new value is present.
        assert!(
            result.contains("theme.light=new-light-theme"),
            "expected new `theme.light=` value; got:\n{}",
            result
        );
        // The old value is gone.
        assert!(
            !result.contains("old-light-theme"),
            "expected old value to be removed; got:\n{}",
            result
        );
        // The other scheme is preserved.
        assert!(
            result.contains("theme.dark=dracula"),
            "expected dark value to be preserved; got:\n{}",
            result
        );
        // Only one `theme.light=` line (no duplicate).
        assert_eq!(
            result.matches("theme.light=").count(),
            1,
            "expected exactly one `theme.light=` line; got:\n{}",
            result
        );
    }

    /// Writing an empty value writes `theme.<scheme>=`
    /// (the line is present but empty), which the
    /// parser treats as `None` (the slot is cleared).
    /// The other scheme's value is preserved.
    #[test]
    fn empty_value_clears_the_slot() {
        let seed = "\
theme.light=catppuccin-latte
theme.dark=dracula
";
        let result = run_with_existing(seed, ColorScheme::Light, "");
        // The empty light line is present (so the
        // user's intent — "I want to clear the light
        // slot" — is visible in the config file).
        assert!(
            result.lines()
                .any(|l| l.trim_start().starts_with("theme.light=")
                    && l.trim_start() == "theme.light="),
            "expected empty `theme.light=` line; got:\n{}",
            result
        );
        // The dark value is preserved.
        assert!(
            result.contains("theme.dark=dracula"),
            "expected dark value to be preserved; got:\n{}",
            result
        );
    }
}

// Suppress the unused-import warning: the test
// module imports `ColorScheme` and `write_theme_to_config`
// from the parent module. We do not need any additional
// types here.
#[allow(dead_code)]
fn _no_op_marker() {}
