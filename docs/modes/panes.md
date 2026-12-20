# Panes mode (`*`)

| Default prefix | `*`                   |
| -------------- | --------------------- |
| Configurable   | `prefix.panes=<char>` |

![Panes mode demo](../../assets/demo-panes.gif)

Run `smarthistory tui --prefix '*'` to pick a session in tmux, herdr or Rex.
The first destination is at the bottom, just like other prefixes. Press `Up`
to move through the remaining choices. Headings stay above their groups.

- **Switch** — go to an existing session. Running sessions take one row each.
  The preview shows the end of the session's active pane (Rex and herdr; tmux
  has no preview). `F7` lists the panes to preview each one.
- **Create** — start a new session at the directory or SSH destination shown.
  Press `F9` to see just your saved directories, or `F8` for SSH hosts.
  A saved entry says **Switch** instead if its session is already open.
- **Enter** activates the selected row. On a section heading it folds or
  unfolds that section. Press a filter key again to return to the overview.

## What it does

- Type a session name to find it. An exact name takes priority over a partial
  match in another pane's path.
- Search also reveals individual panes. For example, `*nvim` shows matching
  commands or paths under their sessions. `F7` shows the full live pane tree.
- The number beside a running session counts panes, not agents. A `▶` marks
  a pane with a foreground command.
- An AI agent (Claude, Codex, pi, …) that is **waiting for input** swaps the
  `▶` for a `⏸` marker and renders in the agent-waiting color
  ([`tuicolor.agentwaiting`](../configuration.md#tuicolor), default the theme's
  `warning`). Its session header takes the same color and its summary reads
  `N waiting`, so a session with an agent that needs you stands out even when
  collapsed into its header. "Waiting" means idle at its prompt, done with a
  turn, or blocked on a permission / question:
  - herdr: the pane's `agent_status` is `idle`, `done` or `blocked`.
  - Rex: the foreground program reported `idle`, `done` or `blocked` through
    Rex's program status (OSC 7501), as Claude Code does. Records left behind
    by a program that already exited are ignored. pi doesn't report this on
    its own: install the bundled extension with
    `cp contrib/pi/rex-status.ts ~/.pi/agent/extensions/` (it stays silent
    outside Rex).
  - tmux: not detected.

With [`tui.glyphs=ascii`](../configuration.md#tuiglyphs), markers and tree
connectors use single-column ASCII characters.

## Workspace headers

A running session's `●` row switches to that session without selecting a
specific pane. Its summary shows the pane count and any agents waiting for
input. Use `F7` or search to choose a particular pane instead.

With Rex, `[local]` and `[host]` distinguish sessions with the same name.
Enable [`rex.hosts=all`](../configuration.md#rexhosts) to include remote
hosts. Their sessions appear under **Running sessions** as replies arrive,
not in the `F8` list of saved SSH connections.

## Collapsing group headers

`Enter` on a `▾` section heading hides its rows. Press `Enter` again on the
same `▸` heading to show them. The setting lasts for this picker launch,
including while searching. Individual sessions are always switch targets.

## Selecting a row

- `Enter` on a **pane** row stages `tmux select-pane -t <pane-id>` /
  `tmux switch-client -t <pane-id>` (tmux) or
  `smarthistory herdr focus-pane <pane-id>` (herdr). The herdr side wraps the
  socket API's `pane.focus` method, because herdr 0.9.x has no CLI that can
  target a specific pane id — `herdr pane focus` is directional (`--direction`
  is required), `herdr tab focus` is tab-scoped (it restores whichever pane was
  last focused in that tab, so it cannot pick between two panes sharing a tab),
  and `herdr agent focus` accepts only agent rows. The TUI exits and the parent
  shell runs the command — your terminal flips to the target pane.
- `Enter` on a **running session** (`●`) stages the
  workspace-focus command (no specific pane). Useful when the workspace is in
  another window / tab and you just want to land in it.
- `Enter` on a **zoxide** / **worktree** row behaves exactly like selecting it
  in `~` / `;` mode — see
  [Directory groups](#directory-groups-zoxide-and-worktrees) below.
- `Enter` on any section heading
  collapses/expands it instead — see
  [Collapsing group headers](#collapsing-group-headers) above.

Selecting a saved directory or SSH host for the first time creates a new
session named after that entry (see
[`docs/configuration.md`](../configuration.md#sessionkey)). A pane opened
_inside_ that session later — directly in tmux/herdr, not through this picker —
starts a plain local shell with no connection of its own; run
`smarthistory pane-exec` in it to reconnect, since the session/workspace is
already named after the config entry that created it and needs no separate
lookup.

## Number keys

The first ten visible destinations show a `1` … `9`, `0` badge. Pressing that
digit activates the row immediately. Section headings never get a number.

- A plain digit only jumps while the filter is still empty (just `*`). Once
  you have typed filter text, digits type normally, so `*w4` or `*2024` still
  filter.
- `Alt`+digit always jumps, even after filter text. On macOS the terminal
  must send Option as Meta (Esc+) for this.
- With the filter empty, a digit that has no row behind it is ignored.
- `1` is the bottommost visible destination, including after scrolling.

## Session shortcuts

Give a configured session a `shortcut`:

```ini
# ~/.config/smarthistory/sessions
session.home = "Home"
session.home.dir = "~/"
session.home.shortcut = "ho"
```

Type the shortcut prefix right after `*`. It is
[`panes.shortcutprefix`](../configuration.md#panesshortcutprefix), a space by
default. The list then shows only the sessions that have a shortcut, each
with its shortcut in bold in front. Keep typing to narrow the list. As soon
as what you typed matches a shortcut exactly (`* ho`), that session opens at
once, without `Enter`. It switches to the session's workspace if one is
running, and creates it otherwise, the same as selecting its row. `Enter` on
a row in the list works too.

- Write shortcuts without the prefix. A value that still starts with it
  (`" ho"`) has it stripped.
- The match is exact and case-sensitive.
- A shortcut that is the start of a longer one (`h` and `ho`) waits for the
  longer one. Reach the shorter one with `Enter` on its row.
- If two sessions use the same shortcut, the first one in the file wins.
- Digits type into the shortcut, and number keys don't jump while the list
  is shown.
- With `panes.shortcutprefix = ""` there is no list: the filter itself is
  matched against the shortcuts, so `*ho` opens the session directly.

## Group-aware filter

The filter is **group-aware**: typing a token that matches a workspace label
keeps the whole workspace (header + every child pane); typing a token that
matches a pane's command or cwd keeps that pane and its parent workspace header.

The intuition: a pane that _transiently_ runs `nvim` shouldn't orphan its
workspace from the list when the user types `nvim` to find it. The workspace
header is always kept as the group anchor.

## Configured groups: Directories and Hosts

- **Saved directories** come from `session.<key>` entries in
  `~/.config/smarthistory/sessions` or the [main config](../configuration.md#sessionkey).
  They match running sessions by name, not by directory. Two named sessions
  can use the same path. The Details pane shows any startup command.
- **SSH hosts** come from `host.<key>` entries in `~/.config/smarthistory/hosts`
  or the main config. The reachability dot reflects ping status, not whether
  a session is open.

In substring search, use `dir` or `hosts` to narrow by section, or combine a
session name and command (`*note claude`). A match keeps the heading and
matching rows, not unrelated siblings. A session name on its own reveals
all its panes.

## Directory groups: zoxide and worktrees

After `hosts`, two more groups list directories the same way their own prefix
modes do:

- **Recent directories (zoxide)** — up to ten matching directories, most
  recently visited first. The full list is in [`~` mode](zoxide.md).
- **Git worktrees** — checkouts of the current repository, shown by branch
  name and path as in [`;` mode](worktree.md).

The picker switches to a pane already in that directory or creates a new
session there. A zoxide directory that is not saved yet prompts you to save
it first. `F7`, `F8` and `F9` hide both sections.

## `--panes-filter` initial filter

`all` opens the overview. `windows` (`F7`) shows running sessions with their
panes, `hosts` (`F8`) shows SSH hosts, and `sessions` (`F9`) shows saved
directories. `directories`, `directory`, `dir` and `dirs` are aliases for
`sessions`.

## Cross-references

- [Directories mode — browse unique directories from shell history](directories.md)
- [`smarthistory pane-exec` — reconnect a freshly opened pane/window without going through this picker](../configuration.md#hostkey)
- [TECHNICAL — multiplexer backend details](../../TECHNICAL.md#multiplexer-integration)
- [README — multiplexer integration](../../README.md#multiplexer-integration-tmux--herdr)
- **[Multiplexer backend reference](../../docs/multiplexer.md)** — backend selection, building with the `herdr` feature, setup guides
  for both backends, troubleshooting.
