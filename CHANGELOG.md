# Changelog

All notable changes to this project will be documented in this file.

## Unreleased

### Added

- `smarthistory config` opens an editor for all settings, in the style of
  `figxit config`: with descriptions, a preview of the dropdown and of themes, a
  search and undo. It saves each change at once and leaves the rest of the config
  file, comments included, as it is.
- zsh: `dropdown.look=plain` and `dropdown.look=card` draw the live dropdown and
  the `Up` / `Down` box without a frame, or with a title and the position in the
  list. With them, `dropdown.hints` adds a line of key hints, `dropdown.icons`
  chooses the row icons and `dropdown.panel=tint` adds a background. The selected
  row then also shows what `Enter` does.
- zsh: `complete.enabled=on` adds subcommands, options and values with their
  descriptions to the live dropdown, for about 900 tools. Run
  `smarthistory specs update` once to download the specs, which come from
  [figxit-specs](https://github.com/en3sis/figxit-specs). Branches, hosts and
  other values that take a command are fetched in the background;
  `complete.live=off` turns that off.
- zsh: `complete.enabled=on` also uses your own specs from
  `~/.config/smarthistory/fig`, in place of the published ones.
  `smarthistory specs status` checks them.
- zsh: `dropdown.limit=auto` sizes the live dropdown to the terminal.
- zsh: with `complete.enabled=on`, `Ctrl-F` filters the arguments in the dropdown by
  a part of their name or description.
- `Ctrl-N` / `Ctrl-P` move through completions like `Down` / `Up` everywhere: also
  in zsh's own `Tab` menu, where they replaced the line with a history entry, in
  the pickers of `globcomplete.enabled`, and in the tag and link list of the
  create-note dialog.
- `history.ignore=<pattern>` in the config file: commands that match, such as
  `*token=*`, are never recorded, imported or fetched by `sync`.
- How long each command ran is recorded and shown in the details of the TUI. In
  `search`, `select` and `list` it is the field `duration` (or `duration_ms`). In
  bash this needs version 5.
- `search` and `select` can filter by time (`--since`, `--until`), machine
  (`--host`), failure (`--failed`) and duration (`--longer-than 30s`), and put the
  slowest commands first (`--sort slowest`). `host` is a field now.
- Automatic sync: with `sync.hosts` and `sync.interval` in the config file,
  machines exchange their history in the background while you work.
  `smarthistory sync` without a host syncs with all of them, and `sync --status`
  shows when that last worked. `sync.remotecommand` replaces `--remote-command`.
- zsh: with `complete.enabled=on`, the subcommands, options and values you use
  most come first. `complete.learn=off` keeps the order of the specs.
- `import-zsh` and `import-bash` import the history files of the shells.

### Changed

- `sync` also deletes: an entry or a comment that is deleted on one machine is
  deleted on the others, and an old copy no longer brings it back. Only a hash of
  what was deleted is kept. `prune` still concerns only its own machine. All
  machines need this version. `import --restore-deleted` brings deleted entries
  back from a backup.
- `import-atuin` takes over durations, and `sync` sends what it imported.
- Rex: switching to a pane or session on another host is faster. It opened up to
  four ssh connections in sequence and took a snapshot of the whole host; now one
  script does everything over one connection.
- Rex: a switch refused because the person is typing is retried sooner, after
  0.1 s instead of 0.3 s.
- `=` mode: the automatic suggestion is requested in the background, once typing
  pauses for a second. It used to be requested on every key, and the TUI froze
  until each answer arrived.
- `/`, `@` and `!` previews: only the start of the selected file is read, and it
  is highlighted once instead of before every frame. Selecting a large binary
  file no longer reads all of it ten times a second.
- Deleting characters no longer runs the search twice in prefix modes.
- `Up` / `Down` (zsh and bash) load the newest 200 matches first and the rest only
  when you get there, so the first press no longer slows down with a long history.
- `Ctrl-S`, `dropdown.predict` and `smarthistory next` look up the successors of
  the last command instead of going through the whole history.
- `@` mode reads only the selected note, not every match on every key.
- zsh: the prompt no longer waits for the last command to be recorded. The shell
  server does it in the background, and the next history lookup or command waits
  for it if needed. With `shellintegration.osc133=off`, output capture still runs
  before the prompt.
- tmux output capture searches the last 16 MiB of the pane's log instead of all
  of it, and waits at most 0.2 s (was 0.5 s, longer on big logs) when the command
  isn't there.
- The zsh dropdown and `search --prefix` find rare or missing commands through an
  index instead of reading the whole history. The index is built once, the next
  time the database is opened.
- The TUI repaints only when something changed (once a second when idle, was ten
  times). Pasted text is searched and painted in batches instead of once per
  character.

### Added

- `;` (worktree) mode is now a quick switcher:
  - Worktrees are ordered by last visit, with the current one after the others,
    so `;` + `Enter` jumps back to the previous worktree.
  - Rows show uncommitted changes, unpushed and missing commits, waiting agents
    and the current worktree. These are read in the background.
  - Typing part of a branch that has no worktree offers a `+` row. `Enter`
    creates the worktree and opens it.
  - Outside a git repository, the worktrees of the ten most recently used
    repositories are listed.
- `smarthistory last-worktree [--dir DIR] [--print]` switches to the previously
  visited worktree of the same repository. Run it twice to toggle.

### Fixed

- Deleting several entries at once in the TUI left their captured output in the
  database, where a later command could show it as its own.
- `smarthistory --help` described `shell-server` as the web dashboard and didn't
  describe `serve`.
- Captured output, describe and question views: `End` and `Down` stopped two lines
  before the end, `PgDn` skipped two lines, and paging kept using the old height
  after the terminal was resized.
- zsh: when the shell server hangs, the dropdown gives up after 1 s and stays off
  for 30 s. It used to block every key for 10 s.
- zsh: the same goes for the ghost text of `autosuggest.enabled` without the
  dropdown.
- zsh: opening a shell no longer takes a second longer when the shell server can't
  start.
- zsh: `Up` with no match erased the line instead of saying so.
- bash: `init bash` replaced an existing `DEBUG` trap. It now runs both.
- tmux and herdr output capture could store the output of an earlier run when the
  end of the current one wasn't in the pane yet. It now waits up to 0.2 s for it.
- tmux output capture stored nothing once the pane's log contained invalid UTF-8.
- Output capture gives up after 1.5 s when `herdr` doesn't answer. It used to wait
  without a limit.
- Rex: jumping to a pane on a slow host could fail with "rex block … not found",
  because looking it up gave up after 2 s.
- `;` and `*`: opening a worktree whose pane had changed into a subdirectory
  created a second session. The running pane or session is now reused, and a
  name already taken by another directory gets a `-2` suffix.
- Worktrees whose directory is gone are dimmed in `;`, where `Enter` explains
  how to clean them up, and left out of `*` and the `|` picker.
- `*` view: adding a session or host through the add-entry dialog kept showing
  the pane list from when `*` opened. The reload now drops that snapshot and
  fetches the panes again.
- Rex: a `*` preview searched every session for its block, two RPCs per
  session, so on a remote host with many sessions it could exceed
  `REX_PROBE_TIMEOUT_MS` and show "No output captured". It now asks the
  block's own session first and only searches the rest if the block moved.
- `*` view: a running session's row had no preview ("No output captured"). It
  now previews the pane you land on when you switch to it. Pane and session
  previews start at the newest lines instead of 50 lines back.
- Rex: moving through the `*` view's previews made `smarthistory last-session`
  jump to the last previewed session, because `rex capture` records a
  focus-history entry. Previews now use reads that record nothing.
- Rex: connecting to a configured host with no session open yet staged
  `tmux new-session …`. It now runs `smarthistory rex new LABEL ~ --send
  'ssh …' [--send EXEC]`: a new Rex session whose shell gets the `ssh` command
  (and the host's `exec`) typed in, then shown.
- Rex: typing a command into another session's terminal (a host's `exec`, the
  `.command` hook) used `rex send -b BLOCK`, which only finds blocks in the
  caller's session. The new `smarthistory rex send BLOCK TEXT` looks up the
  block's session first.
- Rex: picking a row in the `*` view (e.g. from the `C-b t` popup) often did
  not switch sessions. The Rex app refuses client actions while the person is
  typing ("The person is typing; try again after a pause"), and the Enter that
  picks the row counts as typing, so `session.select` sent right after it was
  refused and the popup closed silently. smarthistory now retries that refusal
  for up to ~4.5 s; other errors still fail at once.
- Rex: picking a configured session (the `*` view's *Directories* group) or a
  host whose session was already open did nothing. The "already open" branch
  only knew herdr and staged `tmux select-pane … && tmux switch-client …` for
  everything else, which fails silently under Rex. It now focuses through the
  backend (`smarthistory rex focus-pane …`); tmux gets the same command as
  before.
- `smarthistory --prefix '*'` typed at the prompt never switched sessions: the
  TUI printed the staged switch command (`smarthistory rex focus-pane …`) for a
  parent shell to `eval`, and with no shell widget around nothing ran it. A
  `*`-mode pick now runs its command itself when stdout is a terminal; under
  the zsh widget (stdout captured) it still prints as before.
- `smarthistory last-session` on Rex jumped to the *last session in
  `session.list` order* instead of the one you were in before. The `*` view's
  snapshot polled every session with `session.view`, and the Rex server records
  a focus-history entry for whatever session a read lands in, so the poll
  overwrote the real history. The snapshot now takes the view from
  `session.attach`, which returns the same data and records nothing. See
  [docs/multiplexer.md](docs/multiplexer.md#switching-back-smarthistory-last-session).
- The parallel file walker (`/` files mode, `walk_dir`) could hang forever: a
  worker could miss the "walk finished" wakeup because the pending counter was
  dropped to zero without holding the queue lock. A panic while processing a
  directory no longer hangs the other workers either.
- TUI: leaving a prefix mode (`#`, `@`, …) back to the previous history query
  kept showing that mode's rows under the History title.
- TUI: clicking a list row selected a different row (the click ignored the
  frame and the bottom-up order).
- TUI: the status bar's match count disagreed with the list title (it counted
  rows before the duplicate filter).
- TUI: the command palette wrapped action names on 80 columns, and the mode
  picker cut its descriptions off.
- TUI: `*` view session summaries ended in a stray comma; a failed command's
  `Stat` line was drawn in the success color.
- Ages over a month now read `2mo` / `1y` instead of `2M`.
- TUI: the output-preview pane could scroll one line past the end of its
  content — its scroll bound assumed two border rows even in the modern
  style, which draws only a top rule.
- TUI: a query longer than the prompt row was clipped, and the cursor was
  pinned to the rightmost cell — you could not see the text you were typing.
  The prompt now scrolls horizontally to keep the cursor visible.
- TUI: on terminals narrower than 90 columns, a row with captured output lost
  its **Details** pane entirely (only the preview was drawn), so the command,
  directory and exit status disappeared. The two now stack: Details above the
  output.
- TUI: a zero-result list was a blank rectangle. It now names the query and the
  active match algorithm and offers the keys that change them.
- TUI: a marked row rendered a mangled `▌x] ` instead of a `[x]` checkbox —
  the indicator interpolated the selection bar and dropped its opening
  bracket.
- TUI: `dimmer` (month/year ages, rule labels) was a hardcoded `DarkGray`, the
  one palette slot that ignored the theme — nearly invisible on light themes.
  It is now derived from the theme's `fg`/`bg`, and overridable with
  `tuicolor.dimmer=`.
- TUI: the search body stripped only 11 of the 23 prefix characters, so `&`,
  `:`, `"`, `^`, `~`, `%`, `.`, `` ` ``, `|` and `<` leaked into the query —
  the prefix then showed up as the search text in the empty state and was
  welded onto the first word in match highlighting. The prefix set now comes
  from `QueryPrefixes::all_chars`, so a new mode can't be forgotten.
- TUI `~` (Zoxide): every row showed a fabricated age (`56y`) because the sort
  ordinal was reused as a timestamp. Zoxide carries no timestamp, so the age
  column is now blank; the ranking still survives, since the timestamp sort is
  stable.
- TUI `$` (Tags): emacs `etags` lines render their text once instead of twice
  (`## HeadingHeading`) — the `\x7f` display half and the `\x01` name half are
  no longer both printed.
- TUI: an empty list now distinguishes "no matches" from "not configured" and
  "nothing here yet". A mode whose source isn't set up (`<` Paperless without
  credentials, `^` Browser without a profile, `,` Ag, `&` CodeGraph) says so
  instead of reporting a failed search, and a configured mode with an empty
  query no longer claims "no matches".

### Removed

- `tui.style=classic` and the historical boxed layout are gone: there is one
  TUI. `tui.compact` goes with it — the space-saving bundle it switched on
  (one-line prompt, collapsed empty preview, width-aware mode strip, relaxed
  pane cutoff) is now always on. Both keys still **parse** (a config file the
  user hasn't touched must not start failing validation) and are ignored;
  `config get tui.style` reports `modern`. `Action::ToggleCompactDisplay`
  stays registered as a no-op that says so, so an existing
  `key.toggle-compact-display=` binding keeps working. The session file's
  `compact=` line is no longer written. See
  [docs/configuration.md](docs/configuration.md#the-tui-layout).
- The `Chrome` enum (`Modern` / `Classic`) collapses to a single
  `Chrome` value: with one style there were no decisions left behind it.

### Added

- History rows now record the machine they came from: a new `history.host`
  column is empty for commands run on this machine and set by `import` for
  commands exported elsewhere. `export` writes it, so exports from two
  machines can be merged in either direction.
- `export -` writes to stdout and `import -` reads stdin, so history can be
  piped between machines: `smarthistory export - --since 7d --history-only |
  ssh HOST smarthistory import -`.
- `export --since`/`--until` also accept an age such as `7d` or `12h`.
- `smarthistory sync HOST [--since 7d]` exchanges command history with
  another machine over ssh, sending only what changed since the last sync
  with it in each direction. `--pull-only`/`--push-only`, `--with-output`,
  `--remote-command`; `SMARTHISTORY_SSH` replaces the ssh command and
  `SMARTHISTORY_HOST` overrides this machine's name.
- `export --changed-since` (rows run or imported here since then) and
  `export --exclude-host` (leave out one machine's rows).
- `export --history-only` leaves out time tracking and source directories
  (they describe one machine); `export --no-output` leaves out captured
  output.
- `tui.style=modern|classic` (default `modern`): a lighter TUI. Single top
  rules instead of rounded boxes, the view as a chip in a one-line prompt, a
  thin scrollbar, `…` for overflowing rows, per-mode Details, tree connectors
  in the `*` view, key hints and a loading spinner in the status bar, and hover
  highlight. `tui.style=classic` keeps the previous layout. See
  [docs/configuration.md](docs/configuration.md#tuistyle).

- TUI modern style, second pass — the row layout and the chrome underneath it:

  - **row gutter collapsed**: indicators take two cells each and only paint
    when they carry information, so a plain history row's command starts
    around column 10 instead of column 16 (the classic layout reserved
    `[ ] o  16m   ✓  ` on every row). The age column stays aligned.
  - **Details is two rows, not five**: the command plus one dim meta rail
    (`~/repo · 14:03:41 · 12m · 995fecaa · ✓`), with the comment as an
    optional third row. The meta rail grows the pane only when it has content.
  - the mode strip no longer repeats the scope sentence
    (`current directory only · last only`) that its own `DIR` / `LAST` chips
    already state three cells to the left.
  - the status bar's key hints are **mode-aware** — `C-o output` in history
    mode, `1-9 jump` in `*`, `C-] open` in files/tags/codegraph/JIRA — with the
    global hints after them, all resolved from your own bindings.
  - the mode picker (`F1`) lists **modes used this session first**, marked
    `recent`, instead of always in declaration order.
  - selected rows drop the underline (it cut through syntax highlighting); the
    `▌` bar and the selection background carry the emphasis.
  - markdown **pipe tables** in a preview render as boxed rows instead of
    literal `| a | b |` text — JIRA issues, notes and Paperless documents all
    use them.
  - the empty-state list offers the active mode's own affordances, which exist
    nowhere else in the UI: `@new` in notes, `!@new` in todo, `#<dir>` in
    directories, `/<name>` in files.
  - all dialogs go through one `popup(min_w, min_h, …)` primitive, so a popup
    keeps its content floor on a narrow terminal instead of shrinking until
    the text wraps. This replaces the per-dialog `max(76, …)` / `max(44, …)`
    patches the palette and mode picker had each grown.
  - `Chrome` replaces the `app.modern` boolean threaded through 25 render
    branches: `classic` is now a property of the chrome, and it is **frozen**
    (its geometry does not change; new features are `modern`-only).

- `tui.glyphs=unicode|ascii` (default `unicode`): swap every TUI marker (the
  selection bar, captured-output marker, tree connectors, scrollbar, disclosure
  triangles, pane status markers, exit status, ellipsis, rules) for a
  single-column ASCII character. The Unicode set is all East-Asian Width =
  Ambiguous, so terminals that render ambiguous characters double-width shift
  every rule and connector by a column. The TUI's equivalent of
  `dropdown.boxchars`. See
  [docs/configuration.md](docs/configuration.md#tuiglyphs).
- The TUI quantizes its palette to the nearest xterm-256 entry when the
  terminal does not advertise 24-bit colour, so an `ssh` session into a
  256-colour terminal degrades once, portably, instead of per-slot.

- `contrib/pi/rex-status.ts`: a pi extension that reports pi's state to Rex
  (OSC 7501: `working`, `idle`, `blocked` on a UI prompt), so a pi pane waiting
  for input gets the `*` view's agent-waiting color under Rex too. Install with
  `cp contrib/pi/rex-status.ts ~/.pi/agent/extensions/`.
- `*` view: an AI agent pane waiting for input (idle, done, or blocked on a
  permission / question) shows a `⏸` marker in a dedicated color, and its
  session header takes that color with an `N waiting` summary. Read from herdr's
  `agent_status` and Rex's program status (OSC 7501). Set the color with
  `tuicolor.agentwaiting=`. See [docs/modes/panes.md](docs/modes/panes.md).
- `multiplexer=rex`: support the Rex terminal next to tmux and herdr. The `*`
  and `#` views list every Rex session, window and block (one `rex do`
  snapshot), and selecting a row focuses that block or session in the Rex app,
  or creates a new session rooted at the directory. `last-session` switches to
  the previous Rex session using the server's own focus history. Output capture
  is not supported for Rex yet. See
  [docs/multiplexer.md](docs/multiplexer.md#rex).
- `dropdown.historyposition=above`: draw the Up-arrow history box above the
  prompt instead of below it. Predictions (Down on an empty line) stay below. See
  [docs/configuration.md](docs/configuration.md#dropdownhistoryposition).
- Source mode (`|`, `prefix.source=<char>`): the zsh and bash hooks record every
  visited directory containing `.git` or `build.xml`, and whether it is a git
  source. Selecting a git source with several worktrees offers a picker. The
  choice opens in a tmux session / herdr workspace named after its directory,
  reusing one already rooted there and adding `-2`, `-3`, … on a name clash. A
  linked worktree is recorded as its main repository. See
  [docs/modes/source.md](docs/modes/source.md).
- `smarthistory last-session [--print]`: switch back to the previously active
  tmux session or herdr workspace; run it twice to toggle, like `cd -`. tmux
  uses `tmux switch-client -l`. herdr has no such command, so the shell
  server's new background monitor records herdr's workspace focus history
  from its event stream. Meant for a key binding, e.g. tmux
  `bind-key L run-shell "smarthistory last-session"`. See
  [docs/multiplexer.md](docs/multiplexer.md#switching-back-smarthistory-last-session).
- The shell server now forks a background multiplexer monitor
  (`shellserver.monitor=on|off`, default on). Every
  `shellserver.monitor.interval` ms (default 2000), and on herdr also right
  after any workspace/tab/pane change, it caches the tmux/herdr snapshot,
  including herdr pane command lines. The TUI's `*` and `#` modes show that
  cache right away instead of waiting on `tmux`/`herdr`. `*` then re-fetches
  live in the background and swaps the result in if anything changed. A
  snapshot older than 6 s is ignored. See
  [docs/shell-server.md](docs/shell-server.md#background-multiplexer-monitor).
- Number keys in `*` (panes) mode: the first ten visible rows show a `1` …
  `9`, `0` badge, and pressing that digit activates the row immediately, with
  no `Enter`. The `Sessions` heading is skipped, and session/workspace
  numbers are bold. Plain digits only jump while the filter is empty, so `*w4` still
  filters. `Alt`+digit always jumps. See
  [docs/modes/panes.md](docs/modes/panes.md#number-keys).
- Session shortcuts: `session.<key>.shortcut = "ho"`. In `*` mode, typing the
  shortcut prefix (`panes.shortcutprefix`, a space by default) lists the
  sessions that have a shortcut. Typing one of them creates or switches to
  that session at once, without `Enter`. A shortcut that is the start of a
  longer one waits for the longer one. `panes.shortcutprefix = ""` drops the
  list and matches the filter directly. See
  [docs/modes/panes.md](docs/modes/panes.md#session-shortcuts).

### Changed

- `*` view: now a session picker. Each running session takes one row, and every
  destination says **Switch** or **Create**. Press `F7` or search to see the
  individual panes. The first destination is at the bottom, as in other modes.
- Rex: the `*` view shows each host's sessions as soon as that host answers,
  without moving the selection. Sessions are marked `[local]` or `[host]`.
- `import` no longer moves a command back in time: when a command is already
  in the database, the newer of the two timestamps wins, and the exit code
  only changes with it. Importing the same file twice, or two files in either
  order, gives the same result. Its "updated" count now only counts entries that
  actually changed.
- TUI: timestamps are shown in local time instead of UTC.
- TUI: the `|` worktree picker is wider and shows when you last worked in each
  worktree (newest command in it or below it, not counting nested worktrees)
  instead of its path.
- TUI: the `*` panes view's zoxide and worktree directory rows show when you
  last worked there instead of 1970.
- TUI: the `*` Directories (configured sessions) and the `|` worktree picker
  are sorted by last visit, most recent first; never-visited entries keep their
  original order at the end.
- TUI: the `*` view's hosts group is sorted by last connection, most recent
  first; never-connected hosts keep config order at the end.
- TUI: the `*` view's zoxide and worktrees groups are sorted by last visit too;
  the zoxide group's 10 rows are now the most recently visited zoxide
  directories rather than zoxide's top frecency ones.
- TUI: configured session directories (`*` mode) and source directories (`|`
  mode) show when you last ran a command there instead of 1970; rows with no
  time at all (group headers, never-visited directories) show a blank age and
  `never` in the details pane.
- TUI: history rows no longer repeat the full timestamp (the age column and the
  details pane already show it); empty mark/capture columns are blank instead of
  `[ ]` / `.`; the footer only shows the theme badge when a theme is selected.
- The shell server checks every 10 s, instead of every minute, whether its
  socket was removed or replaced, and whether its monitor is still running.

## 3.0.0 - 2026-10-18

### Added

- The TUI's `C-f` FUZZY match mode now highlights the characters it actually
  matched, not just contiguous substrings: the highlight marks every character
  consumed by the subsequence, so a query like `gco` lights the `g`, `c` and `o`
  scattered through `git commit`. Previously fuzzy mode reused the substring
  highlighter, so a genuine subsequence match (the whole point of fuzzy mode)
  showed no highlight unless the query also happened to be a contiguous
  substring.
- New `Action::CreatePersistentSession` (unbound by default) — save the
  multiplexer session you are *in* as a persistent `session.<id>` entry. It
  opens the same dialog as `Action::AddSession`, pre-filled with the current
  directory as `Dir` and the current session/workspace name as `Name` so the
  name can be overwritten before saving. Unlike `AddSession` it acts on the
  running session rather than the selected row, so it needs no row selection —
  it works with an empty result list, in every mode. See
  [docs/actions.md#createpersistentsession](docs/actions.md#createpersistentsession).

### Changed

- `Action::CreateWorktree` now groups worktrees per project under a configured
  `worktree.basedir`: `<basedir>/<repo-name>/<branch>`, instead of the flat
  `<basedir>/<branch>`. Pointing one base directory at several repos no longer
  mixes their checkouts. With no `worktree.basedir` set, the dialog now asks
  where to create the worktree (a new step between the branch/base-branch
  questions and the project assignment) and previews the resolved target as
  you type; a blank answer keeps the previous sibling default
  (`<repo-parent>/<repo-name>-worktrees/<branch>`), which is already per-repo.
  See [docs/configuration.md#worktree--mode](docs/configuration.md#worktree--mode).

### Added

- The Details and Output Preview panes now hide automatically below 20
  terminal lines, giving that space back to the history list instead of
  squeezing both into an unreadable sliver. Purely a rendering change — the
  `Action::TogglePaneVisibility`/`Action::IncreasePaneHeight` settings are
  unaffected and the panes reappear on their own once the terminal is tall
  enough again. See
  [docs/actions.md#togglepanevisibility](docs/actions.md#togglepanevisibility).
- New `Action::CycleRecentPrefixes` (`F12`) — cycle through every prefix mode
  except `*` panes, ordered most-recently-used first (a mode never used this
  session falls back to its declared order). Unlike the existing
  `CycleNavPrefix` (`C-z`, a fixed panes/directories/zoxide sequence), this
  covers the whole prefix set and reorders itself as you work. The typed query
  body is preserved across the switch, same as `CycleNavPrefix`/`PickPrefix`.
  See [docs/actions.md#cyclerecentprefixes](docs/actions.md#cyclerecentprefixes).
- `-` (JIRA) mode: cycling the "create JIRA issue" dialog's Issue Type to
  `Epic` now auto-inserts an "Epic Name" field (JIRA's own required field for
  Epics, distinct from Subject) seeded from the current Subject text —
  requires the new `JIRA_EPIC_NAME_FIELD` env var (see
  [docs/configuration.md](docs/configuration.md#jira--mode)); unconfigured,
  nothing changes. Selecting a JIRA row and pressing `Action::CreateWorktree`
  now opens the create-worktree dialog (previously gated to `;` mode only)
  with the branch-name filter pre-filled `feature/<KEY>`, or `bug/<KEY>` when
  the issue's type is Bug.
- New prefix query-syntax help overlay (`F3`, `Action::PrefixHelp`) — a
  cheatsheet of the actual query syntax the active prefix mode accepts
  (`#tag`, `[[link]]`, `[attr:value]`, `(a OR b)` grouping, negation,
  `!!type`/`!type`, per-mode specifics), distinct from the existing `Ctrl-A`
  help overlay (keyboard shortcuts only). Resolves the mode from the `F1`
  prefix picker's highlighted row if it's open, otherwise the currently
  typed query's prefix; with neither, shows a one-line-per-prefix overview.
- New `!!type` / `!type` query shorthand in `@` notes, `!` todo, `:` segments,
  and `"` similar mode — a shorter, `type`-specific alternative to the general
  `[type:value]!` attribute syntax. `!!jira` excludes `type: jira` (a pure
  alias for `[type:jira]!`); `!jira` restricts results to **only** `type:
  jira`, a new capability, repeatable as an OR allow-list (`!jira !meeting`
  means "jira or meeting"). See
  [docs/modes/notes.md#type-shorthand](docs/modes/notes.md#type-shorthand).
- New `smarthistory completions <shell>` — prints a shell tab-completion
  script for `smarthistory`'s own subcommands and flags to stdout
  (`eval "$(smarthistory completions zsh)"`; bash/fish/powershell/elvish
  also supported). Unrelated to `smarthistory init`, which sets up the
  interactive history-widget integration (Up/Down recall, the live
  dropdown, etc.) — this only teaches your shell to complete
  `smarthistory <TAB>` and its flags. Generated directly from the CLI's own
  `clap` command definition, so it never drifts out of sync as subcommands
  are added.
- Two opt-in debug logs for investigating reported TUI responsiveness/config
  issues, off by default: `SMARTHISTORY_DEBUG_PERF=1` writes timings (over
  ~30ms) for the main loop's per-frame and per-key work, plus the segments
  background search and its highlight step, to
  `~/.local/cache/smarthistory/perf-debug.log`; `SMARTHISTORY_DEBUG_KEYBINDINGS=1`
  logs every actual write to a `key.*` config line to
  `~/.local/cache/smarthistory/keybindings-debug.log`. Same pattern as the
  existing `SMARTHISTORY_DEBUG_HERDR` tmux-snapshot log.
- The `dropdown.predict` prediction box's border now draws in `tuicolor.warning`
  instead of the `tuicolor.accent` every other dropdown box (real history,
  typed search) uses — a guess is now visually distinct from a real past
  command at a glance, using colors already read from the active theme, no new
  config setting needed. See
  [docs/configuration.md#dropdownpredict](docs/configuration.md#dropdownpredict).

### Changed

- **Breaking**: `host.<key>` entries (the `# hosts` block in `*` panes mode) no
  longer read `~/.ssh/config` at all. Previously, every `Host` block there
  without a matching `host.<key>` was auto-appended as a synthetic host row,
  and a `host.<key>` entry you did define had any field you left blank
  (`hostname`/`user`/`port`/`identity`) silently filled in from a matching SSH
  config block. Both are gone — the hosts list is now exactly, and only, your
  explicit `host.<key>` entries, with every field using just what you set (or
  its own fallback: `host` for `hostname`, `$USER` for `user`, port 22). A
  `host.<key>.host` naming an `ssh` alias still works fine — the actual `ssh`
  invocation still consults `~/.ssh/config` normally, this only removes
  smarthistory's own parsing of it. If you relied on auto-appended hosts,
  add an explicit `host.<key>` entry for each one you still want (see
  [docs/configuration.md#hostkey](docs/configuration.md#hostkey)).

### Fixed

- `C-f`'s `FUZZY` / `REGEX` algorithms now fall back to the mode's **normal**
  search in every prefix mode that can't actually apply them — e.g. the project
  picker (`.`), notes (`@`), todos (`!`), JIRA (`-`), and any other mode whose
  `fetch` runs its own search first. Previously the algorithm-aware post-filter
  ran on top of those modes' already-narrowed rows and could only *drop* valid
  hits: a project note matched via its body text was discarded because its
  list-row text (filename/title) didn't contain the typed words. The algorithm
  is now applied only where it's real — history (no prefix), output (`+`),
  directories (`#`), panes (`*`), and files (`/`).
- The row match-highlight now covers **every** word of the search, not just the
  last. In a prefix mode (e.g. `*`, `#`, `@`, `/`) the highlight ran against the
  raw query including the leading prefix character, which was welded onto the
  first word — so that word never matched the row text and stayed unhighlighted
  (with a two-word query, only the last word lit up). The highlight now runs
  against `search_body()` (the query with the prefix stripped), the same text
  the match itself is computed from.
- The `dropdown.predict` window showed its suggestions in **reverse** rank order
  and pinned the highlight to the bottom edge. Suggestions are ranked
  most-probable-first, but the window appended them furthest-rank-first, so the
  single most likely next command sat at the BOTTOM row and the least likely at
  the top; activating the list highlighted that bottom row, and `Down` then
  scrolled ranks *upward* past the most probable one. The window now shows rank
  increasing downward — most probable at the top, next most probable in the
  middle, next after that at the bottom — and `Down` enters on the top row and
  moves the highlight one row at a time (top → middle → bottom → the top row of
  the next page of three), with `Up` the exact inverse. `Up` from the top row
  (rank 1, the most probable suggestion) leaves no higher rank to reach, so it
  now exits into the real history box with the youngest entry recalled at the
  bottom of its list, replacing the previous behavior where `Up` first jumped
  *down* the list before exiting. See
  [docs/configuration.md#dropdownpredict](docs/configuration.md#dropdownpredict).
- Live-dropdown cursor keys felt non-monotonic: `Up` on a typed line wrapped to
  the **oldest** candidate on its first press (`selected - 1` under wraparound
  took 0 → `n-1`), so one press jumped across the whole list and a subsequent
  press only stepped back one — the exact opposite of `Down`, whose first press
  anchors on the top row and then steps down one at a time. `Up` and `Down` are
  now mirror images: each anchors on the row at the end it heads toward (`Down`
  → newest, `Up` → oldest) and then moves a single row per press, wrapping only
  at that end. See
  [docs/configuration.md](docs/configuration.md#dropdownenabled).
- `Ctrl-A`/`Ctrl-E`/`Right`/`Left` could rewrite the command line to a candidate
  that was no longer highlighted. A re-render (any keystroke) correctly resets
  the "navigated" flag but left the selected row index pointing at the old row,
  and those four bindings committed that index unconditionally — so typing one
  more character after navigating and then pressing `Right` replaced the line
  with a row the box wasn't even showing as selected. A re-render now resets the
  index too, and `_smarthistory_dropdown_commit` refuses unless a row is actually
  highlighted (`chosen == 1`, the same navigate-first rule `Tab`/`Enter`
  already used) — the four bindings fall through to their plain zsh behavior
  (`beginning-of-line`/`end-of-line`/`forward-char`/`backward-char`) instead, so
  cursor movement is no longer hijacked on an un-navigated box.
- The `dropdown.predict` docs claimed `Tab`/`Enter` accept the top prediction
  directly on the passive empty-line glance; in practice both are (correctly)
  gated on a row being highlighted, so nothing was accepted until `Down`
  activated the list. Docs corrected to describe the real navigate-first
  behavior. See
  [docs/configuration.md#dropdownpredict](docs/configuration.md#dropdownpredict).

- Typing in the shell was slow when `dropdown.highlight=on`: every keystroke
  spawned `bat` (~16ms of a ~21ms keystroke) and re-styled every candidate from
  scratch, even though the same commands had already been styled by earlier
  keystrokes. Syntax spans are now cached for the shell session, keyed by the
  candidate's exact text — a command's colors depend only on its text and the
  resolved theme, both fixed once the palette is resolved at init, so a
  cache hit is always byte-identical to a fresh `bat` run. Only candidates the
  session hasn't styled yet are sent to `bat`. Retyping an already-seen command
  now makes **zero** `bat` calls: on a real history, a `highlight=on` keystroke
  went from ~21ms to ~5ms, matching the `highlight=off` floor (measured with a
  PATH shim counting actual spawns; cached output verified identical to
  uncached across `g`/`gi`/`git`/`git `/`git s`/`git st`/`git status`).
  `dropdown.enabled=off` and `highlight=off` are unaffected — the search call
  every keystroke already makes dominates there. See
  [docs/configuration.md](docs/configuration.md#dropdownhighlight).
- Selecting a pane row in `*` (panes) mode under herdr could land you on the
  wrong pane — or on no change at all. The staged command was
  `herdr pane zoom <id> && herdr pane zoom <id> --off`, i.e. a *zoom toggle*
  used as a focus primitive: it only moves focus as a side effect of zooming,
  so it did nothing when the target pane was the only pane in its tab
  (`pane.zoom` reports `reason: "single_pane"` and leaves focus untouched — a
  very common layout), and it could never distinguish two panes sharing a tab,
  leaving the target tab zoomed if the un-zoom half failed. herdr 0.9.x has no
  CLI that targets a specific pane id (`herdr pane focus` is directional and
  requires `--direction`; `herdr tab focus` restores whichever pane was last
  focused in that tab; `herdr agent focus` takes only agent rows), so the row
  now stages a new `smarthistory herdr focus-pane <id>` subcommand, which calls
  the socket API's `pane.focus` method directly. That method is the only
  pane-id-scoped focus herdr exposes; it lands on the exact pane across
  workspaces and tabs, and never touches zoom state. The socket path comes from
  `$HERDR_SOCKET_PATH` (which herdr sets in the pane the command runs in), with
  the documented fallback to a named session's socket or the default one under
  the herdr config dir.
- Real-history `Up`/`Down` walking (an empty line, recalling past commands):
  every press after the very first one could get misrouted into the
  typed-search dropdown's generic candidate-cycling instead of continuing
  to walk history — visible as the recalled command appearing "stuck" or
  cycling back to the first entry after only a few presses. Cause: the
  real-history preview box reuses the same `_smarthistory_dropdown_visible`/
  `_smarthistory_dropdown_chosen` state the typed-search dropdown and
  prediction list paint through, and once the first press recalled a
  non-empty command into `BUFFER` (making `LBUFFER` non-empty from then
  on), `Up`/`Down`'s dropdown-routing check treated every later press as
  "a dropdown is showing" too. A new `_smarthistory_walking_history` flag
  now tracks which of the three actually owns that shared paint state, and
  the routing check defers to plain real-history continuation whenever
  it's real-history's own box on screen.
- `dropdown.predict`'s prediction list (reached via `Down` once real history
  on an empty line is exhausted): pressing `Down` repeatedly past the 3
  initially-shown candidates wrapped straight back to the first one instead
  of revealing further suggestions, which read as the widget being stuck.
  `Up`/`Down` now page through a deeper pool of up to 15 predicted
  candidates 3 at a time, mirroring the sliding-window preview real
  history walking already uses, and stop with a status hint at either end
  instead of wrapping — `Up` at the top still exits back into real history
  as before. See
  [docs/configuration.md#dropdownpredict](docs/configuration.md#dropdownpredict).
- `;` (worktree) create flow: typing a new branch name containing a space
  (e.g. "fix login bug") reached `git worktree add -b` untouched — git
  branch names can't contain spaces at all, so the create failed with a
  raw git error instead of just working. Whitespace runs in a typed new
  branch name now collapse to a single `-` (matching the sanitization the
  `PickProject` step already did for project slugs), without touching the
  `feature/PROJ-123` / `bug/PROJ-123` `/`-hierarchy or case the JIRA-row
  branch-name prefill relies on.
- "Create JIRA template from issue" could silently fail to write the
  template: once the "Template name?" prompt was submitted, the
  background fetch it kicked off had no keymap guard beyond
  `Action::Cancel` — a stray keypress (most commonly Enter) while the
  fetch was in flight fell through to the normal dispatch and
  staged-and-exited on the still-selected source JIRA row before the
  fetch (and the template write it triggers) ever completed, which
  looked like "it just opens the previous ticket instead of writing the
  template." `run_loop` now swallows every key except `Action::Cancel`
  while that fetch is outstanding, same as its sibling in-flight guards.
- The typing UI could freeze for several seconds when a `:` (segments) query
  narrowed on a large notes vault (e.g. a multi-word query like "classification
  database"). The search itself was already backgrounded and debounced, but
  `App::refresh()` — run on every keystroke — re-cloned the entire cached
  result set twice on the main thread regardless of whether a new result had
  actually arrived, since its cache short-circuit was keyed on the typed query
  text even though segments/similar/paperless/browser mode's fetch step
  ignores the query text entirely (it only reads the background thread's last
  posted result). `refresh()` now keys its short-circuit on each mode's own
  result-version counter instead, so typing no longer re-clones anything until
  a debounced search actually completes.
- The TUI could stall for 10+ seconds while a `:` (segments) result list was
  on screen, independent of the search itself (already fast/backgrounded).
  Root-caused via the new `SMARTHISTORY_DEBUG_PERF` log to `highlight_matches`
  (the query-match bolding in each visible row): it re-walked the row's text
  from the start on every character position (`.chars().skip(i)` inside the
  position loop) to check for a match there, making it O(n²) in the row's
  text length. Invisible for an ordinary shell command, but segments mode's
  `command` field can be an entire flattened note section — tens of thousands
  of characters — so a multi-word query against a large note turned every
  redraw into a multi-second (or worse) stall. Now precomputes both char
  buffers once and slice-compares per position instead of re-scanning.
- The live dropdown's highlighted row was nearly invisible on most themes.
  `tuicolor.selection` (the only palette slot the widget consulted for it) is
  a *background* colour everywhere else in the app, but the widget painted it
  as a foreground on the left gutter's glyph — so on a dark theme the row
  marker was a dark grey-blue on an almost-black background. The highlighted
  row is now drawn as a full-width band across the entire line (gutter, text,
  padding, age column and right border), painted with `tuicolor.selection` as
  the background and `tuicolor.fg` as the text colour, bold — the same
  treatment the TUI's own list gives its selected row, so the two now agree.
  The exit-status glyph and the right-hand border keep their own colours on
  top of the band instead of being replaced by it. Purely presentational; no
  new config keys.

### Fixed

- `%` (processes) mode: sending a signal to a process did not update the list,
  so a process you had just killed kept its row on screen until the next
  keystroke re-ran the fetch — the list looked stale exactly when you were
  hunting a stubborn process. Confirming with `y` now re-reads the process list
  immediately, for both a successful send and a failed one (a failed send is
  usually "the process already exited" — the same refresh cleans that up). The
  cursor also stays on the row you were on instead of snapping back to the top,
  so several processes can be killed in a row.
- Six `KeyBindingsEditor` integration tests ran with no `$HOME` sandbox, so
  every `cargo test` silently rebound/unbound real actions in the
  *developer's own* `~/.config/smarthistory/config` — confirmed live
  (`key.create-worktree = F19` and `key.theme-picker = none`, matching two
  of the tests' hardcoded values, after nothing but running the test
  suite). Each now runs behind a `HomeSandbox` RAII guard (scratch `$HOME`,
  serialised via the crate-wide `ENV_LOCK`, restored on `Drop` so a failed
  assertion mid-test can't leak the override into later tests) — the same
  sandboxing `write_key_binding_to_config_tests` already used for its own,
  lower-level tests. If you've run the test suite locally, check
  `~/.config/smarthistory/config` for `key.create-worktree`,
  `key.theme-picker`, `key.dispose-worktree`, `key.down`, `key.up`, and
  `key.delete-word-backward` — any of these may have been overwritten.

## 2.2.0 - 2026-08-23

### Added

- New `Action::KeyBindingsEditor` — configure key bindings from inside the
  running TUI instead of hand-editing the config file. Browse every action
  (filterable, current binding shown, same listing the command palette
  uses), `Enter` to rebind (press the new key, applied immediately and
  persisted best-effort to `key.<config_key>=<spec>`), `Delete` to unbind.
  Rebinding to a key already used by another action is only flagged when the
  two could genuinely compete for it (same mode-scope check
  `smarthistory config check` already uses) — binding the same key to two
  actions scoped to different, mutually-exclusive prefix modes is allowed
  without a warning; confirming a genuine conflict removes the key from
  whichever action had it before (only that one key, any of its other
  bindings are left alone). Ships unbound by default; open it via the
  command palette or `key.key-bindings-editor=<spec>`. See
  [docs/actions.md](docs/actions.md#keybindingseditor).
- `smarthistory project select <slug> --since <duration>` backdates a project
  switch — for the common "I forgot to switch" case, where the project
  actually started a few minutes before you got around to running the
  command. `--since` accepts `s`/`m`/`h`/`d` unit suffixes, combinable
  (`1h30m`); the time between the backdated point and now moves from
  whatever was previously tracked over to the new project (closing the prior
  session and opening the new one at that same timestamp). Can only reach
  back to the start of whatever session is currently open (or the end of the
  most recently closed one) — not further into already-reported history; an
  out-of-range or unparseably large value is rejected with no changes made.
  The `.`-mode project
  picker now asks "started how many minutes ago?" after picking a project
  (blank = right now, unchanged from before) instead of switching
  immediately, so this is reachable from the TUI too, not just the CLI. See
  [docs/modes/project.md](docs/modes/project.md#selecting-a-row).
- `Action::CreateJiraIssue`, opened from a selected JIRA row, can now clone
  extra JIRA custom fields from the source issue via the new
  `JIRA_CLONE_FIELDS` env var (comma-separated `cf[<id>]` entries, same
  bracket syntax `CreateJiraIssueFromTemplate` uses). Cloned fields show up
  read-only in the dialog (with a "(cloned)" marker) and are sent unchanged
  to the new issue on submit; a failed fetch surfaces a warning instead of
  silently opening the dialog with the fields missing. See
  [docs/actions.md#createjiraissue](docs/actions.md#createjiraissue).
- New `Action::CreateJiraTemplateFromIssue` (unbound by default) — the
  reverse of `CreateJiraIssueFromTemplate`: on a selected JIRA row, asks for
  a template name, then generates a new template file capturing that
  issue's fields, including every populated custom field (not just whatever
  `JIRA_CLONE_FIELDS` is configured to clone). Refuses to overwrite an
  existing template with the same name; triggering it again on a different
  row while a fetch is already in flight is refused with a status message
  rather than silently dropping the first row's result. See
  [docs/actions.md#createjiratemplatefromissue](docs/actions.md#createjiratemplatefromissue).
- New `;` (Worktree) prefix mode — lists `git worktree` checkouts for the
  repo containing the current directory (`git worktree list --porcelain`),
  filtered by the typed query. Selecting a row creates a new tmux session /
  herdr workspace rooted there, the same staging `#` Directories / `~`
  Zoxide use. See [docs/modes/worktree.md](docs/modes/worktree.md).
- New `Action::CreateWorktree` (unbound by default, `;` mode only) — a
  step-through dialog that creates a new `git worktree` checkout: pick or
  create a branch, optionally pick a base branch for a new branch,
  optionally carry over the current checkout's uncommitted changes
  (`git stash`, including untracked files; skipped entirely — never applying
  an unrelated older stash — when there was nothing to carry over), and
  optionally bind the new worktree to a time-tracking project
  (`project.<slug>.dir=`). New `worktree.basedir`/`worktree.defaultbranch`
  config keys control where new worktrees are created and which branch is
  preselected as the base. See
  [docs/actions.md#createworktree](docs/actions.md#createworktree).
- New `Action::DisposeWorktree` (unbound by default, `;` mode only) — removes
  the worktree under the cursor via `git worktree remove`. Warns before
  removing about uncommitted changes and/or commits not yet pushed to the
  branch's upstream, when either applies, re-checked immediately before the
  removal actually runs (not just when the confirmation dialog first opened)
  so a change made in another terminal while the dialog is open can't be
  force-removed on a stale "clean" warning. See
  [docs/actions.md#disposeworktree](docs/actions.md#disposeworktree).
- Up/Down history recall in the zsh integration now shows a live preview
  box of the surrounding history entries as you walk through them — oldest
  on top, the command that's actually been recalled into the line on the
  bottom, sliding by one entry per press (Down mirrors it). Purely a visual
  aid: the recalled command is still placed directly on the line exactly as
  before, immediately editable or runnable with Enter.

### Changed

- The same key can now be bound to two or more actions that are only ever
  reachable in different, mutually-exclusive prefix modes (e.g.
  `key.create-worktree=d` and `key.download-jira-issue=d`) without triggering
  a "bound to the same key" warning — `smarthistory config check` and the
  key-binding loader now only flag a real conflict when the actions could
  actually compete for the same keypress. A key shared between such an
  action and an unscoped (global) action still resolves correctly too: the
  mode-specific action wins while its mode is active, the global one wins
  everywhere else.

### Fixed

- Every modal dialog in the TUI now closes on your configured `Cancel`
  binding, not just a hardcoded `Esc` — describe/correct/question/help
  views, the theme picker, comment editing, the add-session/add-host and
  JIRA dialogs, and note compose/create all previously only checked for
  `Esc` directly, so remapping `key.cancel=...` away from `Esc` left them
  impossible to close except by force-quitting the whole session with
  Ctrl-C.
- Key specs now accept function keys beyond F12 (`F13`-`F24`+, e.g. media
  keys or keys remapped via a tool like Karabiner-Elements) — previously
  only `F1`-`F12` were recognized by name, so binding one of these keys
  (including via the new key-bindings editor, which captures the raw
  keypress) would write out fine but silently fail to parse back on the
  next config load, reverting the binding with a warning.

## 2.1.0 - 2026-08-20

### Added

- Command palette (`Action::CommandAction`): rows now render as three
  aligned columns — description (word-wrapped onto extra lines instead of
  truncated when it's too long for the column), key binding, and the
  internal action name (`config_key`) — instead of one flat line per
  action. Row order is most-recently-used first: running an action from
  the palette moves it to the top for next time (deduplicated); actions
  never run from the palette keep their original declaration order.
  `Cancel`/`ClearQuery`/`Run` and raw query-cursor editing actions
  (`MoveCursorLeft`, `Home`, `Backspace`, etc.) always sink to the very
  bottom regardless of recency. This order is now persisted to the
  session file (`~/.local/cache/smarthistory/session`) on exit and
  restored on the next launch, so it survives across restarts.
- New `Action::CreateJiraIssue` (unbound by default; bind via
  `key.create-jira-issue=<spec>` or open via the command palette): opens a
  dialog to create a JIRA issue (Project, Subject, Description, Labels, Issue
  Type) via `POST /rest/api/2/issue`. Project and Issue Type are closed-set
  selectors cycled with `Left`/`Right`, sourced from the new
  `JIRA_AVAILABLE_PROJECTS`/`JIRA_AVAILABLE_ISSUE_TYPES` env vars (the latter
  defaulting to `Epic, Initiative, Story, Task, Bug`). Opened from a selected
  note row, Subject/Description/Labels are pre-filled from the note's
  filename/content/tags; opened from a selected JIRA row, they're pre-filled
  from the selected issue and the new issue gets a `Relates` link back to it
  on creation. Description word-wraps, renders a reversed-video cursor glyph,
  and auto-scrolls to keep the cursor's line visible (`Up`/`Down` move a line
  at a time), so a long pre-filled body stays fully editable rather than only
  appendable off-screen. See
  [docs/actions.md#createjiraissue](docs/actions.md#createjiraissue) and
  [docs/modes/jira.md](docs/modes/jira.md#creating-a-new-issue).
- New `Action::CreateJiraIssueFromTemplate` (unbound by default): opens a
  picker over the markdown files in `~/.config/smarthistory/templates/jira/`,
  then the same create-issue dialog above, pre-filled with the template's
  frontmatter-defined fields. Frontmatter keys are classified into 4 buckets:
  `project`/`issuetype`/`summary`/`labels` set that standard field's starting
  value; `cf[<digits>]` becomes an editable field sent as a real JIRA custom
  field (`customfield_<digits>`) on submit; `created`/`updated` are silently
  dropped (note-tooling metadata); anything else becomes an editable
  "parameter" field folded into Description as a prepended `**name:** value`
  line on submit. Row-based prefill (note/JIRA row) always wins over a
  template's `summary:`/`labels:`/body when a row is selected. See
  [docs/actions.md#createjiraissuefromtemplate](docs/actions.md#createjiraissuefromtemplate).
- `smarthistory project report` and the web dashboard's day overview now show a
  "Standard work time" total — the day's first tracked activity (a command or a
  website visit) to its last, minus the excess of any gap beyond
  `project.idlethreshold`, the same idle-capping rule the per-command duration
  and `project_sessions` lifecycle already use, just applied across the whole
  day at once instead of per-project or per-session. Day-level, not per-project
  — `--project`/`?project=` don't narrow it. New `standard_work_secs` field on
  `/api/report`'s JSON response.
- New `smarthistory project current --with-time` flag: also prints today's
  accumulated active seconds for the resolved project on a second stdout line.
  New `prompt.project`-published env vars `$SMARTHISTORY_PROJECT_TIME` (raw
  seconds) and `$SMARTHISTORY_PROJECT_TIME_HM` (`hh:mm`, computed in zsh from
  the raw-seconds value — no extra subprocess call), kept in sync alongside the
  existing `$SMARTHISTORY_PROJECT` by
  `_smarthistory_precmd`/`_smarthistory_sync_prompt_env` — see
  [Published environment variables](docs/configuration.md#published-environment-variables)
  for prompt examples.
- New `project.<slug>.sticky = on` config key: entering a sticky
  `project.<slug>.dir` directory also persists `<slug>` into `project_current`
  (the same upsert `project select`/`.`-mode selection does), making it the new
  background project — a plain (non-sticky) `.dir` binding is purely transient
  and has no lasting effect once you leave it, reverting to whatever
  `project_current` was before. With `sticky` on, leaving the directory
  afterward, any subsequent directory with no marker file or `.dir` binding of
  its own keeps attributing to `<slug>` instead of reverting. Only fires from a
  real shell command running in `pwd` — never from file-tracking events (which
  resolve a file's own directory, not necessarily the shell's `pwd`), while
  paused, or when a `.smarthistory-project` marker file is what actually won the
  resolution instead of the sticky binding. See
  [Sticky project directories](docs/modes/project.md#sticky-project-directories).
- New `prompt.project = on` config key (default `off`): `_smarthistory_precmd`
  resolves the current time-tracking project after every command and publishes
  it as `$SMARTHISTORY_PROJECT` (kept in sync by
  `_smarthistory_sync_prompt_env`, same as the existing
  `$SMARTHISTORY_MODE`/`$SMARTHISTORY_MATCHMODE`), for a prompt segment showing
  which project a directory tracks to — a `starship`/
  `oh-my-posh`/plain-zsh-`RPROMPT` example is in
  [Published environment variables](docs/configuration.md#published-environment-variables).
  Off by default since, unlike the mode/matchmode vars, publishing it costs a
  real `smarthistory project current` subprocess call per command.
- `smarthistory serve`'s day overview now shows a donut chart of that day's
  active time per project, next to the existing project list — a plain CSS
  `conic-gradient` (no chart library, no canvas/SVG), with a clickable legend
  that links straight to each project's detail view for that day. Purely a
  dashboard rendering change; the API response shape is unchanged.
- New `smarthistory serve`: an HTTP server exposing the same time-tracking data
  `project report` prints as text — a JSON API
  (`/api/report`/`/api/history`/`/api/projects`) plus an embedded single-page
  web UI (overview of every project active on a day, a drill-down detail view
  with collapsible files/notes/links lists, date navigation, and a project
  search view showing the last 7 days of tracked time, with real browser
  back/forward via `history.pushState`/`popstate`). No authentication — binds to
  `127.0.0.1` by default (`serve.host`/`serve.port` config keys, or
  `--host`/`--port`), with a startup warning if widened past loopback. Every
  request opens its own short-lived read-only DB connection. `axum`/`tokio` were
  already fully compiled into the dependency tree transitively via
  `note_search`, so adding them directly costs no extra binary weight. The
  day-report aggregation previously inline in `ProjectAction::Report`'s handler
  is now the shared `build_day_report` function, so the CLI's text report and
  the web API can never drift apart. See `docs/server.md`.
- New `smarthistory daemon`: a file-watching loop that records file changes in
  configured project directories as `file_events` (created/modified/deleted),
  attributed to the project the file lives in — the automatic counterpart to the
  editor-hook `smarthistory file` command, capturing activity that never goes
  through the shell (GUI editors, browsers, any non-terminal app). Configurable
  via `daemon.*` keys: `daemon.watch` (which directories to watch; defaults to
  every `project.<slug>.dir` entry), `daemon.ignore-dirs` (directory basenames
  to skip, combined with the built-in `DEFAULT_IGNORES`), `daemon.ignore-files`
  (file globs to skip), `daemon.events` (which event kinds to record),
  `daemon.debounce-ms` (the window that coalesces an editor save's event burst
  into one row), and `daemon.enabled` (kill switch). Uses the `notify` crate
  (FSEvents on macOS, inotify on Linux). See `docs/daemon.md`.
- The `file_events` table now supports a `deleted` event kind (recorded by the
  daemon on file removal); `project report` prints a new "Files deleted"
  section. Existing databases are migrated automatically.
- New `daemon.merge-window-ms` config key (default `1000`): many editors — vim's
  default save strategy among them — save by renaming the original file away and
  writing a new one at the same path, which the daemon's watcher reports as
  `Remove` immediately followed by `Create`, not a `Write`. A `deleted` event
  now waits up to this window for a matching `created` event at the same path
  before being recorded; a match merges the pair into a single `modified` event
  instead of a spurious delete-then-recreate. `0` disables merging. A genuine
  deletion is still recorded once the window elapses, and nothing pending is
  ever silently dropped — the daemon flushes every still-pending delete before
  it exits, `--once` included.

- New `smarthistory comments list|add|delete`: manage comment-expansion entries
  (`command_comments`) directly instead of only setting one via `add --comment`
  on the original command. `list` prints every stored comment with its exact
  command, flagging any orphaned ones (no matching `history` row, so `expand`
  won't resolve them yet). `add <command> <comment>` attaches/overwrites a
  comment; `delete <command>` removes one.
- New `tui.highlight=on|off` config key (default off): the TUI's history list
  syntax-highlights each `command`-mode row via
  [`syntect`](https://github.com/trishume/syntect) — the same engine `bat`
  itself is built on, compiled directly into `smarthistory` (no external `bat`
  binary required, unlike `dropdown.highlight`) — while there's no active search
  query (the matched-substring search highlight takes over instead the moment
  you start typing). Highlighted results are cached per
  `(color scheme, command text)`, since the TUI redraws roughly every 100ms
  regardless of input.
- `Ctrl-S`/`smarthistory next`/`dropdown.predict` (the "next command" predictor)
  now scope by the current search mode (SESS/DIR/GLOBAL) instead of always
  predicting from the entire unscoped global history. New `Commands::Next` flags
  `--session`/`--directory <DIR>` restrict which rows are even eligible to be
  paired as a predecessor/successor -- not just filter the output -- so a
  command from a different, concurrently-active pane (or an unrelated directory)
  can never spuriously count as "next" for this scope. `Ctrl-S` and the
  dropdown's prediction both pass the current mode automatically; GLOBAL keeps
  the previous unscoped behavior.
- New `dropdown.predict=on|off` config key (default off): when the command line
  is empty, the live dropdown widget shows predicted next commands instead of
  nothing, using the same successor-frequency data `Ctrl-S`/`smarthistory next`
  already computes. Capped at 3 candidates regardless of `dropdown.limit`.
  Selecting a prediction works exactly like selecting a normal search result.
- `Ctrl-R` now takes over any text already on the command line as the TUI's
  starting search query, instead of always restoring the last search regardless
  of what's typed. An empty command line still restores the persisted last
  search, unchanged. The positional `smarthistory tui [QUERY]` argument itself
  now takes final precedence over the persisted `session.query` whenever it's
  non-empty, matching `--prefix`'s existing precedence (an empty or omitted
  value still falls back to the session as before).
- New `smarthistory ask <question>` / console question mode: type
  `?question text` directly at the normal zsh prompt (no TUI) and press Enter. A
  transient `Thinking…` line shows while the request is in flight, then -- on an
  interactive terminal -- gets replaced in place by the colorized
  `LLM Answer`-headed answer, using the same last-command context as the TUI's
  `?` mode. If the answer suggests one or more commands, an interactive numbered
  pick list stages the chosen one into the next prompt for review -- it is never
  run automatically. Intercepted at `accept-line` in `init.zsh` before the line
  would ever reach real shell execution; the question is recorded to history the
  same way a TUI-asked question is, so it appears identically in `?`-mode search
  and `project report`.
- Question mode (`?`): the last command run in the session — its command line,
  exit code, and captured output, if any — is now automatically included as
  context, so `?what does that do` or `?why did that fail` resolve "that"/"this"
  without retyping the command; a question unrelated to any command still works
  the same as before. `Tab` also submits the question now, same as `Enter`, so
  you don't have to reach for Enter after typing.

### Changed

- `smarthistory export`/`import` now cover the whole database, not just
  `history`/comments/output. Export format bumped to version 2 (version 1 files
  still import fine): every `command_comments` row is now exported independent
  of `history` (so a comment on a command with no `history` row, or whose only
  row falls outside `--since`/`--until`, still round-trips — previously it was
  silently dropped), plus new `file_events`, `project_sessions`, and the
  `project_current`/`project_pause` singleton state. Import upserts
  comments/sessions and inserts new file events (deduplicated, since the table
  has no unique constraint of its own); the `project_current`/`project_pause`
  snapshot is only applied if it's newer than what's already in the target
  database, so importing an old backup onto a live one can't revert the actual
  current project to a stale value.
- `highlight_with_bat`/`highlight_with_bat_auto` (the preview-pane syntax
  highlighters used by `ag`, `$` tags, CodeGraph, notes, todo, segments,
  similar, and files modes) are now backed by
  [`syntect`](https://github.com/trishume/syntect) in-process instead of
  shelling out to the `bat` binary, matching `tui.highlight`'s engine. No config
  or behavior change — same `Option<String>` ANSI output — but these preview
  panes now work without `bat` installed and no longer pay a subprocess call per
  render.

### Fixed

- Project time tracking (`project_sessions`, `project_current`, and the new
  `sticky` behavior above) never actually ran for commands recorded via
  `smarthistory capture-tmux`/`capture-herdr` — only the plain
  `smarthistory add` path resolved a project and opened/closed sessions. Since
  `_smarthistory_precmd` routes through `capture-tmux`/`capture-herdr` for
  anyone inside a real tmux pane (with pipe-pane output logging set up) or a
  herdr workspace — likely most interactive usage, not the exception — this
  meant project tracking silently never engaged for a large share of users, with
  `project report` always showing everything as `untracked` regardless of
  `project.<slug>.dir` config. Both commands now call the same project
  resolution/session-lifecycle sequence `add` always has, via a new shared
  `track_project_for_pwd` helper, so tracking works the same no matter which of
  the three recording paths a given command happens to take.
- `smarthistory serve`'s `/api/report` was slow to load a day, and could
  outright fail to load one at all. Three separate issues, all in
  `build_day_report`'s website-visits section:
  - Every request re-copied each configured/auto-detected browser's _entire_
    history database from scratch (Chrome/Firefox/Safari history files are
    routinely tens to hundreds of MB) just to filter it down to one day's
    entries in-process afterward. Now cached process-wide for 30 seconds, keyed
    by the resolved source list — clicking through several days in one sitting
    pays for the copy once, not once per click.
  - Every request re-issued a live JIRA REST call for every distinct issue key
    referenced that day, even for a day just viewed a second ago — the
    label-lookup cache `resolve_project_for_website_visit` uses was rebuilt
    empty on every call instead of persisting. Now cached process-wide for 5
    minutes, shared across requests, so a ticket referenced across multiple days
    only costs one round-trip for the life of the server.
  - When JIRA is configured, resolving a JIRA-linked visit builds (and, at the
    end of the request, drops) a `reqwest::blocking::Client` — which internally
    spins up its own tokio runtime. Doing that from a worker thread already
    inside `axum::serve`'s own runtime panicked ("Cannot drop a runtime in a
    context where blocking is not allowed"), crashing the connection outright
    for any day with a JIRA-linked visit. Every handler now runs its
    (synchronous, DB/filesystem/network-bound) work via
    `tokio::task::spawn_blocking` instead of directly on the async runtime's
    worker thread, which fixes this and, incidentally, stops that same
    synchronous work from blocking the runtime's worker threads in general.
- `Up` on an empty command line no longer gets hijacked by the
  `dropdown.predict` prediction dropdown. With both `dropdown.enabled=on` and
  `dropdown.predict=on`, an empty prompt after running a command shows a "what
  usually comes next" hint — but `Up`/`Down` unconditionally routed into
  navigating _that_ list whenever it was visible, so pressing `Up` to recall the
  command you'd just run silently did nothing (or landed on an unrelated
  predicted successor) whenever `smarthistory next` happened to have a
  suggestion for it. `Up` now always walks real history first. `Down` keeps a
  path to predictions, but only once real history is genuinely exhausted walking
  forward (pressed first with nothing navigated yet, or `Down`'d all the way
  back after `Up`'ing into history) — at that point it activates the prediction
  dropdown and highlights its first candidate, same as navigating there
  manually; `Up`/`Down` then cycle the predictions like a normal typed-search
  dropdown until reset, and pressing `Up` again at the very top candidate exits
  predictions back into real history right where `Down` left off, mirroring how
  `Down` got in. `Up`/`Down` on a normal typed-search dropdown (non-empty line)
  are unaffected. `Down`'s predictions also work on the very first empty prompt
  of a brand-new shell now: with no last command run yet, `smarthistory next`
  has no successor to predict from, so it falls back to the most frequent
  commands among the last 100 history rows instead of showing nothing, excluding
  `smarthistory ask`/`?`-mode question entries (also real `history` rows, but
  not commands worth suggesting back) (DIR scope still applies; SESS scope is
  skipped for this fallback specifically, since a session-scoped query is
  guaranteed empty at that exact moment). `smarthistory next`'s `command`
  argument is now optional for this. (Also fixed a pre-existing off-by-one in
  `Down`'s "start of list" boundary check, masked until now because it happened
  to produce the same empty-buffer result either way.)
- Added three indexes on `history` (`timestamp`, `session_id, timestamp`,
  `directory, timestamp`) that the schema was missing. The main history fetch
  sorts by `timestamp DESC` and the SESS/DIR scopes additionally filter by
  `session_id`/`directory` equality, none of which the existing
  `idx_history_dedup` (command, directory, session_id) could serve — every fetch
  fell back to a full table scan plus an external sort before `LIMIT 1000` could
  truncate anything. At small history sizes this was unnoticeable; at very large
  ones (hundreds of thousands to millions of rows) it meant every keystroke
  re-scanned the whole table. Verified via `EXPLAIN QUERY PLAN`: SESS-scoped
  fetches now do an index seek
  (`SEARCH ... USING COVERING INDEX idx_history_session_ts`) instead of a full
  scan, and the unscoped/global fetch does an ordered index scan
  (`SCAN ... USING COVERING INDEX idx_history_timestamp`) instead of
  scan-then-sort. `Mode::Stats`'s `LEAD()` window query still has to visit every
  row (window functions can't skip rows), but no longer needs a separate
  temp-B-tree sort pass first.
- The TUI re-fetched `labeled_rows` (every history row with a comment) from the
  database on every single keystroke, even though its SQL has no dependency on
  the typed query at all — query-based filtering happens in-memory afterward, in
  `build_merged_rows`. The data only actually changes when a comment is
  added/edited/deleted, and every action that does that already re-fetches it
  explicitly right after; the extra call inside `refresh()` was pure repeated
  waste, worse the more commented history entries exist.
- `smarthistory project report`'s per-command duration query computed its
  `LEAD()` window over every `mode = 'command'` row in the entire history table,
  regardless of how narrow the requested `--day`/date range was — the range
  filter was only applied after the window function ran. Now scoped to
  `[range_start, range_end + idle_threshold)`: the lower bound is exact (the
  window only ever looks forward in time, so earlier rows can never affect an
  in-range row's computed duration), and the upper bound is padded by the idle
  threshold so a command near the end of the range still sees its real next
  command if one exists within the idle window — a row whose real successor
  falls beyond the padding is, by construction, more than the idle threshold
  away either way, so the capped result comes out identical whether the exact
  gap is known or conservatively missing.
- Comment-expansion (`smarthistory expand`, the space-triggered zsh/bash widget)
  matched case-insensitively (SQLite's `COLLATE NOCASE`), so a short common
  lowercase word (e.g. `rust`) could unintentionally expand a comment stored
  with different casing (e.g. `RUST`). Matching is now case-sensitive (SQLite's
  default `BINARY` collation): `rust` stays a normal command-line word, only the
  exact-case `RUST` triggers expansion.
- The inline "Output Preview" pane hard-capped plain history rows (and any
  prefix mode not on a specific allow-list) at 4 lines of preview text,
  regardless of how tall the pane actually was — a second, render-time cap on
  top of each mode's own fetch-time bound (`SOURCE_CONTEXT_LINES`,
  `capturelines=`, etc.), which also made scrolling inside the preview
  effectively dead for those rows (the truncated line count made the scroll
  range compute to zero). Removed the cap: every prefix mode now renders as
  many lines as it already loaded, and the pane's own height (not a hardcoded
  constant) determines how much is actually visible.

## 2.0.0 - 2026-08-14

### Added

- New `smarthistory project files`: prints the files viewed/modified/created
  since the currently-open project session started — scoped to the live session
  rather than a whole calendar day like `project report`. Reads the open
  `project_sessions` row directly (`end_ts IS NULL`) instead of re-resolving the
  project from the cwd. Prints "no active project session" (exit 1) when nothing
  is open, including while paused.
- New `fileviewcommands` config key (default `less more bat tail head`):
  `smarthistory add` now automatically records a `viewed` file event for these
  commands' file argument — no editor hook needed for the common case of paging
  through a file from the shell (`tail -f app.log`). The first non-flag argument
  is taken as the file (`tail -f app.log` → `app.log`, flags before it are
  skipped); a flag that takes a separate value (`head -n 20 file.csv`) isn't
  understood and picks up the value instead — a known, accepted limitation for a
  handful of pager-style commands, not worth a real argument parser. Setting the
  config key replaces the default list entirely, same convention `ignorecapture`
  uses.
- New `smarthistory file viewed|modified|created <path>`: records a file
  view/edit/creation event, meant to be called from an editor hook (a Vim
  `autocmd`, an LSP client, a file-watcher script). Stored in a new
  `file_events` table, attributed to a project using the same
  marker-file/`project.<slug>.dir`/last-explicit-selection resolution
  directories already use, but resolved from the file's own directory rather
  than the caller's cwd (an editor process's cwd isn't necessarily the file's
  directory). `smarthistory project report` gains Files viewed/modified/created
  sections per project, deduplicated by path with an occurrence count.
- New `smarthistory project pause`: a toggle to manually stop project time
  tracking (e.g. for a lunch break or a meeting) and resume it later. The first
  call closes the open session (`end_reason = "paused"`) and suppresses all
  project resolution — directory, marker file, explicit selection — until
  resumed, so `cd`-ing into a directory-bound project's tree while paused
  doesn't quietly restart tracking. The second call restores the exact project
  that was active at the moment of pausing, not whatever the current directory
  resolves to.
- New `smarthistory project current`: prints the project the current directory
  resolves to (same priority `smarthistory add` uses), for scripting or
  shell-prompt embedding.
- **Time tracking**: attributes directories, commands, notes created, and
  websites visited to a project — a `type: project` note in `notes.database` —
  resolved by directory (`project.<slug>.dir`, longest-prefix match, or an
  in-repo `.smarthistory-project` marker file) or by explicit selection via the
  new `.` prefix mode. No daemon: sessions open/close lazily, piggybacked on the
  existing `smarthistory add` command-recording path — a directory change closes
  the prior session immediately, an idle gap (`project.idlethreshold`, default
  30 minutes) closes it backdated to the last real activity, and an explicit
  switch always closes it. New
  `smarthistory project report [--day ...] [--project <slug>] [--min-duration <secs>]`
  prints a per-project daily rollup (directories, commands with duration derived
  at query time and capped at the idle threshold, notes created during a tracked
  window, and websites). Websites — browser bookmarks/history plus JIRA
  REST-mode visits — resolve through a 3-tier priority (`jiralabel.<slug>.match`
  → `weburl.<slug>.match` → a time-based fallback against whichever project
  session was open) and cluster for display via
  `weburlgroup.<name>.match`/`.label`, independent of assignment.
  `smarthistory config check` cross-references
  `project.<slug>.dir`/`jiralabel.<slug>.match`/`weburl.<slug>.match` against
  `type: project` note slugs and warns on either side having no match. See
  [`docs/modes/project.md`](docs/modes/project.md) for the full reference.

## 1.5.0 - 2026-08-09

### Added

- New `Ctrl-z` (`CycleNavPrefix`) action: cycles directly between the three
  navigation prefix modes — `*` (panes), `#` (directories), `~` (zoxide) —
  without going through the full `PickPrefix` picker. Reads the actual
  configured prefix chars, so a remapped `prefix.*` still cycles correctly. From
  any other mode (plain history, another prefix, or an empty query), jumps
  straight to panes rather than no-op-ing; the typed body (if any) is preserved
  across the switch, same as `PickPrefix`.
- `session.<key>`/`host.<key>` (`~/.config/smarthistory/sessions`/`hosts`) no
  longer require a manually-numbered `<key>` (`session.1`, `session.2`, …) —
  error-prone to hand-edit, since inserting an entry meant renumbering
  everything after it, and two entries could silently collide on the same
  number. New entries written by the TUI (F5/F6, the `~` Zoxide save prompt) now
  get a `<key>` slugified from the display name instead (`session.monorepo`,
  `host.prod-db`), deduplicated with a `-2`/`-3`/… suffix on collision
  (`crate::util::slugify`/`unique_slug`). Display order is file declaration
  order either way — nothing to renumber. Fully backward compatible: `<key>` was
  always just an opaque join key to the parser, so existing numeric-keyed
  entries keep working unmodified, no migration needed.
- The `--glob-complete[-dir]`/`--pid-complete` pickers (`vi a*<TAB>`,
  `cd proj*<TAB>`, `kill sleep<TAB>`) now prefill the query with a trailing
  space (`a*`, `proj*`, `sleep`) instead of no space — ready to keep typing an
  extra narrowing word immediately, no need to press space first.
- `init.zsh` now exports `SMARTHISTORY_MODE` (`sess`/`dir`/`global`) and
  `SMARTHISTORY_MATCHMODE` (`prefix`/`substring`) as real environment variables,
  kept in sync on every `Ctrl-g`/`Ctrl-t` toggle
  (`_smarthistory_sync_prompt_env`) — lets an external prompt system
  (oh-my-posh, starship, …) show the current widget state itself, since those
  run as a separate subprocess per prompt render and can't see zsh-internal
  shell variables. See "Published environment variables" in
  docs/configuration.md for oh-my-posh/starship segment examples.
- New `dropdown.matchmode=prefix|substring` config key (default `prefix`,
  matching the historical hardcoded behavior): the live dropdown-completion
  widget's match mode against history. `Ctrl-t`
  (`_smarthistory_cycle_matchmode`) toggles between `prefix` (only commands
  STARTING WITH what's typed) and `substring` (matches anywhere in the command,
  the same broader match `Up`/`Down` and the TUI's own search already use) at
  runtime, same relationship `zsh.mode`/`Ctrl-g` has to the search-scope cycle.
  Each press confirms the new mode with a transient `zle -M` status message
  ("smarthistory match set to substring"/"smarthistory mode set to DIR" for
  `Ctrl-g` too), replacing the earlier RPROMPT-text approach entirely.

## 1.4.0 - 2026-08-09

### Added

- New `globcomplete.enabled` zsh feature (off by default): replaces
  fzf-tab-style completion for files, directories, and processes. Pressing `Tab`
  on a word containing shell-glob syntax (`* ? [`) — e.g. `vi a*<TAB>` or
  `vi foo/a*<TAB>` — launches `smarthistory tui --glob-complete <word>`, the TUI
  locked into a file-completion picker instead of running normal zsh completion;
  anything else still falls through unchanged. The word is prefilled/expanded
  (not replaced) as the filter, scoped to the directory before the last `/` when
  one is given, and matched recursively against basenames (fzf-style fuzzy find,
  not literal single-level glob semantics) via a new glob-to-regex translator
  (`crate::files::glob_to_regex`). Typing a space then more text inside the
  picker narrows further by plain substring against each file's path
  (`*.md jira` matches every markdown file whose path contains "jira", not just
  files literally named `jira*.md`). Inside the picker, mode-switching is locked
  (the query can never leave files mode, `F1`/`Ctrl-]` are disabled); `Ctrl-A`
  marks every visible row, and `Enter` returns every marked row's path —
  relative to the shell's cwd (matching how a real shell glob expansion reads),
  space-joined, shell-quoted — or just the current row if nothing is marked,
  spliced into the command line in place of the typed word (never runs the
  line). When the command being completed is `cd`, the SAME
  glob/root-scoping/narrowing rules open a directory picker instead
  (`smarthistory tui --glob-complete-dir <PATTERN>`) — only real directories on
  disk are shown, and there's no multi-select (`Ctrl-A` is a no-op, Enter always
  returns just the single highlighted directory) since cd-ing into more than one
  directory doesn't mean anything. Selecting a directory row shows its immediate
  contents (directories first, then files, hidden entries excluded) in the
  output preview pane. When the command being completed is `kill`, Tab opens the
  processes (`%`) mode picker instead — with or without glob syntax, since PIDs
  have no glob concept (`kill <TAB>` shows every process, `kill firefox<TAB>`
  narrows by name/cmdline/cwd/exe). Multi-select IS available here (`Ctrl-A`
  marks every visible row); `Enter` returns every marked (or just the selected)
  process's PID, space-joined, instead of opening `%` mode's normal
  signal-confirmation dialog. New `smarthistory tui --glob-complete <PATTERN>`,
  `--glob-complete-dir <PATTERN>`, `--pid-complete <PATTERN>`, and
  `--root <DIR>` CLI flags (the last also usable to override the base directory
  for plain `/` mode's walk; unused by `--pid-complete`, which has no filesystem
  walk to root).

### Fixed

- `/` (files) mode: glob syntax (`* ? [`) in the typed filter's first word now
  actually works in plain interactive use, not just inside the `--glob-complete`
  picker — `docs/modes/files.md` already documented `/*.toml` and `*<glob>` path
  segments as supported, but the walker only ever did literal AND-of-substring
  matching, so a query like `* tui` required a literal `*` character in the
  filename (never happens) and matched nothing, forever. The first word is now
  glob-matched (root-scoped, recursive, basename-only) exactly like the picker;
  every word after it still narrows further by substring, and a query with no
  glob-looking first word is completely unaffected.
- Preview-pane markdown renderer: an unclosed italic marker that was actually a
  literal underscore (e.g. a directory or file name like `alpha_sub`) was
  silently rewritten to an asterisk on render (`alpha_sub` → `alpha*sub`) — the
  fallback-to-plain-text path for an unclosed marker reconstructed the marker
  from a fixed per-_kind_ string (`MarkerKind::Italic` always spelled `"*"`)
  instead of the actual character that opened it, since `*` and `_` are both
  valid italic openers but only one was ever remembered. Found via the new
  glob-completion directory picker's content preview, but affects any preview
  text containing a bare underscore in any mode.

## 1.3.0 - 2026-08-08

### Added

- New `%` (processes) mode: lists every running OS process (macOS + Linux, all
  users), via the new `sysinfo` dependency. The typed body filters by substring
  against the process's name/cmdline, working directory, and executable path.
  `Enter` on a row does not stage/run the process name as a shell command — it
  opens a confirmation dialog to send it a signal, defaulting to SIGTERM with
  `Tab`/`Shift-Tab` cycling to SIGKILL/SIGHUP/ SIGINT before confirming with
  `y`; the dialog's message updates live as the signal is cycled. Sending a
  signal to a process you don't own fails with a status-line message rather than
  crashing, the same way `kill(1)` itself would. The details/preview pane shows
  the process's working directory, executable path, and (loaded lazily on first
  selection) its full environment (`NAME=value`, one per line); a process whose
  environment can't be read (permission denied, or it already exited) shows a
  graceful placeholder instead of erroring. No `#[cfg(target_os = ...)]` needed
  anywhere — `sysinfo` abstracts macOS vs. Linux for everything this mode needs;
  the only platform-observable difference is permission behavior on the
  environment read, which both platforms funnel into the same placeholder text.
- Live dropdown completion: each candidate row now shows a `✓`/`✗` exit-status
  marker (green/red, same palette as `dropdown.highlight`'s command-validity
  check) right after the selection marker, so a previously-failed command can be
  spotted without opening the TUI or re-running it. Backed by
  `smarthistory search`'s existing `exit_code` field (no CLI/backend changes
  needed) — the row-parsing regex and `marker_len` layout constant both grow to
  make room for it; a row whose exit code couldn't be parsed draws a blank
  marker instead of guessing.
- New curated theme: `luna` (from
  [luna.nvim](https://github.com/WTFox/luna.nvim)) — a low-saturation,
  near-black dark theme with a blue accent and warm orange secondary. Now 74
  built-in themes ship in total (15 upstream + 59 curated).
- README: noted that `cargo install --path .` needs `--locked` to avoid a fresh
  dependency re-resolution that can pick a broken transitive version (e.g.
  `zune-jpeg`, via `image`/`arboard`) instead of the tested `Cargo.lock`
  versions `cargo build`/`cargo test`/CI already use.
- The age column is now color-coded by recency — brightest for entries from the
  last minute, fading through green (minutes), the previous flat accent color
  (hours), dim (days), to dimmest (months or older) — a glanceable freshness
  gradient on top of the existing text, reading the bucket straight off the
  existing seconds/minutes/hours/days/months unit ladder rather than adding a
  second time calculation.
- The `[x]`/`[ ]` multi-select mark column now only appears in the modes where
  marking a row actually has an effect — plain history and `+` Output (real ids,
  `BulkDeleteMarked` works), `/` Files, `!` Todo, and `-` JIRA (each has a
  `SmartOpen` handler that acts on every marked row). Hidden everywhere else,
  where a mark would just be an inert checkbox nothing ever reads.
- `/` (files) mode: each row's displayed path (relative to the walked root) is
  now shortened for display — every directory component abbreviated to its first
  character, filename always shown in full — same convention `,` (ag) mode uses.
  Search/filtering still matches against the real, unabbreviated path; only the
  on-screen text changes.
- Help overlay (`C-a` by default): new "Row indicators" section explains what
  the `[x]`, `o`/`.`, `T`/`.`, and `✓`/`✗`/`~` row glyphs mean and which mode(s)
  each one appears in.
- List rows now hide three fixed-width indicator columns (exit-status
  `✓`/`✗`/`~`, output-capture `o`/`.`, and tmux-pane `T`/`.`) entirely in modes
  where they never carry any information, instead of always reserving their
  column width with a permanently-identical placeholder. The exit-status column
  now only appears in modes whose rows can carry a genuinely varying exit code —
  plain history, `+` Output, `=` LLM, `?` Question (all backed by the shared
  history table), and `-` JIRA (which repurposes it as a closed/open indicator)
  — hidden everywhere else, where it hardcoded `exit_code: 0` and so was always
  the same `✓`. The output-capture column now only appears in plain history
  mode; the tmux-pane column only appears in `#` Directories and `~` Zoxide mode
  (including no longer showing in `*` Panes mode itself, whose own rows already
  are the live panes).
- `,` (ag) mode: each row now shows the matched file's path first, shortened as
  compactly as possible (every directory component abbreviated to its first
  character, filename always shown in full — e.g. `~/w/p/src/main.rs` for
  `~/work/project/src/main.rs`), followed by the matched line content. New
  `util::shorten_path_dirs` helper backs it.
- New `smarthistory prune-directories [-f]` CLI command: checks every
  `session.<id>.dir` (in `sessions` and the main `config` file) against the
  filesystem and removes the whole entry — name, `.dir`, `.exec`,
  `.startup_command` — for any directory that no longer exists, after listing
  what will be removed and asking for confirmation (`-f`/`--force` skips it).
  Entries with no `.dir` set are left alone; `host.<id>` entries are untouched.
- `~` zoxide mode: selecting a directory not already saved as a `session.<id>`
  entry now asks "Save directory?" first. `Enter`/`y` writes a new
  `session.<id>` entry (name + `.dir` only, no `.exec`) before jumping there;
  `n`/Cancel skips the save. Either answer still completes the jump — the prompt
  never blocks it, and an already-saved directory skips the prompt entirely.
- `^` browser mode: `Ctrl-]` (`SmartOpen`) now converts the selected
  bookmark/history entry into a local markdown note
  (`note_search convert <url>`) and opens it in `$EDITOR`, instead of the
  default "open the URL" (still what plain `Enter` does). The target path is
  captured from `note_search`'s own output, since `convert` names the file
  itself.
- `*` panes mode: `Enter` on the `# Sessions` / `# Directories` / `# hosts`
  group header now collapses/expands it (`▾`/`▸` triangle) instead of trying to
  focus something. In-memory for the current launch only; an individual live
  workspace's own `##` sub-heading is unaffected and still stages its focus
  command as before.
- `*` panes mode: every pane's name now renders bold, always — not just panes
  that get the dominant `▶` running marker.
- `*` panes mode: live tmux/herdr workspaces now wrap under a common synthetic
  `# Sessions` heading, with each individual workspace rendered as a `##`
  sub-heading underneath (panes indented one level deeper) — matching the
  `Directories`/`hosts` sections' own `#`-headed look. Purely presentational:
  each workspace remains its own independently filterable/group-scopable group,
  unchanged.
- `,` (ag) mode: each row's timestamp is now the matched file's real
  modification time (was always `0`/Unix-epoch), and results sort
  newest-modified file first (was `ag`'s own arbitrary output order). Matches
  within the same file keep their line-number order.

### Fixed

- Line-editor live dropdown: `Enter` now commits AND runs a highlighted
  candidate in one press, same as before the Tab/Enter key-model rework —
  navigate with `Up`/`Down`, then `Enter` alone accepts it. Previously `Enter`
  only ever ran the raw typed text; committing a candidate required pressing
  `Tab` first, then `Enter` separately. Gated on the same "must be explicitly
  selected first" condition `Tab` already uses, so this doesn't reopen the
  single-candidate auto-complete bug that rework fixed — an unmodified `Enter`
  on a fresh, not-yet-navigated dropdown still just runs what you typed.
- TUI startup: the `sessiondirs=...` walk (recursively listing every
  subdirectory of each configured root) used to run unconditionally on every
  launch, even for sessions that never visit `#` (Directories) or `~` (Zoxide)
  mode. It's now lazy — deferred to the first actual entry into one of those
  modes, and cached for the rest of the session, same pattern already used for
  the tmux/herdr pane snapshot. `smarthistory check` is unaffected (it still
  walks eagerly up front, since it's a one-shot report with no interactive mode
  entry to defer to).
- Help overlay: the `SmartOpen` row's summary said `~` opens the selected file
  via the per-extension command — `~` is Zoxide; the Files-mode prefix is `/`.
  Text corrected.
- Line-editor live dropdown (`dropdown.enabled`): reworked the key model so
  history completion can never silently rewrite the command line to something
  you didn't select. `Up`/`Down` are now the only way to select a candidate;
  `Tab` copies the highlighted one into the command line (or falls through to
  normal zsh completion when nothing's highlighted — including when there's only
  a single matching candidate, which used to auto-complete on the very first
  `Tab` press); `Enter` always runs whatever's on the line and no longer
  substitutes a highlighted candidate on its own. `Shift-Tab` is no longer a
  selection key (reverts to zsh's default `reverse-menu-complete`) — `Up`/`Down`
  cover both directions.
- `*` (panes) mode, herdr backend: the background per-pane process-command
  lookup could respawn a full round of subprocess lookups (one per pane) on
  every ~100ms run-loop tick, forever, as soon as the previous round finished —
  instead of once per actual panes-list change. This made the view painfully
  sluggish on a slow/high-latency connection. Now spawned at most once per
  snapshot.
- `/` (files) mode: rows now carry the file's real modification time (was always
  `0`/Unix-epoch) and the list sorts newest-modified first (was
  directories-first then alphabetical). Matches what `docs/modes/files.md`
  already documented.

## 1.2.6 - 2026-08-05

### Added

- `*` panes mode: a pane actually running something (not just an idle shell
  prompt) now gets a dominant `▶` marker in bold + the highlight color, so busy
  panes stand out immediately in a long list.
- `create-note` dialog: `Ctrl-A` selects the whole active field (Title or
  Content). While selected, `Ctrl-C` yanks it to the clipboard instead of
  cancelling the dialog, and `Backspace` deletes the whole field instead of one
  character; any other key drops the selection.

## 1.2.5 - 2026-08-04

### Added

- New `~` prefix mode: zoxide directories. Lists every directory in the local
  `zoxide` database (`zoxide query -l`, highest frecency score first), filtered
  by the typed query. Selecting a row creates a new tmux session / herdr
  workspace rooted there — the same staging `#` Directories mode uses for an
  unmarked row, including the `T`-marked "jump to an already-active pane there"
  behavior. Requires the `zoxide` binary on `$PATH`; see `docs/modes/zoxide.md`.
- Release CI: added `ubuntu-22.04` (glibc 2.35) as a second Linux build target
  alongside `ubuntu-latest` (now tracking 24.04/glibc 2.39), so the released
  binary still runs on older distros whose glibc predates 2.39.

## 1.2.4 - 2026-08-03

### Added

- New `smarthistory create-note <title> <content>` [--edit]: create a note
  directly from the CLI, no TUI or interactive dialog needed. Builds the same
  level-3-heading body (title/content, extracted `[[link]]`s and `#tag`s) the
  interactive dialog stages on `Ctrl-S` and runs `note_search create-note`
  directly; `--edit` opens `$EDITOR` on the daily note right after saving.
  `build_note_body()` extracts the heading-building logic so the TUI dialog and
  this CLI path share one implementation (also fixed a latent bug where tags
  pulled from the content field lost their leading `#` when merged into the
  heading).
- `smarthistory create-note` now launches the same interactive dialog
  `Action::CreateNote` opens (equivalent to `smarthistory tui --create-note`),
  pre-filled from `--title`/`--content`, instead of writing the note headlessly.
  Also adds `Up`/`Down` arrow navigation inside the dialog's Content field (move
  a line at a time, preserving column) — `Left`/`Right` already worked but
  `Up`/`Down` were unhandled.

### Fixed

- The create-note dialog's `Esc`/`Ctrl-C` used to close it immediately, silently
  discarding whatever was typed. Now, if either field has text, a confirmation
  opens first: `Enter` (default) saves, `d`/`D` drops, the Cancel binding backs
  out to editing without losing anything, and `Ctrl-C` force-quits the whole TUI
  immediately (same panic-button semantics as the existing delete
  confirmations). An empty dialog still closes immediately.

## 1.2.3 - 2026-08-02

### Added

- New `smarthistory pane-exec`: reconnects a freshly opened pane/window (one not
  opened via smarthistory's own `*` panes picker) by looking up its current
  session name/workspace label against the matching `session.<id>`/`host.<id>`
  config entry — no separate registration step needed. A session match re-runs
  `.exec` directly; a host match re-runs just the `ssh` connection.
- New `smarthistory init bash`: bash/readline support, deliberately smaller in
  scope than zsh (history capture,
  `Ctrl-R`/`Up`/`Down`/comment-expansion/`Ctrl-S`/`Ctrl-G` widgets — no live
  dropdown box, since that's built entirely on zsh's
  POSTDISPLAY/region_highlight, which Readline has no equivalent of). The
  capture pipeline works down to bash 3.2 (macOS's stock default); the
  line-editor widgets need bash >= 4.0 for `READLINE_LINE`/`READLINE_POINT` via
  `bind -x`.

## 1.2.2 - 2026-08-02

### Added

- New `segments.minwords` config key (default `5`, `0` disables): drops any note
  segment (`:` and `"` mode) whose body has this many words or fewer, not
  counting its own header line — a heading with little or nothing under it is
  noise most of the time. Applies to both `run_segments_search` (`:` mode) and
  `run_similar_search` (`"` mode) via a shared `segment_body_word_count` helper.
- Dropdown shadow text: once a candidate is actually highlighted
  (`Tab`/`Shift-Tab`/`Up`/`Down` navigated to a specific row, not just the fresh
  unhighlighted box), its not-yet-typed remainder now previews inline right
  after the cursor, dimmed — the same visual convention zsh-autosuggestions
  uses. `Right`/`Ctrl-E`/`Enter` already committed exactly this text; always on
  whenever `dropdown.enabled=on`, no new config key needed since there's no new
  subprocess cost.

## 1.2.0 - 2026-08-01

### Added

- New `dropdown.highlight=on|off` config key (default off): syntax-color each
  dropdown candidate via `bat`. Off by default, mirroring
  `dropdown.enabled`/`commentexpand.enabled`'s config plumbing.
- New `commentexpand.enabled=on|off` config key (default off): the
  space-triggered comment-expansion zsh widget — typing a comment's text (set
  via `smarthistory add ... --comment ...`) at the start of the line, then a
  space, replaces it with the most recently used command carrying that comment,
  the same UX as zsh-abbr/fish abbreviations.
- Dropdown `Tab`: the first press on a fresh candidate set now extends the
  command line to the longest prefix common to every current candidate
  (readline-style "expand to unambiguous completion"), re-queries against that
  longer prefix, then jumps straight to "chosen" so the next `Tab` cycles
  normally instead of re-expanding a no-op.
- New `Ctrl-O` binding in the create-note dialog: saves then opens the note in
  `$EDITOR` (chains `note_search create-note` with `&& $EDITOR <path>`),
  alongside the existing `Ctrl-S` (save and exit only).
- Release CI: pushing a `v*` tag now builds native binaries on macOS (arm64 +
  x86_64) and Linux (x86_64), runs the test suite, strips and packages each as
  `smarthistory-<target-triple>.tar.gz` with a `.sha256` checksum, and uploads
  both as GitHub Release assets.

### Fixed

- Comment-expansion and dropdown widgets could reference each other's nested
  wrapper functions after re-sourcing `init.zsh`, causing "maximum nested
  function level reached" on the next keystroke. Replaced with a single
  dispatcher per widget backed by a dedup'd hook list, which re-sourcing only
  appends to. Also hooked `magic-space` (not just `self-insert`), since many
  setups — including stock oh-my-zsh — rebind the space key to it, which
  previously meant comment-expansion never fired at all.
- `dropdown.highlight`'s `bat` call was missing `--theme` entirely, falling back
  to `bat`'s own default theme instead of the light/dark choice the Rust side
  already makes everywhere else. Now computed from the resolved `tuicolor.bg`
  value at shell-init time (`smarthistory config get palette`), same ITU-R
  BT.601 brightness formula the Rust side uses.
- `smarthistory config get palette` always resolved colors as the Dark scheme
  regardless of what the user last had active in the TUI. Now reads the
  persisted `colorscheme=` line from the session file
  (`TuiSession::persisted_scheme()`), so with `theme.dark`/`theme.light` both
  configured, toggling the scheme in the TUI and opening a new shell changes the
  dropdown's colors to match.

## 1.1.0 - 2026-08-01

### Added

- New `^` prefix mode: browser bookmarks + history, merged from every configured
  (or auto-detected) Chrome / Firefox / Safari profile. Each row is tagged
  `bookmark` / `history` so typing that word narrows the list to one source;
  `Enter` opens the URL in the system browser. Configure via
  `browser.<id>.type=chrome|firefox|safari` + `browser.<id>.profile=<path>`; see
  `docs/modes/browser.md`.
- `session.<id>` and `host.<id>` entries can now live in their own dedicated
  `~/.config/smarthistory/hosts` and `~/.config/smarthistory/sessions` files
  instead of (or split across, alongside) the main config file. Both are read
  only by the TUI (`Config::load_tui`), not the plain CLI subcommands (`search`,
  `add`, `capture-*`, …), since session/host data is exclusively a `*`-mode
  (panes) concern. The in-TUI "add session" (`F5`) / "add host" (`F6`) dialogs
  now write new entries to these dedicated files, creating them if they don't
  exist yet.
- New `'` meta-prefix mode: type `'` then a partial mode name (e.g. `'jir`) and
  press Tab to jump straight into that mode by name instead of memorizing its
  single-character prefix. A unique match activates immediately (query becomes
  just the target prefix, e.g. `-`); an ambiguous match, or bare `'` + Tab,
  opens the same picker `F1` (`PickPrefix`) uses, pre-filtered to the matching
  names. Configurable via `prefix.meta=<char>` (default `'`). Also fixes a
  pre-existing bug where `apply_prefix` (the `F1` picker's commit path) didn't
  recognize the paperless (`<`) or browser (`^`) prefixes as strippable when
  switching modes.
- `CreateNote` (the Title + Content dialog) now pre-fills from the row that was
  selected when the action fired: a question row splits into Title (the
  question) + Content (the LLM's answer); a note row inserts a `[[wiki-link]]`;
  a JIRA row inserts a markdown link to the issue's browse URL (bare key if JIRA
  isn't configured); every other row (plain history, or any other mode) wraps
  the command text in a fenced ` ```bash ` block.

### Changed

- Extracted the large `select_for_run_impl` staging method from `src/tui.rs`
  into a new `src/tui/actions.rs` module, shrinking `tui.rs` by ~2,500 lines.
- Moved `parse_bool` into `src/util.rs` and removed the duplicate copy in
  `src/tui.rs`, so the CLI and TUI session parser share one implementation.
- The symbols (`$`) prefix now supports an `@lang` token, mirroring the `ag`
  (`,`) prefix. `$MyStruct @rust` filters the result set to symbols defined in
  `.rs` files and pipes the per-row source-context preview through
  `bat --language <lang>` so the output preview pane shows syntax-highlighted
  code. The shared `parse_query_tokens` helper in the new `src/highlight.rs`
  module backs both modes (and any future content view that wants the same
  classification).
- `DeleteWordBackward` now ships with two default bindings: the readline-style
  `Ctrl-W` **and** the macOS / GUI-editor-style `Alt-Backspace`. Both fire the
  same action, so users coming from either muscle memory get the expected
  behaviour without remapping. The action's `Action::default_keys()` API exposes
  the full list so the command palette, help overlay, and config printer can
  render both specs; either can be removed via `key.delete-word-backward=...` in
  the config file.
- The panes (`*`) prefix is now a properly-typed tree: every pane row carries a
  `[<label>]` chip showing the session / workspace it belongs to, and the filter
  is **group-aware**. Typing a token that matches a workspace label keeps the
  whole workspace (header + every child pane); typing a token that matches a
  pane's command / cwd keeps that pane and its parent workspace header. The new
  `HistoryRow::workspace_label` field carries the label from
  `fetch_session_panes_impl` to the renderer.
- New TUI action `Action::DownloadJiraIssue` (default key `Ctrl-M-s`) downloads
  the selected JIRA issue as a local markdown note by staging
  `note_search jira-issue <KEY>`. The action is mode-gated to the JIRA search
  mode (`-...`); outside of JIRA mode it's a no-op with a status message so the
  user understands why their key did nothing. The bare command line is staged
  (no path, no flags) so `note_search` writes the markdown into the `notes.dir`
  configured in the same config file.
- The status bar (the footer line at the bottom of the TUI) no longer surfaces
  the two delete actions in its key-binding hints. The `del` and `del all` chips
  have been replaced with a `palette` chip showing the current `CommandAction`
  binding (default `:`). The delete actions are still discoverable via the help
  overlay (`Ctrl-H`) and the command palette itself, which lists every action
  with its current binding.
- The JIRA search-as-you-type now has two additional trigger paths alongside the
  existing 400ms fast debounce:
  1. **Space trigger** — typing a space inside the JIRA query body fires the
     search immediately, bypassing the debounce. This matches IDE autocomplete
     conventions (a space commits the current token to a search).
  2. **3-second idle safety- net timer** — a new `jira_idle_started` field fires
     the search after 3 seconds of no keystroke activity, independent of the
     400ms debounce. The user reported that the query "sometimes isn't
     executed"; the idle timer guarantees the search runs within 3 seconds of
     the last keystroke regardless of whether the fast debounce ever elapses
     (e.g. the user keeps typing slowly, or the run loop is temporarily blocked
     on background work). The two timers are armed in lock-step by `jira_touch`;
     either can fire the search when its respective window elapses.
- The TUI's default key bindings now mirror the project config file
  (`~/.config/smarthistory/config`). Actions that the user has explicitly
  rebound in the config (e.g. `C-a` for `open-help`, `C-q` for `command-action`,
  `C-v` for `edit-file-reference`, `C-o` for `show-output`, `C-s` for
  `cycle-directory-source`, `F5` / `F6` / `F10` for the panes actions, `C-c` +
  `Esc` for `cancel`) now ship with those bindings as the default so a fresh
  checkout behaves the same as a configured install. Actions that the user has
  explicitly unbound (`toggle-duplicate-filter` and `delete-matching`) ship
  unbound by default (the `none` sentinel is now a valid default-key value; the
  help overlay and command palette render those actions as `(unbound)`). The
  `Cancel` action is the second action to ship with two default bindings
  (alongside `DeleteWordBackward`): `C-c` and `Esc` — both fire the same action
  so users from the bash / readline tradition (`C-c`) and the GUI-editor
  tradition (`Esc`) both get the expected behaviour without remapping.
- The JIRA search mode now supports **tab-completion of JQL field names**.
  Inside `-` mode, pressing `Tab` expands the field-name prefix immediately
  before the cursor:
  - `proj<TAB>` → `project=` (single match; cursor lands right after the `=`)
  - `lab<TAB>` → `label` (multiple matches — `label` and `labels`; extends to
    the longest common prefix with no `=`, then a second Tab on `labels<TAB>` →
    `labels=`)
  - `xyz<TAB>` → no-op + status message (no match; query unchanged) The
    completion list is the standard JQL system field set (`assignee`,
    `reporter`, `status`, `priority`, `labels`, `summary`, …) plus a few common
    custom-field conventions (`sprint`, `epic`, `parent`, `storyPoints`,
    `rank`). Outside of JIRA mode `Tab` is a no-op, so the key doesn't interfere
    with any other mode. The action is the new `Action::JiraFieldComplete`
    (default key `Tab`); the core completion logic lives in
    `crate::jira::jira_field_complete` / `jira_field_complete_with_value`, both
    unit-tested.
- **JIRA `@` alias tab-completion** — the same `Tab` key also expands `@`
  aliases and user- defined fragments inside `-` mode:
  - `@mo<TAB>` → `@month` (built-in alias with trailing space)
  - `@sp<TAB>` → `@sprint` (user- defined fragment from
    `jira.search.sprint=...`)
  - `@me<TAB>` → `@me` (exact match)
  - `@xyz<TAB>` → no-op + status message (no match) The alias list is the four
    built-ins (`me`, `today`, `week`, `month`) plus every `jira.search.<name>`
    entry from the config file. The same LCP logic as field completion applies
    to ambiguous prefixes. The completion code detects the `@` character
    immediately before the cursor and routes to `jira_alias_complete` /
    `jira_alias_complete_with_space` (both unit-tested).
- The search now fires immediately on every text-mutating action in every mode
  except JIRA. The user reported that the JIRA search "sometimes isn't executed"
  (which we fixed with the 400ms debounce / 3s idle safety-net / space trigger)
  and the corresponding complaint for the in-process search modes is "the list
  lags my typing". The new `App::trigger_text_change_search` helper is called
  from `push_char`, `backspace`, `delete_word_backward`, `clear_query`, and the
  JIRA tab-completion path. Behaviour by mode:
  - **Synchronous modes** (SESS, DIR, GLOBAL, STATS, panes `*`, directories `#`,
    symbols `$`, todos `!`, notes `@`, tags `$`, ag `,`, files `~`): the helper
    calls `self.refresh()` directly, so the row set is re-fetched on the same
    frame as the keystroke. The SQL fetch is a constant-time operation, so
    there's no frame-budget concern.
  - **LLM (`=`)**: the helper bypasses the 1s LLM debounce by temporarily
    setting `llm_debounce_started` to a past value and calling
    `llm_maybe_autocall()`. The user has typed a description; they want a
    preview now, not after 1s of typing latency. (The `llm_in_flight`
    short-circuit still prevents duplicate concurrent LLM calls.)
  - **JIRA (`-`)**: the helper is a no-op for JIRA mode. The JIRA- specific
    debounce/idle /space-trigger paths remain in effect; mixing in a per-
    keystroke fire would defeat the debounce and re-introduce the JIRA-server
    spam the debounce was designed to prevent.
- **Empty queries** (just-cleared box): the helper short- circuits before
  reaching the fetch path, so we don't waste time re-running the same all- rows
  query the user just had on screen.
- Replaced `CyclePrefix` with `PickPrefix` (`F1`). Instead of cycling blindly
  through prefixes, the action now opens a **prefix picker** overlay — a centred
  list of every configured mode (History, Output, LLM, Question, Notes, Todos,
  Directories, Panes, JIRA, Files, Tags, ag). The list pre-selects the entry
  that matches the current query's leading char (or "History" for a plain text
  query), so pressing `Enter` with no movement is a no-op. `Up` / `Down` (or
  `Ctrl-N` / `Ctrl-P`) navigate the list; `Enter` applies the selected prefix
  (body preserved); `Esc` / the user's `Cancel` binding dismisses the picker
  without changing the query. The new `PrefixPicker` / `PrefixOption` structs
  and `handle_prefix_picker_key` / `draw_prefix_picker` functions are modelled
  on the command palette and theme picker so muscle memory transfers across all
  overlays. 15 new unit tests cover `apply_prefix`, `PrefixPicker::new`, and
  picker key handling.
- The notes (`@`) and todos (`!`) prefixes now support **tag and link search**
  in addition to plain text. The query parser recognizes three token shapes:
  - `#TAG` → passed through to the `note_search` query parser as a tag filter.
    The parser already supports `#tagname` syntax, so no conversion is needed.
  - `@LINK` → converted to `[[LINK]]` (the `note_search` wiki-link syntax) for
    link search. The link name preserves the user's original casing (link
    targets are case-sensitive in Obsidian).
  - `TEXT` → passed through as a plain text term (AND-matched against the
    note/todo body). All three are AND-joined: `#TAG1 #TAG2 @LINK TEXT` finds
    notes that are tagged `TAG1` and `TAG2`, have a link to `LINK`, and contain
    `TEXT` in their body. The date aliases (`@today`, `@week`, `@month`,
    `@year`) are still extracted as a filter and applied post-query. The `@`
    prefix for link search replaces the old behavior where `@foo` was stripped
    to plain text — that stripping was a workaround for the `note_search`
    link-tokenizer, but it prevented users from actually searching by link.
    Users who want to search for the literal word `@foo` in note text can now do
    so (the token is no longer silently rewritten). The change is implemented in
    `parse_notes_query` in `src/tui.rs`; two new unit tests cover the tag and
    link tokenization, and the existing `fetch_todos_at_prefix_matches_text`
    test was updated to use plain text (without `@`) since `@` now means link
    search.
- The notes (`@`) and todos (`!`) prefixes now support **tab-completion of tags
  and links** sourced from the `note_search` database. Pressing `Tab` after
  `#feat` expands to `#feature` (unique tag match, trailing space); `@Neo`
  expands to `@NeovimNote` (unique link match). Ambiguous prefixes extend to the
  longest common prefix so the user can keep typing to disambiguate. The
  completion list is queried via
  `note_search::commands::metadata::get_unique_values`, which reads the union of
  tags and links from every indexed note. The `Action::JiraFieldComplete` action
  (bound to `Tab` by default) now routes to `notes_tab_complete_at_cursor` when
  the query is in notes or todos mode — the same `Tab` key serves JQL field
  completion in JIRA mode and tag / link completion in notes / todos mode. Two
  helper functions in `src/jira.rs` (`notes_tag_complete` /
  `notes_link_complete`) provide the pure completion logic, unit-tested with
  in-memory `note_search` databases. Seven TUI-level tests cover the end-to-end
  behaviour (unique match, LCP, no-match, todos mode, no-op outside
  notes/todos).
- Link expansion now wraps the link target in `[[...]]` syntax (the Obsidian
  wiki-link form) instead of the `@` shorthand, and strips the `.md` extension
  from the target. The `[[...]]` syntax is required because the `@` tokenizer in
  `note_search` only accepts alphanumeric / underscore / slash / hyphen / period
  characters and cannot represent link names with spaces. `@Neo<TAB>` now
  expands to `[[NeovimNote]]` (the `@` is consumed as the notes-mode prefix and
  the `@Neo` word is replaced with the full `[[...]]` form); `@my<TAB>` expands
  to `[[my note]]` for link names that contain spaces — the `[[...]]` brackets
  serve as the delimiter so no additional quoting is needed. The `.md` suffix is
  stripped from every link before matching (matching Obsidian's bare-name
  reference convention); non-`.md` extensions are preserved since those are
  actual reference targets (e.g. `.org` notes). `notes_link_complete` in
  `src/jira.rs` returns the full `[[...]]` expansion; the TUI uses the result
  directly without re-wrapping.
- New TUI actions `Action::MoveCursorLeft` (default key `Left`) and
  `Action::MoveCursorRight` (default key `Right`) move the cursor one character
  at a time inside the search query. The query string is unchanged; only the
  cursor position moves. The cursor saturates at position 0 (Left) and at the
  end of the query (Right), and is measured in UTF-8 characters so multi-byte
  characters are stepped over as single units. The new actions work in every
  mode (LLM, JIRA, notes, todos, or plain text search) since the cursor lives on
  `self.query` in all of them. To make room for the new default bindings,
  `EditStart` and `EditEnd` ship unbound by default (the `"none"` sentinel) —
  users who want the old "stage row for editing at cursor start/end" behaviour
  can rebind via `key.edit-start=...` / `key.edit-end=...` in their config. Five
  new unit tests cover the cursor-movement helpers (one-step, saturation at
  boundaries, multi-byte handling).

### Fixed

- Resolved `cargo fmt` drift in `src/ag.rs` and `src/files.rs`.
- Fixed `clippy::items_after_test_module` warning in `src/ag.rs`.

### Security

- Harden shell command staging throughout the TUI by consistently using POSIX
  single-quote escaping (`util::shell_quote`) for user-provided paths, note
  text, `.command` script arguments, and multiplexer labels/session names.

### Repository hygiene

- Expanded `.gitignore` to cover `.codegraph/`, `.pi-loop.json.lock`, generated
  `TAGS`, and local scratch files.
