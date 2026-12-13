//! `*` (session panes) prefix mode.
//!
//! Lists every pane in the *current* multiplexer context
//! (tmux session or herdr workspace), excluding the pane
//! the TUI is running in (read from `$TMUX_PANE`).
//! Selecting a row stages a `select-pane` / `switch-client`
//! command (or the herdr equivalent) and exits the TUI.
use crate::tui::state::{HistoryRow, MatchAlgorithm, PanesFilter};
use crate::tui::mode::CheckReport;
use crate::tui::App;
use anyhow::Result;

/// Whether the query is a session-panes request:
/// the query starts with the panes prefix (`*` by
/// default). The body (everything after `*`) is a
/// substring filter matched against each pane's
/// current command and cwd.
pub(crate) fn matches(app: &App) -> bool {
    let p = app.query_prefixes.panes;
    !app.query.is_empty() && app.query.starts_with(p)
}

/// Health check for the panes (`*`) mode. The mode
/// reads a snapshot from the configured multiplexer
/// backend (tmux or herdr), so the check verifies:
///
/// 1. The multiplexer backend is configured
///    (`multiplexer=tmux|herdr` in the config or
///    `SMARTHISTORY_MULTIPLEXER` env var).
/// 2. The user is running inside a multiplexer
///    session (`$TMUX` or `$HERDR_PANE_ID` is set).
/// 3. The backend's `snapshot_current_panes` returns
///    without error (a cheap round-trip to
///    `tmux list-panes -s` or `herdr pane list`).
pub(crate) fn check(app: &App) -> CheckReport {
    use crate::tui::mode::ModeKind;
    let mode = ModeKind::Panes;

    // 1. Backend is configured.
    let backend = app.multiplexer.name();
    let in_tmux = std::env::var("TMUX").is_ok();
    let in_herdr = std::env::var("HERDR_PANE_ID").is_ok();
    let in_rex = std::env::var("REX_BLOCK").is_ok();
    let current_pane_env = if in_tmux {
        std::env::var("TMUX_PANE").ok()
    } else if in_herdr {
        std::env::var("HERDR_PANE_ID").ok()
    } else if in_rex {
        std::env::var("REX_BLOCK").ok()
    } else {
        None
    };

    // 2. Inside a multiplexer session?
    if !in_tmux && !in_herdr && !in_rex {
        return CheckReport::warn(
            mode,
            format!(
                "multiplexer backend is `{backend}` but you are not inside a multiplexer session ($TMUX / $HERDR_PANE_ID / $REX_BLOCK all unset); the `*` mode will show an empty list"
            ),
        );
    }

    // 3. Snapshot round-trip.
    let Some(ref current_pane) = current_pane_env else {
        return CheckReport::warn(
            mode,
            format!(
                "inside a `{backend}` session but the pane-id env var ($TMUX_PANE / $HERDR_PANE_ID / $REX_BLOCK) is not set; the `*` mode cannot exclude your own pane"
            ),
        );
    };
    let panes = app.multiplexer.snapshot_current_panes(current_pane);
    if panes.is_empty() {
        // Specialised
        // message for
        // the herdr
        // popup case,
        // which is the
        // most common
        // source of
        // "empty list"
        // user reports.
        // The popup
        // itself has no
        // `cwd` (it's a
        // UI overlay,
        // not a shell),
        // so
        // `parse_herdr_pane_list`
        // filters it
        // out, and the
        // remaining
        // panes may
        // still be
        // present in
        // the snapshot
        // — but if herdr
        // itself
        // reports the
        // popup as the
        // ONLY pane
        // (e.g. a fresh
        // session with
        // no other
        // panes yet),
        // the list is
        // empty by
        // design. The
        // debug log
        // path gives
        // the user a
        // way to see
        // what herdr
        // actually
        // returned.
        if backend == "herdr" {
            CheckReport::warn(
                mode,
                format!(
                    "`herdr` backend returned 0 panes (HERDR_PANE_ID={current_pane:?}). \
                     If the TUI is running as a herdr popup, the popup pane itself \
                     is filtered out (it has no shell/cwd) — so the list will be empty \
                     until you have at least one other pane open in the same or another \
                     workspace. Run with `SMARTHISTORY_DEBUG_HERDR=1` and check \
                     `~/.local/cache/smarthistory/herdr-snapshot-debug.log` for the \
                     raw `herdr pane list` response."
                ),
            )
        } else {
            CheckReport::warn(
                mode,
                format!("`{backend}` backend returned 0 panes (you may be the only pane in this session)"),
            )
        }
    } else {
        CheckReport::ok(
            mode,
            format!("`{backend}` backend returned {} pane(s)", panes.len()),
        )
    }
}

/// One group in the panes-mode row tree: a header row (`mode ==
/// "workspace"` — a live tmux/herdr workspace, the configured
/// `Directories` section, or the configured `hosts` section) plus
/// its children, identified by index range within whatever row
/// slice `compute_groups` was called on (`section_rows` in
/// `fetch`, `merged_rows` in `App::select_initial_row`).
pub(crate) struct PaneGroup {
    pub start: usize,
    pub end: usize,
    /// The header row's own `command` text, lowercased once so
    /// `classify_pattern_tokens` doesn't redo it per token.
    pub label_lc: String,
}

/// Segment `rows` into contiguous groups: each `mode == "workspace"`
/// row starts a new group that extends up to (not including) the
/// next `mode == "workspace"` row or the end of the slice. Live
/// workspaces, the configured `Directories` section, and the
/// configured `hosts` section are all `mode == "workspace"` headers
/// (see `configured_sections_into` and `refresh_session_panes_impl`),
/// so this one function segments all of them uniformly.
pub(crate) fn compute_groups(rows: &[HistoryRow]) -> Vec<PaneGroup> {
    let mut groups = Vec::new();
    let mut idx = 0;
    while idx < rows.len() {
        if rows[idx].mode == "workspace" {
            let start = idx;
            let mut end = idx + 1;
            while end < rows.len() && rows[end].mode != "workspace" {
                end += 1;
            }
            groups.push(PaneGroup {
                start,
                end,
                label_lc: rows[start].command.to_lowercase(),
            });
            idx = end;
        } else {
            idx += 1;
        }
    }
    groups
}

/// A group-scoping token must be at least this many characters —
/// otherwise almost every group's label would contain it (e.g. "a"
/// is a substring of nearly any workspace name), making short,
/// ordinary content tokens accidentally scope the list instead of
/// being searched for.
const MIN_GROUP_SCOPE_TOKEN_LEN: usize = 3;

/// Split the panes-mode query pattern into the tokens that should
/// be matched against row content, and the set of group indices
/// (into `groups`, if any) the query scopes down to. A token (at
/// least `MIN_GROUP_SCOPE_TOKEN_LEN` characters) scopes to a group
/// when it's a case-insensitive substring of that group's header
/// label — e.g. `"note claude"` against a `NoteSearch` live
/// workspace splits into content token `"claude"` plus a scope on
/// the `NoteSearch` group, so the whole workspace stays visible
/// while `"claude"` is what actually has to match a pane — the
/// same mechanism that already worked for the fixed `Directories` /
/// `hosts` groups now applies uniformly to live tmux/herdr
/// workspaces too, since both are just `mode == "workspace"` header
/// rows with a label. Group-label matching is always
/// case-insensitive, independent of `case_sensitive` (which only
/// affects how the returned `content_tokens` are later compared
/// against row text).
pub(crate) fn classify_pattern_tokens(
    pattern: &str,
    case_sensitive: bool,
    groups: &[PaneGroup],
) -> (Vec<String>, Option<std::collections::HashSet<usize>>) {
    let mut content_tokens = Vec::new();
    let mut scoped: Option<std::collections::HashSet<usize>> = None;
    for raw_tok in pattern.split_whitespace().filter(|t| !t.is_empty()) {
        let lower = raw_tok.to_lowercase();
        let mut matched_group = false;
        if lower.chars().count() >= MIN_GROUP_SCOPE_TOKEN_LEN {
            for (i, g) in groups.iter().enumerate() {
                if g.label_lc.contains(lower.as_str()) {
                    scoped.get_or_insert_with(std::collections::HashSet::new).insert(i);
                    matched_group = true;
                }
            }
        }
        if !matched_group {
            content_tokens.push(if case_sensitive {
                raw_tok.to_string()
            } else {
                lower
            });
        }
    }
    (content_tokens, scoped)
}

/// Substring-mode content match: every token in `content_tokens`
/// must appear (case already normalized by the caller) in the
/// row's command, comment, or output. An empty `content_tokens`
/// matches every row (vacuous AND) — this is what makes a
/// group-scope-only query (e.g. just `"dir"`) show the WHOLE
/// scoped group rather than narrowing further. Shared by
/// `fetch`'s group-aware filter and `App::select_initial_row`'s
/// smart pane/session/host selection so both use identical
/// matching semantics.
pub(crate) fn row_matches_content_tokens(
    row: &HistoryRow,
    content_tokens: &[String],
    case_sensitive: bool,
) -> bool {
    if case_sensitive {
        content_tokens.iter().all(|tok| {
            row.command.contains(tok) || row.comment.contains(tok) || row.output.contains(tok)
        })
    } else {
        let cmd_lc = row.command.to_lowercase();
        let dir_lc = row.comment.to_lowercase();
        let tab_lc = row.output.to_lowercase();
        content_tokens
            .iter()
            .all(|tok| cmd_lc.contains(tok) || dir_lc.contains(tok) || tab_lc.contains(tok))
    }
}

/// The session-panes filter body, i.e. everything
/// after the leading `*` prefix. Empty when not in
/// panes mode.
pub(crate) fn pattern(app: &App) -> &str {
    if matches(app) {
        let p = app.query_prefixes.panes;
        &app.query[p.len_utf8()..]
    } else {
        ""
    }
}

/// Fetch the panes-mode result set.
///
/// Steps:
/// 1. `App::fetch_session_panes` (called first
///    to refresh the multiplexer snapshot) — this
///    populates `app.session_panes` with the
///    linearised tree of workspaces + panes + the
///    hosts / sessions sections. The actual
///    multiplexer work
///    (`MultiplexerBackend::snapshot_current_panes`)
///    lives in `crate::multiplexer`.
/// 2. Apply the panes-filter (F7/F8/F9) BEFORE
///    the token filter so the user can narrow
///    within the filtered section.
/// 3. Apply the Substring / Fuzzy / Regex token
///    filter. Group-aware: a workspace header is
///    kept if any child pane matches, so searching
///    for a pane command still surfaces the parent
///    workspace header (and vice versa).
use crate::tui::herdr_snapshot_debug_log;

// Test-only switch: when set on the current thread,
// `refresh_session_panes` behaves as if the TUI weren't running
// inside any multiplexer pane, instead of snapshotting the live
// tmux / herdr / Rex session the test process happens to run in
// (`$TMUX_PANE` / `$HERDR_PANE_ID` / `$REX_BLOCK`). Thread-local, so
// a test can set it without racing tests on other threads the way
// mutating the process environment would.
#[cfg(test)]
thread_local! {
    pub(crate) static NO_LIVE_MULTIPLEXER: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

pub(crate) fn fetch(app: &mut App) -> Result<Vec<HistoryRow>> {
    crate::tui::mode::panes::refresh_session_panes(app);
    herdr_snapshot_debug_log(&format!(
        "panes::fetch START: app.session_panes has {} rows \
         (HERDR_PANE_ID={:?}, query={:?}, filter={:?}, \
         sessions={}, hosts={})",
        app.session_panes.len(),
        std::env::var("HERDR_PANE_ID").ok(),
        app.query,
        app.panes_filter,
        app.sessions.len(),
        app.hosts.len()
    ));
    // Apply the panes-filter
    // (toggled by F7 / F8 /
    // F9) BEFORE the token
    // filter so the user can
    // narrow within the
    // filtered section (e.g.
    // `*vim` with the Windows
    // filter on shows only
    // live panes running vim).
    //
    // The filter is on the
    // row's `source` field:
    //   - `Windows` keeps
    //     `pane` + `workspace`
    //     (live multiplexer).
    //   - `Hosts` keeps `hosts`.
    //   - `Sessions` keeps
    //     `sessions`.
    //   - `All` keeps everything.
    //
    // The snapshot stored in
    // `app.session_panes` is
    // ONLY the multiplexer
    // snapshot (workspaces +
    // panes) — the
    // configured sessions
    // and hosts are appended
    // here, on every fetch
    // call, via
    // `configured_sections`.
    // This composition is the
    // fix for the
    // "session_panes grows
    // past the snapshot count"
    // bug where the
    // previous design appended
    // the configured rows at
    // the end of
    // `refresh_session_panes_impl`,
    // and the
    // `session_panes.clear()`
    // calls in
    // `run_tui_to_stdout` (after
    // loading sessions, then
    // after loading hosts) made
    // the impl re-run and
    // re-append the same
    // configured rows each
    // time, ending up with
    // `9 + 8 + 4 + 8 + 4 + 8 + 4
    // = 45` rows instead of
    // the expected
    // `9 + 8 + 4 = 21`. By
    // building the configured
    // rows fresh here (the
    // helper is a pure
    // function over `app.sessions`
    // and `app.hosts`) the
    // count is deterministic.
    if crate::tui::in_shortcut_list(app) {
        return Ok(shortcut_rows(app));
    }
    ensure_directory_sections(app);
    let mut composed: Vec<HistoryRow> = app.session_panes.clone();
    configured_sections_into(&mut composed, app);
    if let Some(rows) = &app.panes_directory_rows {
        composed.extend(rows.iter().cloned());
    }
    let section_rows: Vec<HistoryRow> = if app.panes_filter.is_default() {
        composed
    } else {
        composed
            .iter()
            .filter(|r| match app.panes_filter {
                PanesFilter::All => true,
                PanesFilter::Windows => r.source == "pane" || r.source == "workspace",
                PanesFilter::Hosts => r.source == "hosts",
                PanesFilter::Sessions => r.source == "sessions",
            })
            .cloned()
            .collect()
    };
    let filter = app.panes_pattern().trim();
    let case_sensitive = app.is_case_sensitive();
    // Every whitespace-separated word in the query is a content
    // token that must appear (AND) as a substring of a matching
    // row's own command/comment/output. ALL tokens are always
    // required — e.g. "ship1 host" only matches rows containing
    // both "ship1" and "host" — with exactly one exemption, applied
    // per group (see `remaining_tokens_for_group` below): a token
    // that's a substring of a GROUP's own header label (e.g. "host"
    // -> the `hosts` group's label) is implied for that group's own
    // rows (they're trivially "hosts"), so it's dropped from the AND
    // check for members of THAT group only — every other token still
    // applies there, and the full token list still applies, unexempt,
    // to every other group. If every token in the query happens to be
    // consumed by one group's heading this way (e.g. typing just
    // "hosts"), that group's AND check becomes vacuous and the whole
    // group is shown — but that's a side effect of the AND rule, not
    // a separate "show everything" special case.
    let tokens: Vec<String> = filter
        .split_whitespace()
        .filter(|t| !t.is_empty())
        .map(|t| if case_sensitive { t.to_string() } else { t.to_lowercase() })
        .collect();
    if tokens.is_empty() {
        return Ok(apply_collapsed_groups(
            insert_sessions_group_header(limit_zoxide_rows(section_rows)),
            &app.collapsed_pane_groups,
        ));
    }
    let groups = compute_groups(&section_rows);
    // Lower-cased once per token for the heading-match check below,
    // which (like `classify_pattern_tokens`) is always
    // case-insensitive regardless of `case_sensitive` — a group's
    // own label matches "host" the same whether the user typed
    // "Host" or "host".
    let tokens_lc: Vec<String> = tokens.iter().map(|t| t.to_lowercase()).collect();
    // For group `gi`, the tokens that still have to be checked
    // against each of its own rows — every token EXCEPT one that's a
    // substring of that group's own header label. Substring-mode
    // only; Fuzzy/Regex has no per-token heading exemption (matches
    // `app.query` as one whole pattern via `query_matches_text`
    // instead, unaffected by this).
    let remaining_tokens_for_group = |gi: usize| -> Vec<String> {
        if app.match_algorithm != MatchAlgorithm::Substring {
            return tokens.clone();
        }
        tokens
            .iter()
            .zip(tokens_lc.iter())
            .filter(|(_, lower)| {
                !(lower.chars().count() >= MIN_GROUP_SCOPE_TOKEN_LEN
                    && groups[gi].label_lc.contains(lower.as_str()))
            })
            .map(|(t, _)| t.clone())
            .collect()
    };
    // Per-row match predicate against an explicit token list. Used
    // for both the Substring fast path and the Fuzzy / Regex
    // delegating path (which ignores `toks` and matches the whole
    // query instead).
    let matches_with = |r: &HistoryRow, toks: &[String]| -> bool {
        if app.match_algorithm != MatchAlgorithm::Substring {
            return app.query_matches_text(&r.command)
                || app.query_matches_text(&r.comment)
                || (!r.output.is_empty() && app.query_matches_text(&r.output));
        }
        row_matches_content_tokens(r, toks, case_sensitive)
    };
    // Group-aware filter: the panes-mode rows are already laid
    // out as a linearised tree (`header, child, child, …,
    // header, child, …`) by `fetch_session_panes_impl` +
    // `configured_sections_into` — a header row always has
    // `mode == "workspace"` (live workspace, the `Directories`
    // section, or the `hosts` section), followed by its
    // zero-or-more children (`pane` / `session` / `host`) up to
    // the next header or end of list.
    //
    // Only the header itself is exempt from having to match the
    // query — a group with at least one matching child keeps its
    // header (so the user sees which workspace/section a match
    // belongs to), but non-matching siblings are dropped, not kept
    // along for the ride. E.g. `*Home` shows the `Directories`
    // header plus only the `Home` session, not every other
    // configured session too. Each row is checked against that
    // group's `remaining_tokens_for_group` (see above), so a token
    // consumed by the group's own heading doesn't have to appear in
    // its rows' own text.
    let mut out: Vec<HistoryRow> = Vec::new();
    let mut idx = 0;
    // Tracks the position in `groups` (built by `compute_groups`
    // above, over this same `section_rows`) so it can be passed to
    // `remaining_tokens_for_group` — the two traversals segment
    // `section_rows` identically, so the indices stay in lockstep.
    let mut group_idx = 0usize;
    while idx < section_rows.len() {
        let row = &section_rows[idx];
        if row.mode == "workspace" {
            let group_start = idx;
            let mut group_end = idx + 1;
            while group_end < section_rows.len() && section_rows[group_end].mode != "workspace" {
                group_end += 1;
            }
            let group = &section_rows[group_start..group_end];
            let remaining = remaining_tokens_for_group(group_idx);
            let header = &group[0];
            let matching_children: Vec<HistoryRow> = group[1..]
                .iter()
                .filter(|r| matches_with(r, &remaining))
                .cloned()
                .collect();
            if matches_with(header, &remaining) || !matching_children.is_empty() {
                out.push(header.clone());
                out.extend(matching_children);
            }
            group_idx += 1;
            idx = group_end;
        } else {
            // A stray child that lost its header for any reason
            // (defensive — shouldn't happen given the two
            // builders above always emit header-then-children). No
            // group means no heading exemption, so it's checked
            // against the full, unreduced token list.
            if matches_with(row, &tokens) {
                out.push(row.clone());
            }
            idx += 1;
        }
    }
    Ok(apply_collapsed_groups(
        insert_sessions_group_header(limit_zoxide_rows(out)),
        &app.collapsed_pane_groups,
    ))
}

/// At most this many zoxide rows are shown in the panes view's
/// `zoxide` section — the zoxide database easily holds hundreds of
/// directories, which would otherwise bury the live sessions,
/// `Directories` and `hosts` sections. Applied AFTER the query filter,
/// so it's the top-N (by frecency) of the MATCHING directories; the
/// full list is still one keystroke away in `~` mode.
pub(crate) const PANES_ZOXIDE_LIMIT: usize = 10;

/// Drop every zoxide child row past the first `PANES_ZOXIDE_LIMIT`.
fn limit_zoxide_rows(rows: Vec<HistoryRow>) -> Vec<HistoryRow> {
    let mut seen = 0usize;
    rows.into_iter()
        .filter(|r| {
            if r.mode == "directory" && r.source == "zoxide" {
                seen += 1;
                seen <= PANES_ZOXIDE_LIMIT
            } else {
                true
            }
        })
        .collect()
}

/// Populate `app.panes_directory_rows` (once per TUI session) with
/// the `zoxide` and `worktrees` sections. See
/// `directory_section_rows` for the row shape.
fn ensure_directory_sections(app: &mut App) {
    if app.panes_directory_rows.is_some() {
        return;
    }
    // Never touch the real zoxide database / git repo from unit
    // tests — tests that want these sections set
    // `app.panes_directory_rows` themselves.
    if cfg!(test) {
        app.panes_directory_rows = Some(Vec::new());
        return;
    }
    let zoxide_paths = crate::tui::mode::zoxide::query_zoxide_paths();
    let worktrees = crate::tui::mode::worktree::current_repo_worktrees(app);
    let mut rows = directory_section_rows(zoxide_paths, worktrees, &app.home_list);
    stamp_directory_visits(app, &mut rows);
    app.panes_directory_rows = Some(rows);
}

/// Replace the zoxide/worktree rows' synthetic rank timestamps (they
/// only order `~` / `;` mode; the panes view keeps its own order) with
/// when the user last worked there: the exact directory for zoxide
/// rows, the whole worktree (minus nested worktrees) for worktree rows.
/// Zoxide and worktree rows are then re-sorted most recently visited
/// first (stable), so `limit_zoxide_rows` keeps the most recent zoxide
/// dirs, not zoxide's frecency top.
pub(crate) fn stamp_directory_visits(app: &App, rows: &mut [HistoryRow]) {
    let worktree_paths: Vec<String> = rows
        .iter()
        .filter(|r| r.mode == "directory" && r.source == "worktree")
        .map(|r| r.directory.clone())
        .collect();
    let mut worktree_visits =
        crate::tui::mode::source::last_worktree_visits(&app.conn, &worktree_paths).into_iter();
    for row in rows.iter_mut().filter(|r| r.mode == "directory") {
        row.timestamp = if row.source == "worktree" {
            worktree_visits.next().unwrap_or(0)
        } else {
            last_directory_timestamp(app, &row.directory)
        };
    }
    for source in ["zoxide", "worktree"] {
        let in_group = |r: &HistoryRow| r.mode == "directory" && r.source == source;
        if let Some(start) = rows.iter().position(in_group) {
            let len = rows[start..].iter().take_while(|r| in_group(r)).count();
            rows[start..start + len].sort_by_key(|r| std::cmp::Reverse(r.timestamp));
        }
    }
}

/// Build the panes view's `zoxide` and `worktrees` sections: a
/// `mode == "workspace"` header (collapsible, like `Directories` /
/// `hosts`) followed by the exact rows `~` / `;` mode would show for
/// an empty query — `mode == "directory"`, `source == "zoxide"` /
/// `"worktree"` — so `stage_pane_selection` can hand them to the same
/// staging those modes use. A section with no rows (zoxide not
/// installed, cwd not in a git repo) is omitted entirely. Child ids
/// are re-based far below the other sections' synthetic ids so they
/// never collide with them.
pub(crate) fn directory_section_rows(
    zoxide_paths: Vec<String>,
    worktrees: Vec<crate::tui::mode::worktree::WorktreeEntry>,
    home_list: &[String],
) -> Vec<HistoryRow> {
    let mut out = Vec::new();
    let sections = [
        (
            "zoxide",
            "zoxide directories",
            -30_000,
            -1_000_000,
            crate::tui::mode::zoxide::build_rows(zoxide_paths, &[], home_list),
        ),
        (
            "worktrees",
            "git worktrees of the current repo",
            -35_000,
            -2_000_000,
            crate::tui::mode::worktree::build_rows(worktrees, &[], home_list),
        ),
    ];
    for (label, comment, header_id, child_base, children) in sections {
        let Some(source) = children.first().map(|r| r.source.clone()) else {
            continue;
        };
        out.push(HistoryRow {
            id: header_id,
            command: label.to_string(),
            session_id: label.to_string(),
            comment: comment.to_string(),
            mode: "workspace".to_string(),
            source,
            ..Default::default()
        });
        out.extend(children.into_iter().enumerate().map(|(idx, mut row)| {
            row.id = child_base - idx as i64;
            row
        }));
    }
    out
}

/// Prepend a synthetic `# Sessions` header directly above the first
/// live tmux/herdr workspace row in `rows` (a `mode == "workspace"`
/// row with `source == "workspace"`, as opposed to the
/// `Directories`/`hosts` sections' own header rows, whose `source`
/// is `"sessions"` / `"hosts"`) — purely a presentational wrapper so
/// live sessions read as one group (`# Sessions` -> `## <workspace>`
/// -> panes), matching the `Directories`/`hosts` sections' own
/// `# `-headed look:
///
/// ```md
/// # Sessions
/// ## Smarthistory
///     zsh
/// ## Home
///     zsh
/// ```
///
/// Applied as the LAST step on every return path of `fetch` (both
/// the unfiltered early-return and the group-aware-filtered path),
/// so it reflects whatever survived filtering rather than
/// participating in the filter/group-scoping machinery itself — a
/// `Sessions` row inserted BEFORE filtering would need its own
/// group-scoping semantics (typing "session" would need to mean
/// "show every live workspace", a much bigger behavior change than
/// this purely visual grouping) and could vanish or duplicate across
/// the various filter paths (F7/F8/F9, group-scoping, fuzzy/regex).
/// A no-op when there's no live workspace row left after filtering —
/// same as how the `Directories`/`hosts` headers only appear when
/// they have at least one surviving row.
fn insert_sessions_group_header(mut rows: Vec<HistoryRow>) -> Vec<HistoryRow> {
    let Some(pos) = rows
        .iter()
        .position(|r| r.mode == "workspace" && r.source == "workspace")
    else {
        return rows;
    };
    rows.insert(
        pos,
        HistoryRow {
            id: -15_000,
            command: "Sessions".to_string(),
            directory: String::new(),
            session_id: String::new(),
            exit_code: 0,
            timestamp: 0,
            comment: String::new(),
            output: String::new(),
            mode: "workspace".to_string(),
            source: "workspace-group".to_string(),
            ..Default::default()
        },
    );
    rows
}

/// Remove the children of any COLLAPSED group header (`Sessions`,
/// `Directories`, `hosts` — see `App::toggle_pane_group_collapsed`)
/// from `rows`, leaving the header row itself visible (its render
/// marker shows a `▸` instead of `▾` — see `render_row`). An
/// individual live workspace's own `## <label>` sub-heading is never
/// itself collapsible, but collapsing the `Sessions` super-header
/// hides the WHOLE subtree — every live workspace sub-heading AND
/// their panes, not just its immediate rows — which is why this
/// walks by `source`, not by the next `mode == "workspace"` boundary
/// the way `compute_groups` does: `Directories`/`hosts` are each
/// followed directly by their own (non-header) children with no
/// intermediate sub-heading level, but `Sessions` is followed by
/// however many `## ` live-workspace headers happen to be live, each
/// with their own pane children.
fn apply_collapsed_groups(
    rows: Vec<HistoryRow>,
    collapsed: &std::collections::HashSet<String>,
) -> Vec<HistoryRow> {
    if collapsed.is_empty() {
        return rows;
    }
    let mut out = Vec::with_capacity(rows.len());
    let mut idx = 0;
    while idx < rows.len() {
        let row = rows[idx].clone();
        let is_group_header = row.mode == "workspace"
            && matches!(
                row.source.as_str(),
                "workspace-group" | "sessions" | "hosts" | "zoxide" | "worktree"
            );
        let is_collapsed = is_group_header && collapsed.contains(&row.command);
        idx += 1;
        out.push(row.clone());
        if !is_collapsed {
            continue;
        }
        if row.source == "workspace-group" {
            // `Sessions`: skip every live-workspace sub-heading and
            // pane until the next non-live-session row (the
            // `Directories`/`hosts` header, or end of list).
            while idx < rows.len() && matches!(rows[idx].source.as_str(), "workspace" | "pane") {
                idx += 1;
            }
        } else {
            // `Directories` / `hosts`: skip until the next
            // `mode == "workspace"` row (any source) or end.
            while idx < rows.len() && rows[idx].mode != "workspace" {
                idx += 1;
            }
        }
    }
    out
}

/// Build the configured-sessions
/// and configured-hosts rows that
/// are appended to the panes-mode
/// list, and push them onto the
/// caller-provided `Vec<HistoryRow>`.
/// Lives in its own helper so
/// `panes::fetch` and the snapshot
/// path don't drift apart on the row
/// shape (the staging layer
/// `stage_directory_selection`
/// depends on every field
/// being set the same way:
///
/// - `mode = "workspace"` for the
///   header row (so the renderer
///   uses the `# ` accent prefix).
/// - `mode = "session"` /
///   `mode = "host"` for the
///   children.
/// - `source = "sessions"` /
///   `source = "hosts"` so the
///   panes-filter (F7/F8/F9) can
///   scope the list to one section.
/// - `session_id` set on the
///   children so the matcher in
///   `stage_directory_selection`
///   can identify "this is the
///   configured X".
///
/// Extracted from
/// `refresh_session_panes_impl`
/// so the snapshot and the
/// configured rows can be
/// built independently and
/// composed in `panes::fetch`.
/// The original code appended
/// the configured rows at the
/// end of `refresh_session_panes_impl`,
/// which had a subtle
/// interaction with the
/// `session_panes.clear()` calls
/// in `run_tui_to_stdout`: each
/// clear triggered a re-run of
/// the impl (the
/// `is_empty()` guard became
/// true), which re-appended
/// the configured rows on top
/// of the new snapshot. After
/// three clears (initial,
/// after-load-sessions,
/// after-load-hosts) the list
/// had grown to `9 + 8 + 4 +
/// 8 + 4 + 8 + 4` rows
/// instead of the expected
/// `9 + 8 + 4`. Composing
/// the rows fresh in `fetch`
/// (which runs on every refresh)
/// keeps the list at exactly
/// `snapshot + sessions + hosts`
/// regardless of how many times
/// the snapshot itself was
/// rebuilt.
fn configured_sections_into(out: &mut Vec<HistoryRow>, app: &App) {
    if !app.sessions.is_empty() {
        out.push(HistoryRow {
            id: -20_000,
            // Displayed group label. Renamed from "sessions" to
            // "Directories" — these are directory quick-launch
            // shortcuts (`session.N` config entries), not tmux/herdr
            // sessions in the multiplexer sense, and "sessions" read
            // confusingly next to the live `# <workspace>` headers
            // above it. The internal `source`/`session_id`
            // ("sessions") are unchanged — only this display text
            // moved — so `PanesFilter::Sessions`, the F9 keybinding,
            // and `stage_directory_selection`'s row matching all
            // keep working without any other change.
            command: "Directories".to_string(),
            directory: String::new(),
            session_id: "sessions".to_string(),
            exit_code: 0,
            timestamp: 0,
            comment: "configured sessions".to_string(),
            output: String::new(),
            mode: "workspace".to_string(),
            source: "sessions".to_string(),
            ..Default::default()
        });
        let mut next_session_id: i64 = -20_000;
        let first_session = out.len();
        for s in &app.sessions {
            next_session_id -= 1;
            out.push(HistoryRow {
                id: next_session_id,
                command: s.command.clone(),
                directory: s.directory.clone(),
                session_id: s.command.clone(),
                exit_code: 0,
                timestamp: last_directory_timestamp(app, &s.directory),
                comment: s.comment.clone(),
                output: String::new(),
                mode: "session".to_string(),
                source: "sessions".to_string(),
                ..Default::default()
            });
        }
        // Most recently visited first; stable, so ties (and the
        // never-visited `0`s at the end) keep config order.
        out[first_session..].sort_by_key(|r| std::cmp::Reverse(r.timestamp));
    }
    if !app.hosts.is_empty() {
        out.push(HistoryRow {
            id: -25_000,
            command: "hosts".to_string(),
            directory: String::new(),
            session_id: "hosts".to_string(),
            exit_code: 0,
            timestamp: 0,
            comment: "configured hosts".to_string(),
            output: String::new(),
            mode: "workspace".to_string(),
            source: "hosts".to_string(),
            ..Default::default()
        });
        let mut next_host_id: i64 = -25_000;
        let first_host = out.len();
        for (idx, h) in app.hosts.iter().enumerate() {
            next_host_id -= 1;
            // Show when this host was last actually connected to,
            // rather than the row's own timestamp (which has nothing
            // to be — this row is synthesized from config, not a real
            // `history` entry). `App::host_defs` is index-aligned with
            // `app.hosts` (both built from `Config::hosts`/
            // `Config::host_defs` in the same iteration order), so
            // `idx` recovers the full `HostDef` needed to reconstruct
            // the exact `ssh` command line the TUI stages for this
            // host.
            let timestamp = app
                .host_defs
                .get(idx)
                .map(|def| last_ssh_connection_timestamp(app, &def.ssh_command()))
                .unwrap_or(0);
            out.push(HistoryRow {
                id: next_host_id,
                command: h.command.clone(),
                directory: h.directory.clone(),
                session_id: String::new(),
                exit_code: 0,
                timestamp,
                comment: h.comment.clone(),
                output: String::new(),
                mode: "host".to_string(),
                source: "hosts".to_string(),
                ..Default::default()
            });
        }
        // Most recently connected first; stable, so never-connected
        // hosts keep config order. Safe to reorder: staging decodes the
        // `host_defs` position from each row's id, not its position.
        out[first_host..].sort_by_key(|r| std::cmp::Reverse(r.timestamp));
    }
}

/// Most recent time `ssh_command` (the exact string `HostDef::
/// ssh_command` builds, and the one `stage_pane_selection` stages into
/// the pane for the user to run) appears as a `history.command` value.
/// The shell integration logs every command the user actually runs
/// there, so this is "when did I last connect to this host", not "when
/// was the config loaded" (which is what the row's own `timestamp`
/// would otherwise be — always the zero/epoch sentinel, since a host
/// row is synthesized from config, not a real history entry).
///
/// Matches on the full command string (flags, user, target, and all) —
/// an exact match, not a prefix/substring search — so a config change
/// (different port, identity, or user) correctly stops matching old
/// connections rather than crediting the host with a "last connected"
/// time under a since-changed identity. Filters via `history`'s
/// existing `idx_history_dedup` index (leading column `command`), so
/// this is an index seek, not a full table scan, even on a large
/// history.
///
/// Returns `0` (the existing "never" sentinel `render_row` already
/// handles) when there's no matching history — never connected yet, or
/// the config changed since the last connection.
/// Most recent history entry run in `dir`, i.e. when the user was last
/// there; `0` when never. Seeks `idx_history_directory_ts`. `dir` is
/// canonicalized the same way `add` stores it (`~/` config paths
/// expand with a trailing slash; history has none).
pub(crate) fn last_directory_timestamp(app: &App, dir: &str) -> i64 {
    if dir.is_empty() {
        return 0;
    }
    app.conn
        .query_row(
            "SELECT MAX(timestamp) FROM history WHERE directory = ?1",
            [crate::util::canonicalize_directory(dir)],
            |row| row.get::<_, Option<i64>>(0),
        )
        .ok()
        .flatten()
        .unwrap_or(0)
}

fn last_ssh_connection_timestamp(app: &App, ssh_command: &str) -> i64 {
    app.conn
        .query_row(
            "SELECT MAX(timestamp) FROM history WHERE command = ?1",
            [ssh_command],
            |row| row.get::<_, Option<i64>>(0),
        )
        .ok()
        .flatten()
        .unwrap_or(0)
}


    /// Populate `app.session_panes` from
    /// `tmux list-panes -s` (the *current*
    /// session only — `-s` limits to the
    /// session the TUI is running in, unlike
    /// `-a` which walks every session). The
    /// current pane (`$TMUX_PANE`) is excluded
    /// so the user never sees the pane they're
    /// in. Idempotent — runs at most once per
    /// TUI session; subsequent calls return
    /// immediately (the pane set doesn't
    /// change while the TUI is the foreground
    /// process). Failure modes are silent
    /// (same contract as `fetch_tmux_windows`):
    /// `tmux` not on PATH, not in a tmux
    /// session, or the subprocess hangs past
    /// `TMUX_PANE_PROBE_TIMEOUT_MS` → the
    /// cache stays empty and the user sees an
    /// empty list.
    ///
    /// Each pane becomes a `HistoryRow`:
    /// - `command` (primary text) = the
    ///   pane's current command
    ///   (`#{pane_current_command}`, e.g.
    ///   `zsh`, `vim`, `cargo`).
    /// - `comment` (secondary text) = the
    ///   pane's cwd shortened to `~/x`.
    /// - `directory` = the full canonical cwd.
    /// - `session_id` = the pane id (`%N`),
    ///   used as the `select-pane -t` target.
    /// - `output` = the pane's global window
    ///   id (`@N`), used as the
    ///   `select-window -t` target so the
    ///   jump works even when the pane is
    ///   in a different window than the
    ///   current one (plain `select-pane`
    ///   does NOT switch windows).
    /// - `source` = `"pane"`.
    /// - `id` = synthetic decreasing negative.
    pub(crate) fn refresh_session_panes(app: &mut App) {
        if !app.session_panes.is_empty() {
            return;
        }
        #[cfg(test)]
        if NO_LIVE_MULTIPLEXER.with(std::cell::Cell::get) {
            return;
        }
        // The pane id the TUI is
        // running in. tmux sets
        // `$TMUX_PANE` for every
        // pane; herdr sets
        // `$HERDR_PANE_ID` for
        // every pane. Either is
        // a valid exclude-target
        // (jumping to ourselves
        // would be a no-op). We
        // bail early only when
        // NEITHER is set AND the
        // herdr fallback
        // (`herdr pane current`)
        // can't determine it
        // either — that means
        // the user isn't running
        // inside a multiplexer
        // pane at all (so there
        // are no sibling panes to
        // jump to and the
        // snapshot would be
        // wasted work).
        //
        // The previous code
        // checked `$TMUX_PANE`
        // only, which silently
        // zeroed the panes list
        // for herdr users (they
        // have `HERDR_PANE_ID`
        // set but not `TMUX_PANE`),
        // surfacing as the
        // user-reported bug
        // "there are no panes
        // visible when I switch
        // to the panes prefix".
        //
        // The herdr-popup case
        // is the most subtle
        // shape of the same
        // bug: when the TUI is
        // launched as a herdr
        // popup, herdr may NOT
        // pass `HERDR_PANE_ID`
        // to the popup's process
        // (the user's debug log
        // shows
        // `HERDR_PANE_ID=None`
        // in that case). We
        // fall back to
        // `herdr pane current`,
        // which returns the
        // calling process's own
        // pane id (the popup
        // itself when running
        // as a popup; the
        // user's shell pane
        // when running from a
        // regular shell).
        let current_pane = std::env::var("TMUX_PANE")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                std::env::var("HERDR_PANE_ID")
                    .ok()
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                // Rex sets `$REX_BLOCK` in every terminal it opens.
                std::env::var("REX_BLOCK")
                    .ok()
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                // Popup fallback. When
                // `HERDR_PANE_ID` is
                // unset (e.g. the TUI
                // runs as a herdr
                // popup and herdr
                // didn't pass the var
                // through), ask herdr
                // for the calling
                // process's own pane.
                // `herdr pane current`
                // returns the
                // calling process's
                // pane id in BOTH the
                // shell case and the
                // popup case, so this
                // is a safe fallback
                // regardless of how
                // the TUI was
                // launched. We only
                // try this when herdr
                // is on PATH (the
                // `Command::new("herdr")`
                // would fail
                // otherwise; the
                // `herdr_current_pane_id`
                // function logs the
                // failure to the
                // debug log). Gated
                // on the `herdr`
                // feature so the
                // tmux-only build
                // doesn't try to
                // link the herdr
                // fallback.
                #[cfg(feature = "herdr")]
                {
                    if std::env::var("HERDR_PANE_ID").is_err() {
                        crate::tui::herdr_snapshot_debug_log(
                            "HERDR_PANE_ID unset; falling back to `herdr pane current`",
                        );
                        return crate::multiplexer::herdr_current_pane_id();
                    }
                }
                None
            });
        let current_pane = match current_pane {
            Some(p) => p,
            // Neither env var set
            // AND herdr couldn't
            // tell us either —
            // the user isn't inside
            // a multiplexer pane.
            // Bail rather than
            // spawn a snapshot that
            // would have nothing
            // useful to return.
            None => return,
        };
        crate::tui::mode::panes::refresh_session_panes_impl(app, &current_pane);
    }

    /// The implementation of `fetch_session_panes`,
    /// separated so tests can inject the "current
    /// pane" id directly (env-var mutation is
    /// `unsafe` since Rust 1.66 and is racy under
    /// the parallel test runner). `current_pane`
    /// is the pane id to EXCLUDE from the list
    /// (the one the TUI is running in). Reads
    /// `list-panes -s` and caches the parsed
    /// panes into `app.session_panes`.
    pub(crate) fn refresh_session_panes_impl(app: &mut App, current_pane: &str) {
        // Delegate the snapshot
        // to the configured backend's
        // `snapshot_current_panes`. The
        // backend returns one row per
        // pane the user can switch to
        // (every pane across every
        // session / workspace, excluding
        // the one the TUI is running in).
        // The backend's
        // `CurrentPaneInfo` carries a
        // `session_label` (tmux: the
        // session name; herdr: the
        // workspace id) and a
        // `tab_id` (the parent window /
        // tab the pane lives in).
        //
        // The display layout the user
        // asked for is a **tree**:
        // one "header" row per
        // session / workspace, with
        // its panes indented
        // underneath. So we group the
        // backend rows by
        // `session_label` (preserving
        // first-seen order) and emit
        // a `workspace` row, then its
        // `pane` rows, for each group.
        //
        // The pane the TUI is running
        // in (passed as `current_pane`
        // by the caller; for herdr
        // this is `HERDR_PANE_ID` like
        // `wB:p1`) is excluded — the
        // user never sees a "switch to
        // myself" row.
        let now_epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let backend_rows = crate::tui::mode::panes::backend_pane_rows(app, current_pane);

        // First pass: build a
        // (session_label → Vec<pane_record>)
        // map preserving first-seen
        // order. Panes with no resolvable
        // absolute path are dropped (same
        // defensive filter as the
        // directories-mode fetch).
        // The `is_last` flag is carried
        // through so we can bubble the
        // containing workspace to the
        // top of the list afterwards.
        //
        // Each `pane_record` carries the
        // pane's `last_touched` epoch
        // (i64::MIN when absent, so it
        // sorts last) so the second pass
        // can sort within each group
        // without a second map lookup.
        use std::collections::BTreeMap;
        let mut order: Vec<String> = Vec::new();
        type GroupedPane = (crate::multiplexer::CurrentPaneInfo, String, String, i64, i64);
        let mut grouped: BTreeMap<String, Vec<GroupedPane>> = BTreeMap::new();
        // Decreasing synthetic ids so
        // the rows sort consistently
        // under any timestamp-DESC sort.
        let mut next_id: i64 = -1;
        // Stamp the `is_last` pane on
        // first sight if it doesn't
        // already have a `last_touched`
        // entry. This handles the
        // cold-start case where the user
        // has never pressed Enter on a
        // pane in this TUI session
        // (the persisted `pane_last_touched`
        // map only has explicit user
        // actions, not multiplexer-reported
        // "currently focused" state). The
        // bump is conditional on the
        // entry being absent so we don't
        // overwrite an explicit user
        // action that happened earlier
        // in the same launch.
        let now_epoch_for_cold_start = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        // The workspace containing the
        // currently-focused pane (per
        // the multiplexer's `is_last`).
        // Captured during pass 1 and
        // used in pass 2 to pin that
        // workspace to the second
        // position in the outer list
        // (so the user sees the OTHER
        // workspaces they're most
        // likely to switch to on top,
        // rather than the one they're
        // already in). The first pane
        // in pass 1 with `is_last: true`
        // wins; if no pane has the
        // flag (rare — the multiplexer
        // only reports it after the
        // user has been active) the
        // field stays `None` and the
        // sort falls through to the
        // pure max-touched order.
        let mut current_workspace_label: Option<String> = None;
        for pr in backend_rows {
            if std::env::var("SMARTHISTORY_DEBUG_TMUX").is_ok() {
                eprintln!(
                    "[debug] pass 1: considering pr.pane_id={:?} session_label={:?} cwd={:?}",
                    pr.pane_id, pr.session_label, pr.path
                );
            }
            if pr.pane_id.is_empty() || pr.pane_id == current_pane {
                if std::env::var("SMARTHISTORY_DEBUG_TMUX").is_ok() {
                    eprintln!(
                        "[debug]   DROPPED: empty pane_id or matches current_pane={:?}",
                        current_pane
                    );
                }
                continue;
            }
            let path_raw = pr.path.clone();
            if path_raw.is_empty() {
                if std::env::var("SMARTHISTORY_DEBUG_TMUX").is_ok() {
                    eprintln!("[debug]   DROPPED: path_raw empty");
                }
                continue;
            }
            // herdr sometimes reports shell-shortened `~/x` paths.
            // We expand them to absolute form here. NOTE: this uses
            // `expand_home_to_absolute`, NOT `expand_home` —
            // `expand_home` is misnamed and actually calls
            // `shorten_home_path` (which goes the OTHER direction,
            // absolute → `~/x`). The previous code used `expand_home`
            // and silently shortened paths like
            // `/Users/har/smarthistory/smarthistory` to
            // `~/smarthistory/smarthistory`, which then failed the
            // `starts_with('/')` check below and got dropped.
            // That was the user's bug: only some workspaces' panes
            // showed up in the `*` mode list because the others'
            // cwds got shortened (and dropped) here.
            let abs_path =
                crate::util::expand_home_to_absolute(&path_raw, &app.home_list).into_owned();
            if !abs_path.starts_with('/') {
                if std::env::var("SMARTHISTORY_DEBUG_TMUX").is_ok() {
                    eprintln!(
                        "[debug]   DROPPED: abs_path={:?} doesn't start with '/'",
                        abs_path
                    );
                }
                continue;
            }
            let full_path = crate::util::canonicalize_directory(&abs_path);
            if full_path.is_empty() {
                if std::env::var("SMARTHISTORY_DEBUG_TMUX").is_ok() {
                    eprintln!(
                        "[debug]   DROPPED: canonicalize_directory({:?}) returned empty",
                        abs_path
                    );
                }
                continue;
            }
            let short_dir =
                crate::util::shorten_home_path(&full_path, &app.home_list).into_owned();
            let id = next_id;
            next_id -= 1;
            let label = pr.session_label.clone();
            if !grouped.contains_key(&label) {
                order.push(label.clone());
            }
            // Track the workspace
            // containing the
            // currently-focused pane
            // (the multiplexer's
            // `is_last`). Used in
            // pass 2 to pin that
            // workspace to the
            // second position in the
            // outer list (so the
            // user sees the OTHER
            // workspaces they're
            // most likely to switch
            // to on top, rather
            // than the one they're
            // already in). Only the
            // first hit wins; the
            // multiplexer's snapshot
            // usually has exactly
            // one `is_last` pane,
            // but if there are
            // several, the
            // first-seen one is
            // canonical.
            if pr.is_last && current_workspace_label.is_none() {
                current_workspace_label = Some(label.clone());
            }
            // The last pane gets a
            // cold-start stamp (if no
            // existing `last_touched`
            // entry) so it bubbles to
            // the top of its group on
            // the first refresh, and
            // its workspace header
            // bubbles to the top of
            // the outer list. The
            // pre-existing UX where
            // the currently-focused
            // pane is at the top of
            // its workspace is
            // preserved. (See the
            // cold-start block below
            // for the actual stamp.)
            //
            // Resolve this pane's
            // `last_touched` from the
            // persisted map. Absent
            // entries sort last
            // (i64::MIN). For the
            // cold-start case (no
            // entry yet), the
            // currently-focused pane
            // (the multiplexer's
            // `is_last`) gets stamped
            // to "now" so it bubbles
            // to the top of its
            // group on the very
            // first refresh. This
            // preserves the
            // pre-existing UX where
            // the currently-active
            // pane is always at the
            // top of its workspace.
            let touched = if let Some(ts) =
                app.pane_last_touched.get(&pr.pane_id)
            {
                *ts
            } else if pr.is_last {
                app.pane_last_touched
                    .insert(pr.pane_id.clone(), now_epoch_for_cold_start);
                now_epoch_for_cold_start
            } else {
                i64::MIN
            };
            grouped.entry(label).or_default().push((
                pr.clone(),
                short_dir,
                full_path,
                id,
                touched,
            ));
        }

        // Second pass: emit
        // (workspace_header, then
        // its pane children) for
        // each group.
        //
        // Sort order:
        //
        // 1. Within each group, panes
        //    are sorted by
        //    `last_touched DESC`,
        //    stable (newest first;
        //    never-touched panes fall
        //    to the bottom in
        //    first-seen order).
        // 2. The outer `order` is
        //    sorted by the MAX
        //    `last_touched` of each
        //    group's panes, DESC,
        //    stable. So the workspace
        //    containing the
        //    most-recently-focused
        //    pane floats to the top.
        //
        // The legacy `is_last` bubble
        // is replaced by the
        // `pane_last_touched` map.
        // When the map is empty (cold
        // start, never focused a
        // pane), the cold-start
        // stamp in pass 1 above
        // ensures the
        // currently-focused pane (per
        // the multiplexer's
        // `is_last`) gets a fresh
        // `now` stamp and therefore
        // floats to the top of its
        // group, which in turn floats
        // its workspace to the top
        // of the list — i.e. the
        // same UX as before, just
        // now backed by a
        // persistent map.
        //
        // Stable sort by max-touched
        // is used so the original
        // first-seen order is
        // preserved as a
        // deterministic tiebreaker.
        let max_touched = |label: &String| -> i64 {
            grouped
                .get(label)
                .and_then(|v| v.iter().map(|(_, _, _, _, t)| *t).max())
                .unwrap_or(i64::MIN)
        };
        // Snapshot the original
        // first-seen positions so the
        // stable sort falls back to
        // them on tie.
        let first_seen_index: std::collections::HashMap<String, usize> = order
            .iter()
            .enumerate()
            .map(|(i, l)| (l.clone(), i))
            .collect();
        order.sort_by(|a, b| {
            let ta = max_touched(a);
            let tb = max_touched(b);
            tb.cmp(&ta).then_with(|| {
                first_seen_index
                    .get(a)
                    .copied()
                    .unwrap_or(usize::MAX)
                    .cmp(&first_seen_index.get(b).copied().unwrap_or(usize::MAX))
            })
        });
        // Pin the currently-focused
        // workspace to the second
        // position (index 1) in the
        // outer list. The user is
        // already in this workspace;
        // putting it on top would
        // make the OTHER workspaces
        // (the ones they'd actually
        // want to switch to) harder
        // to reach. Index 0 is the
        // "top" of the list in the
        // renderer, so removing the
        // current workspace from its
        // current sorted position
        // and inserting it at index
        // 1 (after position 0) is
        // the right move.
        //
        // The current workspace is
        // almost always the one with
        // the highest max-touched
        // (the cold-start stamp +
        // any in-session user
        // action), so before this
        // step it was at position 0.
        // After this step, the
        // second-highest is at
        // position 0, and the
        // current is at position
        // 1. When there's only one
        // workspace total, the
        // remove-and-insert is a
        // no-op.
        //
        // The pin is unconditional:
        // even when the current
        // workspace is already at
        // position 0, we move it
        // to position 1, because
        // the user explicitly asked
        // "always put the current
        // group on the second
        // place" — the
        // current-workspace
        // position should be
        // deterministic regardless
        // of how recently the user
        // has touched it.
        if let Some(ref cur) = current_workspace_label
            && let Some(pos) = order.iter().position(|l| l == cur) {
                let l = order.remove(pos);
                // Clamp the insert
                // position to 1 so
                // a list with only
                // one workspace
                // doesn't panic on
                // `insert(1, _)` (a
                // one-element Vec
                // has indices 0
                // only). When the
                // list has zero
                // or one entry,
                // the current
                // workspace is
                // the only one
                // and there's
                // nowhere to put
                // it but at
                // position 0 —
                // which is also
                // position 1 in
                // a 1-element
                // list (the same
                // index). We
                // special-case
                // this rather
                // than skipping
                // the insert
                // entirely,
                // because the
                // `remove`
                // above would
                // leave the
                // list empty.
                let insert_at = if order.is_empty() {
                    0
                } else {
                    1.min(order.len())
                };
                order.insert(insert_at, l);
            }
        // Within each group: stable
        // sort by `last_touched` DESC
        // (the 5th tuple element).
        // Stable so the
        // first-seen order is the
        // tiebreaker.
        for entries in grouped.values_mut() {
            entries.sort_by_key(|a| std::cmp::Reverse(a.4));
        }

        let mut panes: Vec<HistoryRow> = Vec::new();
        if std::env::var("SMARTHISTORY_DEBUG_TMUX").is_ok() {
            eprintln!(
                "[debug] pass 2: order={:?} (sorted by max last_touched DESC), grouped.keys={:?}",
                order,
                grouped.keys().collect::<Vec<_>>()
            );
            for (k, v) in &grouped {
                eprintln!("[debug]   grouped[{:?}] has {} entries", k, v.len());
            }
        }
        for label in &order {
            let entries = grouped.get(label).cloned().unwrap_or_default();
            if entries.is_empty() {
                continue;
            }
            // `entries` is already
            // sorted by `last_touched`
            // DESC (stable) by the
            // within-group sort above.
            // The legacy `is_last`
            // bubble is gone — the
            // cold-start stamp in
            // pass 1 handles that
            // case.

            // The workspace header
            // row. `command` is the
            // session/workspace label
            // itself (what the user
            // sees as the row's
            // primary text);
            // `session_id` is the
            // label too (passed to
            // `focus_session` on
            // selection). The pane
            // count + agent summary
            // goes in `comment` as
            // a secondary hint.
            let agent_count = entries
                .iter()
                .filter(|(pr, _, _, _, _)| !pr.current_command.is_empty())
                .count();
            let waiting_count = entries
                .iter()
                .filter(|(pr, _, _, _, _)| pr.agent_waiting)
                .count();
            let summary = format!(
                "{} pane{}{}{}",
                entries.len(),
                if entries.len() == 1 { "" } else { "s" },
                if agent_count > 0 {
                    format!(
                        ", {} agent{}",
                        agent_count,
                        if agent_count == 1 { "" } else { "s" }
                    )
                } else {
                    String::new()
                },
                if waiting_count > 0 {
                    format!(", {waiting_count} waiting")
                } else {
                    String::new()
                }
            );
            panes.push(HistoryRow {
                id: next_id,
                command: label.clone(),
                directory: entries
                    .first()
                    .map(|(_, _, full, _, _)| full.clone())
                    .unwrap_or_default(),
                // The workspace ID (`wB`, `wE`,
                // etc.) — used as the focus
                // target by `select_for_run`'s
                // workspace-row branch
                // (`app.multiplexer.focus_session(session_id)`).
                // The DISPLAY text the
                // user sees (e.g. "smarthistory",
                // "dir: Downloads") is in
                // `command` and is the backend's
                // `session_label` (resolved from
                // `herdr workspace list`'s `label`
                // field). Keep these separate:
                // `session_id` is what herdr's
                // `workspace focus` accepts,
                // `command` is what the user
                // recognizes.
                session_id: entries
                    .first()
                    .map(|(pr, _, _, _, _)| pr.window_id.clone())
                    .unwrap_or_default(),
                exit_code: 0,
                timestamp: now_epoch,
                comment: summary,
                output: String::new(),
                mode: "workspace".to_string(),
                source: "workspace".to_string(),
                agent_waiting: waiting_count > 0,

                ..Default::default()
            });
            next_id -= 1;
            // Then the pane rows.
            // Each is indented in the
            // renderer (we drop the
            // `[label]` badge since
            // the workspace header
            // above already identifies
            // it). `tab_id` is stashed
            // in `output` so
            // `select_for_run`'s
            // pane-row branch can pass
            // it to `focus_pane`.
            for (pr, short_dir, full_path, id, _touched) in entries {
                let agent = pr.current_command.clone();
                let agent_waiting = pr.agent_waiting;
                panes.push(HistoryRow {
                    id,
                    command: agent.clone(),
                    directory: full_path,
                    session_id: pr.pane_id.clone(),
                    exit_code: 0,
                    timestamp: now_epoch,
                    comment: short_dir,
                    output: pr.tab_id.clone(),
                    mode: "pane".to_string(),
                    source: "pane".to_string(),
                    // Stash the agent name
                    // separately so the
                    // `process_pane_cmdlines`
                    // background patch can
                    // dedup against the
                    // ORIGINAL value (not
                    // the just-patched
                    // `command`). See the
                    // `pane_agent` field
                    // doc for the full
                    // reasoning.
                    pane_agent: agent,
                    agent_waiting,

                    ..Default::default()
                });
            }
        }
        // Diagnostic: dump
        // the row count +
        // structure right
        // before we commit
        // to `session_panes`.
        // The grouping logic
        // (BTreeMap + first-seen
        // order) is subtle and
        // a regression here
        // would silently drop
        // whole workspaces.
        // The eprintln is
        // gated on the
        // `SMARTHISTORY_DEBUG_TMUX`
        // env var (same flag
        // the existing tmux-
        // filter debug logs
        // watch) so it doesn't
        // run in production
        // for users who don't
        // want noise.
        if std::env::var("SMARTHISTORY_DEBUG_TMUX").is_ok() {
            let ws_count = panes.iter().filter(|r| r.mode == "workspace").count();
            let pane_count = panes.iter().filter(|r| r.mode == "pane").count();
            eprintln!(
                "[debug] fetch_session_panes_impl: emitting {} rows ({} workspace headers, {} pane children)",
                panes.len(),
                ws_count,
                pane_count
            );
            for r in &panes {
                eprintln!(
                    "[debug]   mode={:?} session_id={:?} command={:?} comment={:?}",
                    r.mode, r.session_id, r.command, r.comment
                );
            }
        }
        app.session_panes = panes;
        // The configured sessions
        // and hosts are NOT
        // appended here. They
        // are appended in
        // `panes::fetch` via
        // `configured_sections_into`,
        // which runs on every
        // fetch. The previous
        // design appended them
        // here, which interacted
        // badly with the
        // `session_panes.clear()`
        // calls in
        // `run_tui_to_stdout` (one
        // after loading sessions,
        // one after loading
        // hosts): each clear
        // triggered a re-run of
        // the impl (the
        // `is_empty()` guard
        // became true), which
        // re-appended the same
        // configured rows on top
        // of the new snapshot.
        // After three clears the
        // list had grown to
        // roughly 2.1× the
        // expected count
        // (each clear added
        // another full set of
        // sessions + hosts).
        // Composing the rows
        // fresh in `fetch` keeps
        // the list at exactly
        // `snapshot + sessions + hosts`
        // regardless of how many
        // times the snapshot was
        // rebuilt.
        herdr_snapshot_debug_log(&format!(
            "refresh_session_panes_impl END: session_panes total = {} rows \
             (snapshot only; sessions+hosts appended by panes::fetch; HERDR_PANE_ID={:?})",
            app.session_panes.len(),
            std::env::var("HERDR_PANE_ID").ok()
        ));
        // Bump the snapshot id and spawn an
        // asynchronous cmdline lookup for every
        // pane row in the new snapshot. The
        // background thread is the herdr path's
        // way of getting the running process's
        // command line (`nvim config.toml`,
        // `ssh har@host`, …) without blocking
        // the first render — the panes view is
        // shown immediately with the agent name,
        // and the cmdline is patched in later
        // when the lookup completes (see
        // `process_pane_cmdlines`).
        //
        // We also cancel any in-flight lookup
        // from a previous snapshot — its results
        // would be stale (the panes may have
        // changed since) and could overwrite the
        // new snapshot's rows.
        app.panes_snapshot_id = app.panes_snapshot_id.wrapping_add(1);
        // The background cmdlines lookup is spawned lazily
        // from `process_pane_cmdlines` (called on every
        // run-loop tick), NOT here. This avoids the
        // spawn-and-immediately-cancel pattern that
        // happened when `fetch_session_panes_impl` was
        // called multiple times in quick succession during
        // TUI initialization (sessions / hosts population
        // triggers several refreshes, each bumping the
        // snapshot id). The lazy spawn fires once,
        // after the run loop settles, and the snapshot
        // id at that point matches the current snapshot.
    }

/// Lazy-load the last 50 lines of the selected herdr pane
/// into `row.preview` for the output preview pane. Called
/// from `App::refresh()` and `App::move_selection` on every
/// selection change so the preview updates immediately when
/// the user navigates the `*` panes list.
///
/// Behavior by row kind:
/// - `mode == "pane"`: read the pane's last 50 visible
///   lines via `read_pane(pane_id, 50)`, in a background
///   thread for a real backend so a slow read (a remote
///   Rex host over ssh) never blocks the UI; the result
///   arrives through `App::process_pane_previews`.
///   The pane id is in `row.session_id`. On success, the
///   text is stored verbatim in `row.preview`; on failure
///   (tmux backend, daemon down, `pane_not_found`, or
///   timeout), the row is left with an empty preview so
///   the renderer shows the standard "no preview
///   available" placeholder.
/// - `mode == "workspace"`: workspaces are group headers
///   with no pane content of their own; preview stays
///   empty.
/// - `mode == "session"`: configured sessions are
///   external commands (not live panes); preview stays
///   empty.
///
/// The function is cheap to call repeatedly: the
/// `read_pane` call is gated on `row.preview.is_empty()`
/// so a row that already has its preview doesn't trigger
/// a second `herdr` IPC round-trip on subsequent
/// selections. The cache is per-row, not per-pane-id —
/// re-selecting a pane after selecting something else
/// will re-read (the visible content of the pane may
/// have changed in the meantime).
pub(crate) fn ensure_selected_context(app: &mut App) {
    if !matches(app) {
        return;
    }
    let Some(idx) = app.list_state.selected() else {
        return;
    };

    // Read the row's kind and pane id up front so the
    // immutable borrow is released before the
    // `&mut app.multiplexer.read_pane` and the
    // `&mut app.merged_rows` borrow.
    let (kind, pane_id) = match app.merged_rows.get(idx) {
        Some(r) if r.mode == "pane" => ("pane", r.session_id.clone()),
        Some(r) if r.mode == "workspace" => ("workspace", String::new()),
        Some(r) if r.mode == "session" => ("session", String::new()),
        _ => return, // host rows or other modes
    };

    if kind != "pane" || pane_id.is_empty() {
        return;
    }

    // Read the current preview state so we can
    // short-circuit. We re-read on every selection even
    // if the row was previously read (the pane content
    // may have changed). To avoid the IPC round-trip on
    // every keystroke, we keep a tiny memoization: the
    // last pane id we read + the time we read it, and
    // skip re-reading within a 750ms window. The same
    // `pane_id` will refresh the preview every
    // selection, so the user still sees fresh content
    // when navigating.
    use std::collections::HashMap;
    use std::time::{Duration, Instant};
    let cache_key = pane_id.clone();
    let now = Instant::now();
    let cached_at: Option<Instant> = app
        .pane_preview_cache
        .as_ref()
        .and_then(|m| m.get(&cache_key).copied());
    let fresh = cached_at
        .map(|t| now.duration_since(t) < Duration::from_millis(750))
        .unwrap_or(false);

    if fresh || app.pane_preview_inflight.contains(&pane_id) {
        return;
    }
    // Update the memoization timestamp even on failure so a
    // transient daemon blip doesn't trigger a tight retry loop on
    // every keystroke.
    app.pane_preview_cache
        .get_or_insert_with(HashMap::new)
        .insert(cache_key, now);
    match app.multiplexer.kind() {
        // A real backend: read in the background. A remote Rex pane
        // is a `rex -S HOST capture` over ssh, which takes seconds;
        // the UI keeps the row's previous preview until the answer
        // arrives (`App::process_pane_previews`).
        Some(kind) => {
            let tx = app
                .pane_preview_channel
                .get_or_insert_with(std::sync::mpsc::channel)
                .0
                .clone();
            app.pane_preview_inflight.insert(pane_id.clone());
            std::thread::spawn(move || {
                let text = crate::multiplexer::backend_for(kind).read_pane(&pane_id, 50);
                let _ = tx.send((pane_id, text));
            });
        }
        // Test doubles have no kind and answer at once.
        None => {
            if let Some(text) = app.multiplexer.read_pane(&pane_id, 50) {
                apply_pane_preview(app, &pane_id, &text);
            }
        }
    }
}

/// Put `text` (a pane's last lines) as the preview on every `*` row of
/// pane `pane_id`.
///
/// For panes mode, `build_merged_rows` is a straight clone of
/// `self.rows`, so the preview goes into BOTH lists: a later rebuild
/// (a cmdline update calls `self.rows = self.fetch()` and rebuilds
/// `merged_rows`) would otherwise wipe it, and the preview would
/// "toggle" between frames. `refetch_panes_rows_keep_previews` carries
/// it across such rebuilds. An unavailable read never gets here, so a
/// transient failure keeps the last good preview.
pub(crate) fn apply_pane_preview(app: &mut App, pane_id: &str, text: &str) {
    let preview: String = text
        .lines()
        .take(crate::tui::SOURCE_CONTEXT_LINES)
        .collect::<Vec<_>>()
        .join("\n");
    for row in app.rows.iter_mut().chain(app.merged_rows.iter_mut()) {
        if row.mode == "pane" && row.session_id == pane_id && row.preview != preview {
            row.preview = preview.clone();
        }
    }
}

impl App {
/// Whether the query is a session-panes request:
    /// the query starts with the panes prefix (`*` by
    /// default). The body (everything after `*`) is a
    /// substring filter matched against each pane's
    /// current command and cwd.
    pub(crate) fn is_panes_query(&self) -> bool {
        crate::tui::mode::panes::matches(self)
    }

    /// Toggle the `*`-mode panes filter.
    /// If `target` is already active,
    /// resets to `All` (toggle off).
    /// Otherwise sets the filter to
    /// `target`. After changing the
    /// filter, refreshes the list so
    /// the rows update immediately.
    ///
    /// No-op (with a status message)
    /// when not in panes (`*`) mode —
    /// the filter only applies to the
    /// panes view, so firing it
    /// elsewhere would surprise the
    /// user.
    pub(crate) fn toggle_panes_filter(&mut self, target: PanesFilter) {
        if !self.is_panes_query() {
            self.set_status_message(
                "PanES filter is only available in panes mode (type `*`)".to_string(),
            );
            return;
        }
        if self.panes_filter == target {
            // Same key pressed again — reset.
            self.panes_filter = PanesFilter::All;
            self.set_status_message("panes filter: all".to_string());
        } else {
            self.panes_filter = target;
            self.set_status_message(format!("panes filter: {}", target.label().to_lowercase(),));
        }
        // Reset the selection to the
        // first row so the cursor
        // doesn't land on a row
        // that's now filtered out.
        self.list_state.select(Some(0));
        self.refresh();
    }

    /// Toggle a `*`-mode group header's collapsed state (`Enter` on
    /// `# Sessions`, `# Directories`, or `# hosts` — see
    /// `stage_pane_selection`'s dispatch, which routes here instead
    /// of the usual focus-session staging for these three headers
    /// specifically; an individual live workspace's own `##
    /// <label>` sub-heading is NOT collapsible and keeps staging
    /// its focus command as before). `label` is the header's own
    /// `row.command` text (`"Sessions"` / `"Directories"` /
    /// `"hosts"`). Re-selects row 0 and refreshes so the collapse
    /// takes effect immediately and the cursor never lands on a
    /// row that just got hidden.
    pub(crate) fn toggle_pane_group_collapsed(&mut self, label: &str) {
        if !self.collapsed_pane_groups.remove(label) {
            self.collapsed_pane_groups.insert(label.to_string());
        }
        self.list_state.select(Some(0));
        self.refresh();
    }
}

/// The multiplexer pane rows for the `*` view, for `current_pane`.
///
/// In order of preference:
/// 1. a live result waiting from `App::process_live_panes` (it
///    differed from the cached rows shown so far);
/// 2. the shell server monitor's cached snapshot
///    (`crate::mux_state`), when it is fresh — shown immediately,
///    with a live fetch started in the background to correct it;
/// 3. a blocking live fetch (no server, monitor off, stale cache, or a
///    test double backend).
pub(crate) fn backend_pane_rows(
    app: &mut App,
    current_pane: &str,
) -> Vec<crate::multiplexer::CurrentPaneInfo> {
    use crate::multiplexer::panes_for_caller;
    let Some(kind) = app.multiplexer.kind() else {
        return app.multiplexer.snapshot_current_panes(current_pane);
    };
    if let Some(rows) = app.pending_live_panes.take() {
        app.panes_from_cache = Some(rows.clone());
        return panes_for_caller(kind, rows, current_pane);
    }
    let Some(cache) = crate::mux_state::read_fresh_panes(kind) else {
        app.panes_from_cache = None;
        app.cached_pane_cmdlines.clear();
        return app.multiplexer.snapshot_current_panes(current_pane);
    };
    app.cached_pane_cmdlines = cache.cmdlines;
    app.panes_from_cache = Some(cache.panes.clone());
    if app.live_panes_request.is_none() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(crate::multiplexer::backend_for(kind).snapshot_all_panes());
        });
        app.live_panes_request = Some(rx);
    }
    panes_for_caller(kind, cache.panes, current_pane)
}

/// The `*` view in shortcut mode (`*` + `panes.shortcutprefix`): one
/// row per configured session that has a shortcut starting with what
/// has been typed after the prefix, in config order. The rows are the
/// same session rows the normal view has, so Enter on one behaves the
/// same; `render_row` shows each one's shortcut in front.
fn shortcut_rows(app: &App) -> Vec<HistoryRow> {
    let typed = crate::tui::session_shortcut_typed(app).unwrap_or("");
    app.session_shortcuts
        .iter()
        .filter(|(sc, _)| sc.starts_with(typed))
        .filter_map(|(_, idx)| {
            let s = app.sessions.get(*idx)?;
            Some(HistoryRow {
                id: -20_001 - (*idx as i64),
                session_id: s.command.clone(),
                ..s.clone()
            })
        })
        .collect()
}
