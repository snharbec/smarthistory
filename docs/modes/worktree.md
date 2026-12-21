# Worktree mode (`;`)

| Default prefix | `;`                      |
| -------------- | ------------------------ |
| Configurable   | `prefix.worktree=<char>` |

Worktree mode switches between the `git worktree` checkouts of the repo
containing the current directory. The worktree you were in before is preselected,
so `;` + `Enter` goes back to it, and doing the same there returns you.

Outside a git repository it lists the worktrees of the ten most recently used
repositories (the ones [`|` mode](source.md) records), as `<repo> · <branch>`.

## What it does

- `;` (empty) — every worktree, most recently visited first. The current
  worktree comes after the others, then bare repositories, then worktrees whose
  directory is gone.
- `;login` — every worktree whose branch name or path contains `login`
  (substring AND across whitespace-separated tokens, same contract as every
  other mode), then up to 20 matching branches that have no worktree yet.

A visit is the newest command run in the worktree or below it, or the last
switch smarthistory made to or from it, whichever is later. Switches are only
recorded once the [shell server](../shell-server.md) has created its state
directory.

The first text column is the branch name (`(detached)` for a detached-HEAD
worktree, `(bare)` for a bare repository). Notes and the shortened path follow:

| Mark or note            | Meaning                                                 |
| ----------------------- | ------------------------------------------------------- |
| `T`                     | a pane is working in the worktree or a directory below  |
| `+`                     | a branch without a worktree; `Enter` creates one        |
| `current`               | the worktree the TUI runs in                            |
| `agent waiting`         | an agent in one of its panes waits for you (herdr, Rex) |
| `3 changed`             | uncommitted changes, including untracked files          |
| `2 unpushed`/`1 behind` | commits compared to the upstream branch                 |
| `no upstream`           | the branch tracks no upstream branch                    |
| `directory is gone`     | git still lists it, but the directory is missing        |

The marks are read in the background and appear as they arrive. The list is read
again each time you enter the mode.

## Selecting a row

`Enter` goes to the first of these that exists:

1. a pane sitting in the worktree's root,
2. a pane in a directory below it (a worktree nested inside another keeps its
   own panes),
3. the session named after the worktree's directory and rooted there,
4. a new session with that name, or `name-2`, `name-3`, … if another directory
   already uses it.

A `.command` file in the directory or a parent runs as it does for
[`#` mode](directories.md).

On a `+` row, `Enter` first creates the worktree under `worktree.basedir`, or
next to the repo when that isn't set. A remote-only branch gets a local branch
tracking it. Use the `CreateWorktree` dialog for a new branch, or to take
uncommitted changes along.

On a row whose directory is gone, `Enter` only explains how to clean it up:
`DisposeWorktree` removes the entry, and `git worktree prune` removes all of
them. If the directory is on a volume that isn't mounted, mount it instead.

`Esc` while a session opens cancels the switch. A worktree already being created
is still created.

## Switching without the TUI

`smarthistory last-worktree` switches to the previously visited worktree of the
same repository, with the same session lookup but without running `.command` in a
pane it reuses. Run it twice to toggle. Bind it to a key:

```bash
# ~/.tmux.conf
bind-key W run-shell "smarthistory last-worktree --dir '#{pane_current_path}'"
```

`--dir` names a directory inside the current worktree and defaults to the working
directory. `--print` prints the path instead, e.g. for
`cd "$(smarthistory last-worktree --print)"`.

## Creating a worktree

The `CreateWorktree` action (unbound by default — open it via the command
palette, or bind `key.create-worktree=<spec>`) opens a step-through dialog:
pick or create a branch, optionally pick a base branch for a new branch,
optionally move (`y`) or copy (`c`, keeping them in the source too) the
current checkout's uncommitted changes (`git stash`), choose where the worktree is created (only when `worktree.basedir`
isn't configured — a blank answer accepts the sibling default), and
optionally assign the new worktree to a time-tracking project
(`project.<slug>.dir=`). A configured `worktree.basedir` groups worktrees per
project as `<basedir>/<repo-name>/<branch>`. On confirm it runs `git worktree
add`, then stages a `cd` into the new worktree the same way selecting a row
above does. See [docs/actions.md#createworktree](../actions.md#createworktree)
for the full step-by-step and
[docs/configuration.md](../configuration.md) for
`worktree.basedir`/`worktree.defaultbranch`.

Opened with a JIRA row selected (`-` mode), the branch-name step starts
pre-filled with `feature/<KEY>`, or `bug/<KEY>` when the issue's type is Bug
(case-insensitive) — edit or confirm as usual. Every other selected row (or
none) starts blank as before.

## Disposing a worktree

The `DisposeWorktree` action (unbound by default — open it via the command
palette, or bind `key.dispose-worktree=<spec>`) removes the worktree under
the cursor. Before removing anything it checks the worktree for uncommitted
changes and for commits not yet pushed to its upstream, and shows a
confirmation dialog that warns about whichever of those actually apply (no
warning at all for a worktree that's clean and fully pushed). Confirming
with `y` runs `git worktree remove --force`, which deletes the worktree's
directory as part of removing it; `n` or Cancel leaves it untouched. See
[docs/actions.md#disposeworktree](../actions.md#disposeworktree) for details.

## Relationship to Directories and Zoxide mode

All three modes list directories and open a session on selection:

|          | Directories (`#`)                       | Zoxide (`~`)                   | Worktree (`;`)                        |
| -------- | --------------------------------------- | ------------------------------ | ------------------------------------- |
| Source   | smarthistory's `history` table + config | zoxide's own database          | `git worktree list`                   |
| Ranking  | most-recent history activity            | zoxide's frecency score        | last visit, current worktree last     |
| Reuses   | a pane in exactly that directory        | a pane in exactly that directory | a pane anywhere in the worktree     |
| Requires | nothing extra                           | the `zoxide` binary on `$PATH` | `git` on `$PATH`                      |

## Health check

`smarthistory check --prefix ';'` (or `smarthistory check` with no filter,
which checks every mode) verifies the current directory is inside a git
repository and reports how many worktrees `git worktree list` returns.

## Cross-references

- [Directories mode — the history-derived directory view](directories.md)
- [Zoxide mode — the zoxide-derived directory view](zoxide.md)
- [README — multiplexer integration](../../README.md#multiplexer-integration-tmux--herdr)
