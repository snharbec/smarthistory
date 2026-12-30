# Search modes

The TUI is a multi-mode launcher. The first character of the query selects a
_mode_; each mode answers a different question about your data. The default
prefix characters are configurable via `prefix.<mode>=<char>` in
`~/.config/smarthistory/config`.

## Index

| Mode        | Prefix   | Document                           | One-liner                                                                                                                                                                |
| ----------- | -------- | ---------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| History     | _(none)_ | [`history.md`](history.md)         | Plain-text search over the shell history.                                                                                                                                |
| Output      | `+`      | [`output.md`](output.md)           | Search the captured stdout / stderr of each command.                                                                                                                     |
| LLM command | `=`      | [`llm.md`](llm.md)                 | Ask the LLM to generate a Bash command from a natural-language description.                                                                                              |
| Question    | `?`      | [`question.md`](question.md)       | Ask the LLM a short factual question; answer is shown in an overlay.                                                                                                     |
| Notes       | `@`      | [`notes.md`](notes.md)             | Search the `note_search` SQLite database.                                                                                                                                |
| Todo        | `!`      | [`todo.md`](todo.md)               | List open todo entries from the `note_search` database.                                                                                                                  |
| Directories | `#`      | [`directories.md`](directories.md) | List every directory the shell has ever been in.                                                                                                                         |
| Panes       | `*`      | [`panes.md`](panes.md)             | List every pane across every tmux / herdr session.                                                                                                                       |
| JIRA        | `-`      | [`jira.md`](jira.md)               | Search JIRA issues via the REST API.                                                                                                                                     |
| Files       | `/`      | [`files.md`](files.md)             | List every file under the current directory.                                                                                                                             |
| Tags        | `$`      | [`tags.md`](tags.md)               | List every symbol from the local ctags `tags` file.                                                                                                                      |
| CodeGraph   | `&`      | [`codegraph.md`](codegraph.md)     | Search symbols in the local `.codegraph/codegraph.db` index; the selected row's preview shows source context plus callers / callees.                                     |
| ag          | `,`      | [`ag.md`](ag.md)                   | Search file contents in-process (gitignore-aware, same libraries [ripgrep](https://github.com/BurntSushi/ripgrep) is built from — no external binary).                  |
| Segments    | `:`      | [`segments.md`](segments.md)       | Search header-anchored sections via `note_search`'s `segments` table — finer-grained than `@` (Notes), which searches whole files.                                       |
| Similar     | `"`      | [`similar.md`](similar.md)         | Rank the same `segments` table by embedding similarity to a typed phrase, instead of an exact tag/link/text query.                                                       |
| Paperless   | `<`      | [`paperless.md`](paperless.md)     | Search documents on a Paperless-ngx backend by title, tag (`#TAG`), or correspondent (`@AUTHOR`).                                                                        |
| Browser     | `^`      | [`browser.md`](browser.md)         | Search browser bookmarks + history, merged from every configured/auto-detected Chrome or Firefox profile; type `bookmark` / `history` to narrow to one source.           |
| Zoxide      | `~`      | [`zoxide.md`](zoxide.md)           | List directories from the local `zoxide` database, highest frecency score first; selecting one creates a new tmux session / herdr workspace there.                       |
| Processes   | `%`      | [`processes.md`](processes.md)     | List every running OS process (macOS + Linux, all users); selecting one opens a confirm dialog to send it a signal (SIGTERM by default, cycle to SIGKILL/SIGHUP/SIGINT). |
| Project     | `.`      | [`project.md`](project.md)         | List `type: project` notes for time tracking; selecting one sets the current project (`smarthistory project select <slug>`). See also `smarthistory project report`.     |
| Worktree    | `;`      | [`worktree.md`](worktree.md)       | List `git worktree` checkouts for the current repo; selecting one creates a new tmux session / herdr workspace there.                                                    |
| Source      | `\|`     | [`source.md`](source.md)           | Search visited `.git` / `build.xml` directories; pick a worktree and open it in a tmux session / herdr workspace.                                                        |

## Cross-cutting topics

Some flows span multiple modes. These are documented as standalone pages:

- **[`actions.md`](actions.md)** — every TUI action (all 65 in `ALL_ACTIONS`),
  grouped by category, with config keys, default keys, and mode-specific
  behavior. The canonical reference for `key.<action>=<spec>` config-file
  bindings. Read this when you want to rebind a key, find a key you've
  forgotten, or understand which actions are mode-specific (e.g. `MarkTodoDone`
  is a no-op outside `!` mode).
- **[`multiplexer.md`](multiplexer.md)** — tmux + herdr support: backend
  selection, building with the herdr feature, setup guides, troubleshooting.
  Required reading for anyone who uses `#` or `*` mode (the backend is what
  produces the `T` marker and what handles the focus / create staging).

## How the prefix is selected

The first character of the query decides the mode. Examples:

| Query                               | Mode                                                                                |
| ----------------------------------- | ----------------------------------------------------------------------------------- |
| `git status`                        | History (no prefix).                                                                |
| `+OutOfMemory`                      | Output.                                                                             |
| `=find duplicates in csv`           | LLM command.                                                                        |
| `?when was TCP invented`            | Question.                                                                           |
| `@docker compose`                   | Notes.                                                                              |
| `!@new remember to buy milk`        | Todo (quick-create).                                                                |
| `#src`                              | Directories.                                                                        |
| `*nvim`                             | Panes.                                                                              |
| `-@me @kramfors status=Open`        | JIRA.                                                                               |
| `/work/**/*.toml`                   | Files.                                                                              |
| `$@rust setUp`                      | Tags (rust symbols matching `setUp`).                                               |
| `&@java getSymbol`                  | CodeGraph.                                                                          |
| `,TODO *.rs`                        | ag.                                                                                 |
| `:project reference`                | Segments (header-anchored sections containing "project reference").                 |
| `"budget planning for next quarter` | Similar (segments ranked by embedding similarity to that phrase).                   |
| `<invoice #work @acme`              | Paperless (title contains "invoice", tagged `work`, correspondent contains "acme"). |
| `^bookmark rust`                    | Browser (only bookmarks matching "rust").                                           |
| `~proj`                             | Zoxide (directories from `zoxide query -l` whose path contains "proj").             |
| `%nginx`                            | Processes (rows whose name/cmdline, cwd, or executable path contains "nginx").      |
| `.acme`                             | Project (`type: project` notes matching "acme").                                    |
| `;login`                            | Worktree (branch name or path containing "login").                                  |
| `\|api`                             | Source (recorded source directories whose path contains "api").                     |

An empty query (just the prefix) is accepted everywhere; it means "show me
everything in this view".

## Meta-prefix mode (`'`): pick a mode by name

Remembering 20 single-character prefixes is hard. Type `'` (configurable via
`prefix.meta=<char>`) then a partial mode name and press `Tab`:

- **Unique match** (e.g. `'jir` → only "jira" matches): activates immediately —
  the query becomes just that mode's real prefix character (`-`), and the typed
  `'jir` text is discarded (it's never a search body).
- **Ambiguous match** (e.g. `'s` → "segments" and "similar" both match): opens
  the same picker overlay `F1` (`PickPrefix`) uses, pre-filtered to just the
  matching names — arrow keys navigate, `Enter` activates.
- **Bare `'` + Tab** (nothing typed yet): opens that same picker showing every
  mode.
- **No match**: a status message says so; nothing opens.

This is NOT itself a `ModeKind`/search mode — it never produces a result list of
its own, it only ever expands into activating a real mode. Names match the
mode's canonical identifier (`jira`, `notes`, `paperless`, `browser`, …), the
same names used in `prefix.<name>=<char>` config keys — not the picker's display
labels (e.g. type `llm`, not "LLM command").

## Tokens shared across modes

Some modes share a token language for narrowing the search. The implementations
live in [`src/highlight.rs`](../src/highlight.rs) and
[`src/jira.rs`](../src/jira.rs).

| Token                                               | Used by                          | Meaning                                                                                                                                                                                                                                                                                                                                          |
| --------------------------------------------------- | -------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `@<lang>`                                           | tags, codegraph, ag              | Filter by language. The value is matched against the `nodes.language` column (codegraph) or the file extension (tags / ag). Examples: `@rust`, `@java`, `@python`.                                                                                                                                                                               |
| `*<glob>`                                           | ag, files (via `/`)              | Restrict to files whose name matches `<glob>`. The glob is a shell-style pattern (`*` = any chars).                                                                                                                                                                                                                                              |
| `<field>=<value>`                                   | jira                             | JQL-style `key=value` constraint, e.g. `status=Open`, `priority=Blocker`.                                                                                                                                                                                                                                                                        |
| `@me` / `@today` / `@week` / `@month`               | jira                             | Built-in JIRA aliases. See [`jira.md`](jira.md).                                                                                                                                                                                                                                                                                                 |
| `@<name>`                                           | jira                             | A user-defined JQL fragment from `jira.search.<name>=<jql>` in the config. Requires the leading `@`.                                                                                                                                                                                                                                             |
| `=desc`                                             | llm (no `@` prefix in this case) | The `=` is the LLM-mode prefix; the rest of the body is the natural-language description.                                                                                                                                                                                                                                                        |
| `#tag!` / `[[link]]!` / `[attr:value]!` / `[attr]!` | notes, todo, segments, similar   | Negated tag/link/attribute search — matches entries that do **not** have the tag/link/attribute-value. Everywhere but similar mode this narrows a query DSL; in similar mode (no DSL) it's a post-filter over the similarity-ranked results instead. See [`notes.md#negated-taglinkattribute-search`](notes.md#negated-taglinkattribute-search). |
| `!!type` / `!type`                                  | notes, todo, segments, similar   | Shorter `type`-specific shorthand: `!!jira` excludes `type: jira` (alias for `[type:jira]!`); `!jira` restricts to **only** `type: jira` (repeatable as an OR allow-list — `!jira !meeting`). See [`notes.md#type-shorthand`](notes.md#type-shorthand). |

## Match algorithm (default: substring)

The substring / fuzzy / regex algorithms apply to most modes. Toggle with
`Ctrl-F` and see the help overlay (`Ctrl-A` by default) for the live key
binding. The fuzzy and regex algorithms are _post-filters_ on top of the SQL /
SQLite / ag / CodeGraph results — they only ever _narrow_ the result set, never
_broaden_ it.

- `sub` — case-insensitive substring across the relevant text fields (the SQL
  `LIKE` for modes backed by SQLite, the ag match for `,` mode, the FTS5 match
  for `&` mode).
- `fuz` — every whitespace-separated term must fuzzy-match (subsequence) some
  field.
- `reg` — the body is treated as a regex and matched against the relevant text
  fields.

## Common actions that work in every mode

| Key                 | Action                  | What it does                                                                                                                                               |
| ------------------- | ----------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `↑` / `↓`           | Move selection          | Navigate the result list.                                                                                                                                  |
| `Enter`             | Run                     | Selects the highlighted row (open the file, stage the command, fire the LLM, etc.).                                                                        |
| `Ctrl-O`            | Show output             | Opens the full captured-output / relations overlay for the selected row.                                                                                   |
| `Ctrl-R`            | Refresh                 | Re-runs the search / walk / fetch.                                                                                                                         |
| `Ctrl-P` / `Ctrl-N` | Previous / next history | Per-mode input history recall (readline `previous-history` / `next-history`).                                                                              |
| `Ctrl-]`            | Smart open              | Context-aware "dive" key: opens the callers / callees picker in `&` / `$`; opens the JIRA issue in the browser in `-`; falls through to `Enter` elsewhere. |
| `F3`                | Prefix help             | Open the query-syntax cheatsheet for the active (or `F1`-picker-highlighted) prefix mode.
| `F1`                | Pick prefix             | Open the prefix-mode picker.                                                                                                                               |
| `Ctrl-A`            | Help                    | Open this help overlay (see also the standalone docs in this directory).                                                                                   |
| `Ctrl-Q`            | Command palette         | Search every action by name.                                                                                                                               |

## Privacy convention (space prefix)

The TUI honors zsh's `HIST_NO_STORE` convention: **any command whose first
character is whitespace is treated as "do not record".** This applies in two
places:

1. **The TUI prepends a single space to staged selections in every mode _except_
   history mode.** `Enter` in `&` / `$` / `/` / `@` / `!` / `-` / `,` / `:` /
   `=` / `?` / `#` / `*` / `<` / `^`, `Ctrl-]` SmartOpen, `Ctrl-V`
   EditFileReference, `Ctrl-M-s` DownloadJiraIssue, etc. all stage a one-shot
   read (`bat README.md`, `note_search edit-note <id>`, `open <jira-url>`, etc.)
   that the user typically doesn't want cluttering the DB. The space prefix
   keeps both the shell history and the smarthistory DB focused on commands
   worth recalling. **History mode (no prefix) is the explicit exception**:
   picking a row from history is a command the user _wants_ recorded — recording
   it keeps the frequency stats accurate (so `Ctrl-S` next-probable-command
   suggestions stay useful) and lets the same command surface in future
   searches.
2. **User-typed space-prefixed commands** get the same treatment. Type
   `git push` (with a leading space) and the precmd hook skips the DB write;
   `git push` (no space) is recorded normally.

To leave out commands without having to think of the space, for example everything
with a token in it, use [`history.ignore`](../configuration.md#historyignore).

The convention is also honored by the `Ctrl-S` (next-probable-command) widget: a
space-prefixed command is deliberately NOT remembered as
`_smarthistory_last_cmd`, so the widget will not suggest a sensitive command as
the "next probable" one. The cycle index is still reset so the next `Ctrl-S`
press starts with the most probable candidate from the (non-sensitive) recent
past.

Implementation:

- TUI side: `maybe_prefix_selection_with_space` in
  [`src/tui.rs`](../../src/tui.rs) — a mode-aware helper called from
  `run_tui_to_stdout`'s exit path. The helper checks the active mode char:
  `MODE_NONE` (history, no prefix) → return the selection unchanged; any other
  prefix char → prepend a single space via [`prefix_selection_with_space`]. The
  mode char is computed from `app.query` _before_ `app.selection.take()` so the
  borrow checker is happy.
- zsh side: `_smarthistory_precmd` in [`src/init.zsh`](../../src/init.zsh) — the
  `[[ "$_smarthistory_cmd" == [[:space:]]* ]]` guard early-returns before the
  `smarthistory add` / `capture-*` calls.

### When you want the TUI selection recorded

If you want a staged command (from a non-history mode) to land in the
smarthistory DB (e.g. you're staging a command you want to recommend later via
`Ctrl-S`), you can strip the leading space before pressing `Enter` — but the
convention is intentional: the smarthistory DB accumulates commands you'd want
to search for later, and TUI picks from prefix modes are usually "look at this
once" reads (`bat README.md`, `xdg-open photo.png`) rather than commands worth
recording. The space prefix keeps the DB focused. Replaying from history (no
prefix) is the canonical "record this" path and is never space-prefixed.

The convention is symmetric: typing a leading space yourself produces the same
result as picking a command from a (non-history) TUI mode.

## Where the help text comes from

The TUI's `Ctrl-A` help overlay renders a live summary of all the modes. That
summary is generated by `build_help_lines` in
[`src/tui/render.rs`](../../src/tui/render.rs) and is the canonical short
reference.

A separate `F3` overlay (`Action::PrefixHelp`) covers QUERY SYNTAX
specifically — `#tag`, `[[link]]`, `(a OR b)`, negation, `!!type`/`!type`,
etc. — for whichever prefix mode is active. Its content is
`crate::tui::mode::prefix_help::lines_for` in
[`src/tui/mode/prefix_help.rs`](../../src/tui/mode/prefix_help.rs), condensed
from each mode's own doc page below; keep the two in sync when either changes.

The per-mode markdown files in this directory are the _long_ reference: each one
expands a single mode with example queries, special tokens, related actions, and
cross-references to neighbouring modes. They live in version control so you can
`git diff` the docs alongside the code, and they read well outside the TUI (e.g.
on GitHub, in a pager, or rendered by a Markdown viewer).

## See also

- [`docs/configuration.md`](../configuration.md) — the full config-file
  reference (every per-mode config key, plus `tuicolor.*`, `key.<action>`,
  `prefix.<name>`, `multiplexer`, `notes.*`, `todo.line_option`, `files.ignore`,
  `smart-open.*`, `jira.search.*`, `ollama.*`, `session.*`, `host.*`, and the
  `SMARTHISTORY_*` / `JIRA_*` / `NOTE_SEARCH_*` / `TMUX*` env-var overrides).
