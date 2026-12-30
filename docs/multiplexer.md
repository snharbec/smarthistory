# Multiplexer support (tmux + herdr + Rex)

The TUI's directory-switching (`#` mode), pane-switching (`*` mode), and
host-bootstrapping flows all need to talk to a terminal multiplexer: to discover
which directories are currently active, to focus an existing pane or workspace,
and to create a new one rooted at a given directory. The integration is
abstracted behind a `MultiplexerBackend` trait with **three implementations** —
[tmux](https://github.com/tmux/tmux) (default, always available),
[herdr](https://herdr.dev) (opt-in via the `herdr` Cargo feature, enabled by
default) and the Rex terminal (always available; see [Rex](#rex)).

This page documents:

- [Supported backends](#supported-backends)
- [Picking a backend](#picking-a-backend)
- [Building with herdr support](#building-with-herdr-support)
- [How the integration works](#how-the-integration-works)
- [Rex](#rex)
- [What flows use the backend](#what-flows-use-the-backend)
- [Output capture](#output-capture)
- [Setup guides](#setup-guides)
- [Troubleshooting](#troubleshooting)

## Supported backends

| Backend                              | Default                  | Pane id shape                              | Workspace id                     | Binary required   |
| ------------------------------------ | ------------------------ | ------------------------------------------ | -------------------------------- | ----------------- |
| [tmux](https://github.com/tmux/tmux) | yes                      | `%N` (globally unique on the local server) | session name                     | `tmux` on `PATH`  |
| [herdr](https://herdr.dev)           | opt-in (default feature) | `w1:p1` (workspace-scoped)                 | positional integer (`1`, `2`, …) | `herdr` on `PATH` |
| Rex                                  | opt-in                   | `block:<uuid>` (a Rex block)               | `session:<uuid>`                 | `rex` on `PATH`   |

Both backends produce the same data model (an "active context" = a pane with a
`cwd`); the differences are in id conventions and in which CLI commands do the
focus / create / send-text work.

## Picking a backend

The active backend is selected via a single config key:

```ini
# ~/.config/smarthistory/config
multiplexer=herdr   # default: tmux; also: rex
```

The same key is also accepted from the `SMARTHISTORY_MULTIPLEXER` environment
variable, which wins over the config file (matching the `NOTE_SEARCH_*` /
`JIRA_*` precedence pattern). Unrecognised values are dropped with a stderr
warning; the default (`tmux`) is preserved so a typo can't silently disable
directory switching:

```
$ SMARTHISTORY_MULTIPLEXER=foo smarthistory tui
smarthistory: ignoring invalid SMARTHISTORY_MULTIPLEXER="foo" (expected `tmux`, `herdr` or `rex`)
```

A successful `smarthistory config check` prints the active backend in the
_Effective values_ section:

```
  multiplexer = tmux
```

## Building with herdr support

The `herdr` Cargo feature is **enabled by default** so a fresh
`cargo build --release` (or `cargo install`) produces a binary that can target
either backend without extra flags. The feature exists for users who want a
smaller tmux-only binary:

```bash
# Default build (herdr + tmux, both backends)
cargo build --release

# Smaller tmux-only build
cargo build --release --no-default-features
```

If a user has `multiplexer=herdr` in their config but the binary was built with
`--no-default-features`, the parser accepts the value (so the config doesn't
silently fail to load) but every directory / pane action that needs the backend
surfaces a clear "build with default features" status message instead of staging
a broken command. The `multiplexer=herdr` config key is accepted in both builds
(so a hand-edited config doesn't suddenly break a no-herdr binary); the runtime
just degrades to a status message instead of a tmux-style command.

## How the integration works

The TUI's `MultiplexerBackend` trait (in
[`src/multiplexer.rs`](../src/multiplexer.rs)) has five methods, and both
backends implement them the same way:

| Method                           | tmux backend                                                             | herdr backend                                                        |
| -------------------------------- | ------------------------------------------------------------------------ | -------------------------------------------------------------------- |
| `snapshot()`                     | `tmux list-windows -a -F` (active panes only)                            | `herdr workspace list`                                               |
| `snapshot_current_panes()`       | `tmux list-panes -s -F` (current session, current pane excluded)         | `herdr pane list` (all panes; current-pane exclusion is best-effort) |
| `focus_command(id)`              | `tmux select-pane -t <id> && tmux switch-client -t <id>`                 | `herdr workspace focus <id>`                                         |
| `create_command(dir, label)`     | `tmux new-session -d -s <label> -c <dir>; tmux switch-client -t <label>` | `herdr workspace create --cwd <dir> --label <label> --focus`         |
| `send_in_pane_command(id, body)` | `tmux send-keys -t <id> <body> Enter`                                    | `herdr pane send-text <id> <body>`                                   |

Both backends are silent on failure: `tmux` / `herdr` missing from `PATH`, no
server running, or a subprocess hanging past `TMUX_PANE_PROBE_TIMEOUT_MS`
(default 1000 ms) all leave the snapshot empty and the marker invisible. The TUI
never blocks on the multiplexer for more than that.

## Rex

Set `multiplexer=rex` to drive the Rex terminal through its `rex` CLI. Rex's
model maps one to one: a Rex **session** is a tmux session, a **window** is a
tab, a **block** is a pane. The backend lives in
[`src/multiplexer/rex.rs`](../src/multiplexer/rex.rs).

| Method                           | Rex backend                                                                        |
| -------------------------------- | ---------------------------------------------------------------------------------- |
| `snapshot()` / panes             | one `rex do -e <lua>` call: every session → window → terminal block, with its `process` (cwd + foreground program) |
| `focus_pane(id)`                 | `smarthistory rex focus-pane <block>`                                              |
| `focus_session(id)`              | `smarthistory rex focus-session <session>`                                         |
| `create_command(dir, label)`     | `smarthistory rex new <label> <dir>`                                               |
| `send_in_pane_command(id, body)` | `rex send -b <block> <body> && rex send-key -b <block> enter`                      |
| `read_pane(id, n)`               | `rex capture -b <block> --trim`, last `n` lines                                    |

Switching what the Rex app shows is a client action (`session.select`) that
needs real session and window ids, so the staged commands go through small
`smarthistory rex ...` helpers that resolve them first: `focus-pane` focuses the
block inside its session and then shows that session and window (`--session`
saves searching for the block);
`focus-session` accepts an id or a label; `new` runs `rex new --json` and shows
the created session.

Your own pane (`$REX_BLOCK`, which Rex sets in every terminal) is left out of the
`*` view. The snapshot times out after `REX_PROBE_TIMEOUT_MS` (default 2000 ms).

Not supported yet: output capture from Rex panes (commands are still recorded,
without output).

### Remote hosts

Set `rex.hosts=all` (or a comma-separated list of `rex hosts` labels) and the
`*` view also lists the sessions on your other Rex hosts. The snapshot script
runs once per host through `rex -S HOST`.

Over ssh one such call can take seconds, so the shell server's
[monitor](shell-server.md#background-multiplexer-monitor) asks the hosts in the
background: one thread per host, every 3 s, waiting up to
`REX_REMOTE_TIMEOUT_MS` (default 10000) for an answer. A host that doesn't
answer is asked again after a pause that doubles up to 60 s. Its last good
snapshot stays in the list for 60 s. Every snapshot the monitor writes contains
the latest remote rows. The picker shows those immediately, then asks any
configured hosts missing from that snapshot in parallel. Without a monitor
it asks all configured hosts. Each host gets `REX_REMOTE_TIMEOUT_MS` to
answer and appears as soon as it does, without moving the selection.

Each `rex -S` call over ssh opens a new connection unless ssh reuses one. With
`ControlMaster auto`, `ControlPath ~/.ssh/cm-%C` and `ControlPersist 10m` for
the host in `~/.ssh/config`, a call takes about a tenth of a second instead of
one to two.

- The probes run without `$REX_BLOCK` / `$REX_SESSION`. A shell server keeps
  the values of the terminal it was started from, and after that terminal is
  closed `rex` would refuse every call ("block target default is ambiguous").
- Labels that name one machine (`lphar` and `har@lphar`, same endpoint) are
  asked once, under the shortest label. A host that is this machine (by
  hostname) is skipped.
- Remote ids carry the host label in front: `lphar/block:…`,
  `lphar/session:…`. The staged commands pass them on as they are, and
  `smarthistory rex focus-pane` / `focus-session` and the `rex send` /
  `rex capture` calls add `-S lphar` themselves.
- Showing a remote session is a client action on that host. Your Rex app has a
  separate client there, so the helper finds it by the app's label (the label
  of the client that owns `$REX_BLOCK`).
- Opening the connection is the slow part of a remote switch, so the helper sends
  one script that focuses the block, finds the app and shows the session. The app
  refuses to switch while you are typing, and the `Enter` that picked the row
  counts, so the script retries for about four seconds, over the same connection.
- Running sessions show `[local]` or `[host]` before their name. Search for
  the host, the session label, or `host:label`.
- Only the panes view goes remote. Directory markers and reusing a session for a
  source directory still use this machine's sessions, since remote paths
  aren't local paths. Commands typed on a remote host are recorded only by a
  smarthistory installed there, in that host's own database.

## What flows use the backend

### `#` mode (directories) — see [`docs/modes/directories.md`](modes/directories.md)

The `#` view lists every directory the shell has ever been in, merged from three
sources (history `cwd`s, `sessiondirs=...` config entries, and active
multiplexer panes). The `T` marker on a row means at least one multiplexer pane
is currently rooted there. When the user picks a row:

- **`T`-marked** → the staged command focuses the existing pane (or its
  workspace, on herdr): `tmux select-pane -t %N && tmux switch-client -t %N` /
  `herdr workspace focus <ws>`.
- **unmarked** → the staged command creates a new session / workspace rooted
  there: `tmux new-session -d -s <label> -c <dir>` /
  `herdr workspace create --cwd <dir> --label <label> --focus`.

### `*` mode (panes) — see [`docs/modes/panes.md`](modes/panes.md)

The `*` view lists one row per running session / workspace, followed by
destinations labeled **Switch** or **Create**. Press `F7` or search to
see individual panes under their sessions. Selecting:

- a **pane** row stages the per-pane focus command:
  `tmux select-pane -t <id> && tmux switch-client -t <id>` /
  `smarthistory herdr focus-pane <id>`. The herdr side goes through
  smarthistory's own helper because it wraps the socket API's `pane.focus`
  method — herdr 0.9.x has no CLI that can target a specific pane id
  (`herdr pane focus` is directional and requires `--direction`,
  `herdr tab focus` is tab-scoped, `herdr agent focus` takes only agent rows).
- a **workspace** header row stages the workspace focus command:
  `tmux switch-client -t <session>` / `herdr workspace focus <ws>`.

### `# hosts` block (inside `*` mode)

A `# hosts` block at the bottom of the panes view. Each `host.<key>` from
`~/.config/smarthistory/hosts` (or the main config file — see
[`docs/configuration.md#hostkey`](configuration.md#hostkey)) becomes a row —
`~/.ssh/config` is never read, hosts here are entirely self-defined; selecting
a row either focuses an existing workspace already running that host's `ssh`
connection, or creates a new workspace and bootstraps the `ssh` body into its
first pane.

- **tmux**: matches a pane whose `#{pane_current_command}` starts with `ssh` and
  contains the host's `user@host`. If found, focuses that pane. Otherwise stages
  `tmux new-session -d -s <display-name>; tmux switch-client -t <display-name>; tmux send-keys <ssh-argv> Enter`.
- **herdr**: matches a workspace whose `label` equals the host's display name.
  If found, focuses that workspace. Otherwise stages
  `herdr workspace create --label <display-name>` and `herdr pane send-text` to
  send the `ssh` body into the new workspace's first pane.

### `.command` file bootstrap

The `session.<key>.exec` config key (or a per-host equivalent) is the command to
bootstrap a project after focus / create. The TUI runs it via
`send_in_pane_command`:

- **tmux**: `tmux send-keys -t <id> <body> Enter` — types the body into the
  existing pane of the new session.
- **herdr**: `herdr pane send-text <id> <body>` — same effect via herdr's pane
  API.

tmux runs the script _inside_ the new session's first command position, so the
user lands in a fully-set-up project. herdr's `workspace create` doesn't accept
a startup command yet, so the bootstrap is best-effort: the bare create command
is staged and the user can re-select the row to retry the bootstrap once the
workspace is up.

## Switching back: `smarthistory last-session`

`smarthistory last-session` switches to the previously active tmux session,
herdr workspace or Rex session. Run it twice to toggle between two, like `cd -`.
`--print` only prints the name.

- **tmux**: runs `tmux switch-client -l`. tmux tracks the last session per
  client itself, so every switch counts, however it was made.
- **herdr**: herdr has no "previous workspace" command. The shell server's
  [background monitor](shell-server.md#background-multiplexer-monitor) records
  every workspace focus change from herdr's event stream. `last-session`
  focuses the most recent workspace that still exists, skipping closed ones.
  Without the monitor (`shellserver.enabled=off` or `shellserver.monitor=off`)
  it only knows the switches it made itself.
- **Rex**: the Rex server keeps a focus history itself. `last-session` asks it
  (`focus_history.reverse`) for the last place focus was in another session than
  the one holding `$REX_BLOCK`, then shows that session and window in the app.
  Nothing needs recording. `--print` can't peek at the history: it still moves
  that session's own focus to its last pane, but the app keeps showing the
  current session.

  That history is per principal, so every `rex` command smarthistory runs
  shares it with the app — including the `*` view's snapshot. The server adds an
  entry for the session a *read* lands in (`session.view`,
  `session.list_blocks`, `session.describe_block`, `rex block inspect`) when it
  arrives in a session other than the one recorded last. A poll of every
  session therefore ends with the last one in `session.list` order as the newest
  entry, and `last-session` jumps there. The snapshot must only use reads that
  record nothing: `session.list`, `session.attach` (its reply carries the view)
  and `block.method`. Keep that in mind before adding a call to the snapshot
  script.

It acts on the multiplexer the shell runs inside (`$HERDR_PANE_ID` /
`$HERDR_SOCKET_PATH`, then `$TMUX`, then `$REX_BLOCK`), else on the configured
`multiplexer=`.
Bind it to a key:

```bash
# ~/.tmux.conf
bind-key L run-shell "smarthistory last-session"
```

For herdr, bind a key in its config to run `smarthistory last-session`.

To go back to the previous git worktree of the same repository instead, use
[`smarthistory last-worktree`](modes/worktree.md#switching-without-the-tui).

## Output capture

Output capture is the second half of the "multiplexer support" story. The `+`
(output) mode and the `Ctrl-O` (Show output) overlay both read from the
`history_output` SQLite table; the precmd hook in `init.zsh` is what populates
it. The capture pipeline works for both multiplexers:

- **tmux**: reads the continuous `pipe-pane` log file
  (`~/.cache/tmux-history/output-<pane>.log`). The hooks in `~/.tmux.conf` write
  one log per pane (see [Setup guides](#setup-guides) below); the precmd hook
  reads the most recent N lines on every command exit.
- **herdr**: reads the pane's scrollback buffer via
  `herdr pane read <pane_id> --source recent-unwrapped`. If the command line has
  scrolled off the top (common for high-output commands like `ps -ef`), the
  entire remaining buffer is captured as the best available approximation.

The `capturelines` config key controls the default number of lines captured
(default 20). Per-command overrides: `capturelines.ps=ALL` captures every line
of `ps` output; `capturelines.less=none` disables capture for `less` (which
would otherwise be enormous).

The two are independent: a user who picks `multiplexer=herdr` keeps tmux (or
just nothing) for per-pane output capture. The `+` mode keeps working because it
reads from the SQLite table populated by whichever precmd hook ran, not from the
live multiplexer.

### Exact boundaries via OSC 133

Both capture paths above locate a command's output by scanning the pane's
scrollback text. When `shellintegration.osc133` is on (the default — see
[`docs/configuration.md`](configuration.md#shellintegrationosc133)), `init.zsh`
emits standard [OSC 133](https://gitlab.freedesktop.org/Per_Bothner/specifications/blob/master/proposals/semantic-prompts.md)
shell-integration markers around every command, and both `capture-tmux` and
`capture-herdr` use them as an **exact** boundary instead of guessing from the
command text and prompt shape — this applies identically to both multiplexers,
since the markers are emitted by the shell, not the multiplexer. When markers
aren't present (an older session that hasn't re-sourced `init.zsh`, a non-zsh
shell, or the toggle off), capture falls back to the previous text-heuristic
behavior unchanged.

## Setup guides

### tmux hooks (for output capture)

The output-capture feature inside tmux requires hooks in your `~/.tmux.conf` so
each pane's output is tee'd to a per-pane log file. The recommended setup (see
the tmux section of [`README.md`](../README.md) and the auto-generated
`~/.local/bin/log_tmux_pane.sh`):

```sh
# ~/.tmux.conf
set-hook -g after-split-window  'run-shell "~/.local/bin/log_tmux_pane.sh #{pane_id}"'
set-hook -g after-new-window    'run-shell "~/.local/bin/log_tmux_pane.sh #{pane_id}"'
set-hook -g session-created     'run-shell "~/.local/bin/log_tmux_pane.sh #{pane_id}"'
set-hook -g after-kill-pane     'run-shell "~/.local/bin/stop_tmux_pane.sh #{pane_id}"'
```

The `log_tmux_pane.sh` script:

```sh
#!/usr/bin/env bash
PANE=$1
LOG=~/.cache/tmux-history/output-%$PANE.log
touch "$LOG"
tmux pipe-pane -t $PANE "cat >> $LOG"
```

The `stop_tmux_pane.sh` script removes the log file when the pane is killed (so
the directory doesn't grow forever).

The log directory is configurable via `tmuxpaneoutputdir=~/path` (default
`~/.cache/tmux-history`).

### herdr

[herdr](https://herdr.dev) is a workspace manager for AI-agent / polyglot
workflows. Install the CLI:

```sh
# macOS
brew install herdr/tap/herdr

# Linux / via cargo
cargo install herdr-cli
```

Start a server (the `herdr` daemon) and you're ready to go — no hook
configuration needed. The `herdr workspace list`, `herdr pane list`,
`herdr workspace focus`, `herdr pane send-text`, and `herdr pane read` commands
used by the TUI are all stable CLI surface.

## Troubleshooting

### The `T` marker is missing in `#` mode

The marker means "at least one multiplexer pane is currently rooted here". If
it's missing everywhere:

- **`tmux`** — check `echo $TMUX` in the shell you launched the TUI from. If
  empty, you launched outside tmux. The TUI can still _read_ existing tmux
  sessions (`tmux list-windows -a` works across sessions), but it only discovers
  panes the local tmux server is aware of.
- **`herdr`** — check `herdr workspace list` from the shell. If empty, the
  daemon isn't running (`herdr daemon start` or however the install starts it).
- **The snapshot is fetched once at TUI start** — it doesn't refresh while you
  navigate. Restart the TUI to pick up new panes.
- **No rows are `T`-marked at all** — the multiplexer probe timed out (default
  1000 ms). Increase `TMUX_PANE_PROBE_TIMEOUT_MS` env var (tmux only).

### `multiplexer=herdr` is ignored

- Run `smarthistory config check` — it prints the resolved `multiplexer` value.
  If it's still `tmux`, the env var or config-file value is being shadowed.
- The `SMARTHISTORY_MULTIPLEXER` env var wins over the config file. Unset it to
  use the file value: `unset SMARTHISTORY_MULTIPLEXER`.
- The config-file value is read from the `multiplexer=...` line. A typo (e.g.
  `multiplexor=herdr`) is silently dropped.
- The binary may have been built with `--no-default-features`. Re-run
  `cargo build --release` without the flag, or check `smarthistory --version`
  output for the build features.

### `Enter` on a `#` row stages nothing

- If the row is `T`-marked, the staged command is the focus command for the
  pane's workspace. Check that `multiplexer=` is set correctly
  (`smarthistory config check`).
- If the row is unmarked, the staged command is `cd <abs-path>` (plus an
  optional `tmux new-session` / `herdr workspace create`). If nothing appears,
  the precmd hook probably never captured any history for that path. Try running
  a command there first to seed the `history` table.
- The `T`-marked branch on herdr does `herdr workspace focus <id>` rather than
  per-pane focus — the `pane_id`'s `:pN` suffix is stripped because
  `workspace focus` accepts a workspace id, not a pane id. So a `T`-marked row
  in herdr jumps to the workspace the directory lives in, not the specific pane.
  This is deliberate: for a directory row the workspace-level jump is what users
  typically want. (The `*` panes view *does* target a specific pane — it stages
  `smarthistory herdr focus-pane <id>`, which wraps the socket API's
  `pane.focus`.)

### `+` (output) mode returns nothing

- **tmux**: the `pipe-pane` hooks must be installed (see
  [Setup guides](#setup-guides)) and the log directory must exist.
  `ls ~/.cache/tmux-history/output-*.log` — if it's empty, the hooks aren't
  running.
- **herdr**: the precmd hook calls `herdr pane read` for every command exit. If
  herdr isn't on `PATH` (the precmd hook falls through silently), `+` mode
  returns nothing for herdr-sourced commands.
- The output search matches `LIKE` on the captured `output` column. A command
  with no captured output (e.g. a `[ -n "$TMUX" ]` test) has no `history_output`
  row.
- If captured output ever looks truncated or misaligned in a way that seems
  new, try `shellintegration.osc133=off` (see
  [`docs/configuration.md`](configuration.md#shellintegrationosc133)) to rule
  out an unusual terminal/multiplexer mishandling the OSC 133 marker bytes —
  capture falls back to the previous text-heuristic behavior with it off.

### herdr binary missing from PATH

The TUI surfaces a `command not found` (or similar) in the status bar. Install
herdr (see [Setup guides](#setup-guides)) and restart the TUI.

### I want both multiplexers active

The TUI supports only one active backend at a time (the `multiplexer=` config
key). Both tmux and herdr can run on the same machine simultaneously — the
backend the TUI _uses_ for the `#` / `*` / `# hosts` flows is the one in the
config. Output capture (via the precmd hook) is independent and can use either:
the precmd hook detects the multiplexer (herdr-first, then tmux) and writes to
the same `history_output` table regardless of which one produced the capture.

## Cross-references

- [`docs/modes/directories.md`](modes/directories.md) — the `#` mode that uses
  the backend for the `T` marker and focus / create staging.
- [`docs/modes/panes.md`](modes/panes.md) — the `*` mode that lists every pane
  across every workspace.
- [`docs/modes/output.md`](modes/output.md) — the `+` mode that searches the
  captured-output table.
- [`TECHNICAL.md`](../TECHNICAL.md#multiplexer-backend) — the
  `MultiplexerBackend` trait / two-backends design notes.
- [`README.md`](../README.md#multiplexer-integration-tmux--herdr) — the
  high-level overview; this file is the long reference.
- [`src/multiplexer.rs`](../src/multiplexer.rs) — the trait and both backend
  implementations.
- [`src/init.zsh`](../src/init.zsh) — the precmd hook that captures output for
  both multiplexers.
