# shellcheck shell=zsh
# shellcheck disable=SC2296,SC2153,SC2086,SC2034
# Smart History ZSH Init
# Generate a unique session ID 
# The UUID is produced by the smarthistory binary itself (no uuidgen,
# no /dev/urandom, no OS RNG), so it works in any minimal environment.
export SMART_HISTORY_SESSION="{session_id}"

# Persistent shell server (`smarthistory shell-server`, see
# docs/shell-server.md). `smarthistory init zsh` starts it when it isn't
# running yet and substitutes its socket path below (empty when
# `shellserver.enabled=off`). Every non-interactive call this snippet
# makes — `search` on each keystroke for the live dropdown, `add` on
# each prompt, `config get` at startup — goes through
# `_smarthistory_run`, which sends the request over the socket via the
# `zsh/net/socket` builtin instead of exec'ing the binary. That matters
# most when the binary lives on a network share (SMB/NFS), where every
# exec pages it in over the network and shows up as keystroke lag.
_smarthistory_server_socket="{server_socket}"
_smarthistory_server_ok=0
if [[ -n "$_smarthistory_server_socket" ]] \
    && zmodload zsh/net/socket 2>/dev/null \
    && zmodload zsh/system 2>/dev/null \
    && zmodload -F zsh/datetime p:EPOCHSECONDS 2>/dev/null; then
    _smarthistory_server_ok=1
fi
# When the running command started, for its duration; 0 when unknown.
typeset -gF _smarthistory_started=0
zmodload -F zsh/datetime p:EPOCHREALTIME 2>/dev/null
# `_smarthistory_server_call <args...>` — send one request to the shell
# server. Sets `_smarthistory_server_sent` (0 when the socket couldn't be
# connected to, i.e. nothing was sent), `_smarthistory_server_out` and
# `_smarthistory_server_err`, and returns the command's exit status. A
# broken or timed-out reply after the request was sent returns 1 with
# `_smarthistory_server_sent=1`, so callers never re-run the command
# (no double `add`).
#
# Waits for a pending `_smarthistory_record` first, so the answer
# includes the last command. Set `_smarthistory_server_nowait=1` where
# that doesn't matter: for searches made while typing. Those also give
# up after a second and then stay off for a while, so that a server that
# hangs doesn't stall every key.
_smarthistory_server_nowait=0
_smarthistory_server_paused_until=0
_smarthistory_server_call() {
    if (( ! _smarthistory_server_nowait )); then
        _smarthistory_record_wait
        _smarthistory_server_send "$@" || return 1
        _smarthistory_server_receive $_smarthistory_server_fd 10
        return
    fi
    if (( _smarthistory_server_ok && EPOCHSECONDS < _smarthistory_server_paused_until )); then
        # Counts as sent, so the binary isn't run instead: it would
        # hang too if the cause is, say, a dead network mount.
        _smarthistory_server_sent=1
        _smarthistory_server_out=
        _smarthistory_server_err=
        return 1
    fi
    _smarthistory_server_send "$@" || return 1
    _smarthistory_server_receive $_smarthistory_server_fd 1
    local rc=$?
    (( _smarthistory_server_timeout )) \
        && _smarthistory_server_paused_until=$(( EPOCHSECONDS + 30 ))
    return $rc
}
# Send a request and leave the connection open in
# `_smarthistory_server_fd` for `_smarthistory_server_receive`.
_smarthistory_server_send() {
    emulate -L zsh
    # Byte semantics for `${#req}`.
    setopt no_multibyte
    _smarthistory_server_sent=0
    _smarthistory_server_out=
    _smarthistory_server_err=
    (( _smarthistory_server_ok )) || return 1
    zsocket "$_smarthistory_server_socket" 2>/dev/null || return 1
    _smarthistory_server_sent=1
    _smarthistory_server_fd=$REPLY
    local -i written=0 n
    local k req
    local -a fields
    fields=(SH1 RUN "C$PWD")
    for k in ${(k)parameters[(R)*export*]}; do
        fields+=("E$k=${(P)k}")
    done
    for k in "$@"; do
        fields+=("A$k")
    done
    req="${(pj:\0:)fields}"$'\0\0'
    while (( written < ${#req} )); do
        if ! syswrite -c n -o $_smarthistory_server_fd -- "${req:$written}"; then
            exec {_smarthistory_server_fd}>&-
            return 1
        fi
        (( written += n ))
    done
}
# `_smarthistory_server_receive <fd> <timeout>` — read the reply and
# close the connection. Sets `_smarthistory_server_timeout`.
_smarthistory_server_receive() {
    emulate -L zsh
    # The response header's lengths are byte counts.
    setopt no_multibyte
    local -i fd=$1 out_len err_len
    local buf chunk header body
    local -a hdr
    local -i rc
    while true; do
        sysread -i $fd -t $2 chunk
        rc=$?
        (( rc )) && break
        buf+=$chunk
    done
    # 4: the time is up, 5: end of the reply.
    _smarthistory_server_timeout=$(( rc == 4 ))
    exec {fd}>&-
    header=${buf%%$'\n'*}
    [[ "$buf" == *$'\n'* && "$header" == "SH1 "* ]] || return 1
    body=${buf#*$'\n'}
    hdr=(${=header})
    out_len=${hdr[3]} err_len=${hdr[4]}
    _smarthistory_server_out=${body[1,out_len]}
    (( err_len )) && _smarthistory_server_err=${body[out_len+1,-1]}
    return ${hdr[2]}
}
# `_smarthistory_record <args...>` — run a command that records the last
# command line, without making the prompt wait for the disk (or, for
# `capture-*`, for the pane's output). The server finishes it even if
# this shell exits. Without a server it runs right here.
# What `capture-*` complains about is dropped, like it is without a server.
_smarthistory_record_fd=0
_smarthistory_record_quiet=0
_smarthistory_record_error=
_smarthistory_record() {
    _smarthistory_record_wait
    if _smarthistory_server_send "$@"; then
        _smarthistory_record_fd=$_smarthistory_server_fd
        _smarthistory_record_quiet=0
        [[ "$1" == capture-* ]] && _smarthistory_record_quiet=1
    elif (( ! _smarthistory_server_sent )); then
        command smarthistory "$@"
    fi
}
# Wait until the last `_smarthistory_record` is done. Usually it is long
# since. An error message is kept for the next prompt, because this also
# runs while a line is being edited.
_smarthistory_record_wait() {
    (( _smarthistory_record_fd )) || return 0
    local fd=$_smarthistory_record_fd
    _smarthistory_record_fd=0
    _smarthistory_server_err=
    _smarthistory_server_receive $fd 2
    (( _smarthistory_record_quiet )) || _smarthistory_record_error+=$_smarthistory_server_err
    return 0
}
# `_smarthistory_run <args...>` — drop-in for `smarthistory <args...>`
# (same stdout, stderr and exit status), served by the shell server
# when it's reachable and exec'ing the binary otherwise.
_smarthistory_run() {
    _smarthistory_server_call "$@"
    local rc=$?
    if (( ! _smarthistory_server_sent )); then
        command smarthistory "$@"
        return
    fi
    print -rn -- "$_smarthistory_server_out"
    [[ -n "$_smarthistory_server_err" ]] && print -rnu2 -- "$_smarthistory_server_err"
    return $rc
}
# `_smarthistory_capture <args...>` — `REPLY=$(smarthistory <args...>
# 2>/dev/null)` without the `$(...)` subshell fork when the server
# answers (trailing newlines trimmed the same way). Used on the
# per-keystroke paths (dropdown search/predict, Up/Down).
_smarthistory_capture() {
    _smarthistory_server_call "$@"
    local rc=$?
    if (( ! _smarthistory_server_sent )); then
        REPLY=$(command smarthistory "$@" 2>/dev/null)
        return
    fi
    REPLY=$_smarthistory_server_out
    while [[ "$REPLY" == *$'\n' ]]; do
        REPLY=${REPLY%$'\n'}
    done
    return $rc
}
# `cut -f2` in zsh: replace each line of `$REPLY` by its second
# TAB-separated field (lines without a TAB stay whole, like `cut`).
_smarthistory_reply_field2() {
    local -a lines
    local line
    for line in "${(@f)REPLY}"; do
        if [[ "$line" == *$'\t'* ]]; then
            line=${line#*$'\t'}
            line=${line%%$'\t'*}
        fi
        lines+=("$line")
    done
    REPLY=${(pj:\n:)lines}
    while [[ "$REPLY" == *$'\n' ]]; do
        REPLY=${REPLY%$'\n'}
    done
}

# Debug logging. Set SMARTHISTORY_DEBUG=1 in the environment to enable
# the line-editor widget to log its decisions to
# ~/.local/cache/smarthistory/widget-debug.log. Useful when the Up/Down
# widget shows unexpected matches (e.g. commands from another terminal).
#   export SMARTHISTORY_DEBUG=1
#   tail -f ~/.local/cache/smarthistory/widget-debug.log

# Capture the about-to-run command line in preexec (before execution, when
# $? still reflects the previous command, so we must NOT read it here).
_smarthistory_preexec() {
    _smarthistory_cmd="$1"
    # The command may read the history, and its output must not get into
    # the capture of the previous one.
    _smarthistory_record_wait
    # OSC 133;C ("command output is about to begin") — an exact,
    # unambiguous replacement for the `find_command_line` text
    # heuristic `capture-tmux`/`capture-herdr` otherwise fall back to.
    # BEL-terminated (not ST) to match `strip_ansi`'s own OSC handling
    # and the existing test suite's worked example. See
    # `_smarthistory_osc133_enabled` above and `shellintegration.osc133`
    # in docs/configuration.md.
    [[ "$_smarthistory_osc133_enabled" = "1" ]] && printf '\033]133;C\a'
    (( ${+EPOCHREALTIME} )) && (( _smarthistory_started = EPOCHREALTIME ))
    return 0
}
# Capture $? in precmd (after the command has finished, before the next
# prompt) and record both the command and its real exit code.
_smarthistory_precmd() {
    local exit_code=$?
    # Before anything else that takes time.
    local -i took_ms=-1
    (( _smarthistory_started > 0 )) \
        && (( took_ms = (EPOCHREALTIME - _smarthistory_started) * 1000 ))
    local -a took
    # The clock can have been set back.
    (( took_ms >= 0 )) && took=(--duration-ms $took_ms)
    _smarthistory_started=0
    # OSC 133;D;<exit_code> ("command output just ended") — emitted as
    # the very first thing in precmd, before anything else below can
    # run a subshell or otherwise disturb $? or the terminal stream.
    # Pairs with the OSC 133;C marker in `_smarthistory_preexec` above.
    [[ "$_smarthistory_osc133_enabled" = "1" ]] && printf '\033]133;D;%d\a' "$exit_code"
    # Defensive: make sure no stale dropdown POSTDISPLAY can possibly
    # bleed into the next prompt (belt-and-suspenders on top of the
    # accept-line/send-break clears below; BUFFER is fresh here anyway,
    # but this costs nothing and closes the last edge case).
    _smarthistory_dropdown_clear
    # A new prompt means a new command line — any Esc/Ctrl-K
    # suppression from the line that just ended (however it ended:
    # accepted, Ctrl-C aborted, or a bare empty Enter) must not carry
    # over. See `_smarthistory_dropdown_suppressed`'s declaration.
    _smarthistory_dropdown_suppressed=0
    if [[ -n "$_smarthistory_record_error" ]]; then
        print -rnu2 -- "$_smarthistory_record_error"
        _smarthistory_record_error=
    fi
    # Skip empty command lines (e.g. bare Enter presses).
    [ -n "$_smarthistory_cmd" ] || return 0
    # Skip space-prefixed command lines. Zsh's
    # HIST_NO_STORE (default-on) treats any command
    # whose first character is whitespace as "do not
    # save to the shell history" — the canonical
    # convention for "this command shouldn't be
    # persisted". We honour the same convention for
    # the smarthistory database: a space-prefixed
    # command is sensitive (a credential, a
    # destructive op, a private URL) and must not be
    # recorded. The TUI also prepends a space to every
    # staged selection (see `prefix_selection_with_space`
    # in src/tui.rs) so this single guard handles
    # both paths: user-typed space-prefixed commands
    # AND TUI-staged selections stay out of the DB.
    #
    # The pattern `[[:space:]]*` matches any leading
    # whitespace character (space, tab, NBSP, etc.).
    # zsh's `[[ str == pattern ]]` supports POSIX
    # character classes directly. We also clear the
    # captured command and reset the Ctrl-S cycle
    # index, but deliberately do NOT update
    # `_smarthistory_last_cmd` — the Ctrl-S "next
    # probable command" widget should not suggest a
    # command the user explicitly asked not to
    # record.
    if [[ "$_smarthistory_cmd" == [[:space:]]* ]]; then
        _smarthistory_next_index=0
        _smarthistory_cmd=""
        return 0
    fi
    # When running inside a herdr workspace pane, read the
    # pane scrollback via `herdr pane read` and extract
    # the command line + output automatically.
    #
    # Both captures only run behind the prompt when the OSC 133 markers
    # tell them where the output ends; otherwise the new prompt could
    # be captured with it.
    local capture=_smarthistory_record
    [[ "$_smarthistory_osc133_enabled" = "1" ]] || capture=_smarthistory_run
    if [ -n "$HERDR_PANE_ID" ]; then
        $capture capture-herdr "$_smarthistory_cmd" --exit-code $exit_code $took 2>/dev/null
    # When running inside a tmux session, the full pane is mirrored to
    # ~/.cache/tmux-history/output-${TMUX_PANE}.log. If that file
    # exists, use `smarthistory capture-tmux` to grab the command line
    # and the following output (up to 20 lines) automatically. This
    # avoids an explicit `smarthistory capture <cmd>` call.
    elif [ -n "$TMUX" ] && [ -n "$TMUX_PANE" ]; then
        # Discover the configured tmux pane output directory. Falls
        # back to the default location if the binary is unavailable
        # or returns nothing.
        local tmux_dir
        tmux_dir=$(_smarthistory_run config get tmuxpaneoutputdir 2>/dev/null)
        if [ -z "$tmux_dir" ]; then
            tmux_dir="$HOME/.cache/tmux-history"
        fi
        local tmux_log="$tmux_dir/output-${TMUX_PANE}.log"
        if [ -f "$tmux_log" ]; then
            $capture capture-tmux "$_smarthistory_cmd" "$tmux_log" --exit-code $exit_code $took 2>/dev/null
        else
            _smarthistory_record add "$_smarthistory_cmd" --exit-code $exit_code $took
        fi
    else
        _smarthistory_record add "$_smarthistory_cmd" --exit-code $exit_code $took
    fi
    # Resolve and publish the current time-tracking project
    # (`prompt.project=on`, see its declaration above) — after
    # whichever of the three branches above just ran, since any of
    # them can change which project this directory resolves to
    # (a `cd`, a directory-bound project, an explicit `project
    # select`, `sticky` directories, …). A separate `smarthistory
    # project current` call rather than threading the value through
    # `add`/`capture-*`'s own output: those three call sites already
    # diverge by environment (herdr/tmux/plain), and duplicating a
    # `--print-project`-style flag across all of them would be a much
    # larger change for what's an opt-in, off-by-default feature.
    # `2>/dev/null` discards the "no active project" error message
    # `project current` prints on stderr when nothing resolves —
    # empty output in that case is exactly the value we want.
    # `--with-time` adds a second stdout line: today's accumulated
    # active seconds for that project. `${(f)...}` splits the
    # captured output into an array on newlines; on truly empty
    # output (no active project) it yields a single empty element,
    # so both `[1]` (project) and the out-of-bounds `[2]` (secs) come
    # out as empty strings — exactly the "nothing to show" state we
    # want, not an error.
    if [[ "$_smarthistory_prompt_project_enabled" = "1" ]]; then
        local -a _sm_project_lines
        _sm_project_lines=("${(f)$(_smarthistory_run project current --with-time 2>/dev/null)}")
        _smarthistory_current_project="${_sm_project_lines[1]}"
        _smarthistory_current_project_secs="${_sm_project_lines[2]}"
        # "hh:mm" rendering of the raw seconds above, computed here in
        # zsh rather than round-tripping through another `smarthistory`
        # call — plain integer arithmetic, no reason to pay a second
        # subprocess for it. Empty when there's no active project
        # (empty `_smarthistory_current_project_secs`), same as every
        # other "nothing to show" case here.
        if [[ -n "$_smarthistory_current_project_secs" ]]; then
            _smarthistory_current_project_hm=$(printf '%02d:%02d' \
                $((_smarthistory_current_project_secs / 3600)) \
                $((_smarthistory_current_project_secs % 3600 / 60)))
        else
            _smarthistory_current_project_hm=""
        fi
        _smarthistory_sync_prompt_env
    fi
    # Remember the most recently executed command for the Ctrl-S
    # "next probable command" widget. Reset the cycle index so the
    # next press starts with the most probable candidate. The
    # space-prefixed case (above) early-returns before this point,
    # so `_smarthistory_last_cmd` is only updated for commands
    # the user wants recorded — Ctrl-S will not suggest a
    # sensitive command.
    _smarthistory_last_cmd="$_smarthistory_cmd"
    _smarthistory_next_index=0
    _smarthistory_cmd=""
}
# Cycle index for the Ctrl-S widget (which next-candidate to pick).
# Reset to 0 after each executed command.
_smarthistory_next_index=0
autoload -Uz add-zsh-hook
add-zsh-hook preexec _smarthistory_preexec
add-zsh-hook precmd _smarthistory_precmd

# Record source directories (`.git` or `build.xml`) on every directory
# change. Detached and run directly rather than through the shell
# server, so a dead network mount can never delay the prompt.
_smarthistory_chpwd() {
    command smarthistory record-source </dev/null >/dev/null 2>&1 &!
}
add-zsh-hook chpwd _smarthistory_chpwd

# History selection using the smarthistory TUI (Ctrl+R).
# The TUI draws to stderr (so the user sees the picker) and prints the
# chosen command to stdout (so $() captures it cleanly).
# Exit codes:
#   0 -> Enter:        prefill BUFFER and submit the line
#   2 -> Right:        prefill BUFFER, cursor at end, do NOT submit
#   3 -> Left:         prefill BUFFER, cursor at start, do NOT submit
#   1 -> Esc/Ctrl+C:   cancel, leave BUFFER untouched
#
# If there's already text on the command line when Ctrl+R is
# pressed, it's passed through as the TUI's starting search query --
# the search opens on exactly what was typed instead of restoring
# whatever was last searched for. An empty BUFFER (the common case:
# Ctrl+R on a blank prompt) keeps the existing behavior of
# restoring the persisted last search (`resolve_tui_cli_query` in
# src/main.rs makes this precedence decision; a non-empty query
# always wins, an empty one falls back to the session). `--`
# forces positional parsing so typed text that happens to start
# with `-` (e.g. `-l`) isn't misread as a flag.
_smarthistory_select() {
    local selected rc
    _smarthistory_record_wait
    if [[ -n "$BUFFER" ]]; then
        selected=$(smarthistory tui -- "$BUFFER")
    else
        selected=$(smarthistory tui)
    fi
    rc=$?
    if [ -n "$selected" ]; then
        BUFFER="$selected"
        case $rc in
            0)  zle accept-line ;;
            2)  CURSOR=${#BUFFER} ;;
            3)  CURSOR=0 ;;
            *)  CURSOR=${#BUFFER} ;;  # unknown code: default to end
        esac
    fi
}
zle -N _smarthistory_select
bindkey '^R' _smarthistory_select

# File picker (Ctrl+T), modeled on fzf's `fzf-file-widget`: opens the
# smarthistory TUI locked into the file picker over the current
# directory (`--glob-complete ""` — an empty pattern lists every file,
# narrowed as you type), and inserts the chosen path(s) at the cursor,
# each shell-quoted and followed by a space, exactly where fzf's
# Ctrl-T would. `C-x` marks rows and `Ctrl-A` marks every visible row
# for a multi-file selection; Enter returns the marked rows (or just
# the highlighted one). Esc/Ctrl-C leaves the line untouched. Same
# un-redirected `$(...)` capture as `_smarthistory_select` above: the
# TUI draws to stderr and prints only its result to stdout.
_smarthistory_file_picker() {
    local result
    result=$(smarthistory tui --glob-complete "")
    if [[ -n "$result" ]]; then
        LBUFFER="${LBUFFER}${result} "
    fi
    zle reset-prompt
}
zle -N _smarthistory_file_picker
bindkey '^T' _smarthistory_file_picker

# Up-arrow: when the user has typed something, replace the current line
# with the next match from the smarthistory DB. Each press moves back
# through the result set. When the result set is exhausted (either the
# typed query matches nothing, or the current scope — SESS / DIR /
# GLOBAL, set by Ctrl-g — has no older entries), the widget stops
# advancing and prints a hint. There is NO fallthrough to zsh's native
# history walk: that would defeat the whole point of this widget, and
# the project docs ("never falls through to zsh's native history")
# promise exactly that. The user widens the scope manually with Ctrl-G.
#
# State is cached in two module-level variables so subsequent Up presses
# can walk the result set without re-querying the DB:
#   _smarthistory_lines   : array of matches, newest first
#   _smarthistory_partial : 1 while there may be older matches to load
#   _smarthistory_index   : 0-based position of the currently shown match
# Both are reset whenever LBUFFER changes (see the zle-line-precmd hook).
_smarthistory_index=0
# Set to 1 by `_smarthistory_history_walk_paint` (real history's own
# preview box) whenever it has most recently claimed the shared
# `_smarthistory_dropdown_*` paint state — see its doc comment for why
# that state is shared with the typed-search dropdown and predictions
# in the first place. `_smarthistory_up_history`/`_smarthistory_down_history`
# check this BEFORE routing a keypress into dropdown/prediction
# navigation: without it, a plain continued Up/Down press after the
# very first real-history recall (which sets `_smarthistory_dropdown_visible`
# / `_smarthistory_dropdown_chosen` purely to draw its own box, and
# leaves `LBUFFER` non-empty from here on) satisfies that routing
# check's `-n LBUFFER || chosen == 1` test on every subsequent press —
# misrouting the walk into the generic wraparound-cycling dropdown
# navigation instead of continuing to advance through real history.
# Cleared back to 0 by every OTHER function that claims the shared
# paint state for itself (`_smarthistory_dropdown_clear`,
# `_smarthistory_dropdown_render`'s typed-search/predict-glance render,
# `_smarthistory_prediction_walk_paint`) — the same "whoever painted
# last owns it" rule `_smarthistory_dropdown_chosen`/`_visible`
# themselves already follow, just made explicit for the one case that
# needs to be told apart from the others.
typeset -g _smarthistory_walking_history=0
# Which of the three box "owners" most recently painted the shared
# `_smarthistory_dropdown_*` state: "history" (real-history walk),
# "predict" (the prediction list, active glance or explicitly
# navigated), or "search" (typed-search results). Purely presentational
# — `_smarthistory_dropdown_paint` reads it to pick the box's border
# color, so a prediction is visually distinguishable from a real past
# command at a glance (`_smarthistory_dropdown_hl_warning` instead of
# the normal `_smarthistory_dropdown_hl_accent`). Set by whichever of
# `_smarthistory_history_walk_paint`, `_smarthistory_prediction_walk_paint`,
# or `_smarthistory_dropdown_render` last ran — the same "whoever
# painted last owns it" rule `_smarthistory_walking_history` follows.
typeset -g _smarthistory_dropdown_active_kind=""
# Cache key for the last search: "mode|pwd|prefix". Used to detect when
# the user changes directory, switches scope (Ctrl-g), or types a new
# prefix, so the match list gets re-queried in those cases.
_smarthistory_query_key=""
# The most recent match we set BUFFER to. We compare the current
# BUFFER against this on each Up/Down to distinguish "user pressed
# Up again" (BUFFER == _smarthistory_last_match) from "user typed
# something new" (anything else).
_smarthistory_last_match=""
# Search scope: "sess" = current $SMART_HISTORY_SESSION only,
# "dir" = current working directory only, "global" = no scope filter.
# Cycled with Ctrl-g. The starting value for a brand-new shell is
# configurable via `zsh.mode=sess|dir|global` in
# ~/.config/smarthistory/config (defaults to "sess", the historical
# hardcoded value); this only picks what a new shell starts on —
# Ctrl-g still cycles sess -> dir -> global -> sess regardless.
_smarthistory_mode=$(_smarthistory_run config get zsh.mode 2>/dev/null)
case "$_smarthistory_mode" in
    sess|dir|global) ;;
    *) _smarthistory_mode="sess" ;;
esac

# The `?` question-mode prefix character, cached once so the
# accept-line widget below can recognize a `?question<Enter>` line
# without a `smarthistory config get` round-trip on every keypress.
# Falls back to the historical default `?` if the lookup fails (e.g.
# an old binary without the `prefix.question` config-get case).
_smarthistory_question_prefix=$(_smarthistory_run config get prefix.question 2>/dev/null)
[ -n "$_smarthistory_question_prefix" ] || _smarthistory_question_prefix="?"

# ---- Live dropdown completion (opt-in, config file only) ----
#
# Shows a live, multi-candidate suggestion menu below the cursor as
# the user types — unlike every other widget in this file, which
# fires on an explicit keypress (Ctrl+R, Up/Down, Ctrl+S). Off by
# default: this hooks every keystroke, a bigger behavior change than
# the prefix-triggered features. Enable with `dropdown.enabled=on`
# in ~/.config/smarthistory/config (requires a new shell — config is
# read once here at init time, same as every other cached value in
# this file, e.g. `_smarthistory_mode` above).
#
# Rendering uses zsh's `POSTDISPLAY` parameter (the same mechanism
# zsh-autosuggestions uses for ghost text) rather than hand-rolled
# ANSI cursor math — `POSTDISPLAY` isn't limited to one line, and
# zle's own redisplay engine handles redraw-diffing and off-screen
# scroll-safety for it. See docs/dropdown-completion.md for the full
# design rationale (why POSTDISPLAY, why the strip-ANSI width math,
# why no debounce).
typeset -g _smarthistory_dropdown_enabled="0"
typeset -g _smarthistory_dropdown_limit=6
typeset -g _smarthistory_dropdown_minchars=1
# The dropdown's match mode: "prefix" (only commands STARTING WITH
# what's typed — the historical, hardcoded behavior) or "substring"
# (matches anywhere in the command, same as Up/Down and the TUI's own
# search). Cycled with Alt-t (`_smarthistory_cycle_matchmode`,
# defined below the dropdown-enabled block). The starting value for a
# brand-new shell is configurable via `dropdown.matchmode=prefix|substring`
# in ~/.config/smarthistory/config (defaults to "prefix"); this only
# picks what a new shell starts on — Alt-t still toggles regardless.
typeset -g _smarthistory_matchmode="prefix"
# The dropdown box's border glyph set — "ascii" (default) or
# "unicode" (the rounded `╭─╮` / `╰─╯` corners). Set via
# `dropdown.boxchars=ascii|unicode` in ~/.config/smarthistory/config,
# read once here at init time like `dropdown.matchmode` above (needs
# a new shell to take effect).
#
# Defaults to "ascii" on purpose: the Unicode box-drawing glyphs
# (`╭ ╮ ╰ ╯ ─ │ ┃`) have East-Asian Width = Ambiguous. Some terminals
# — CJK locales, iTerm2's "ambiguous characters are double-width"
# setting, some fonts — render them TWO columns wide, while zsh counts
# each as one column when laying out POSTDISPLAY. Every box line then
# comes out twice as wide as zsh believes and wraps. ASCII has no
# ambiguous width: one column in every terminal, always. Users whose
# terminal renders the glyphs one column wide (verified with
# `printf '─%.0s' {1..10}` against `printf -- '-%.0s' {1..10}`) can
# turn the rounded corners on.
typeset -g _smarthistory_boxchars="ascii"
# Whether the dropdown shows predicted next commands (from the same
# successor-frequency data Ctrl-S/`smarthistory next` uses) when the
# command line is empty, instead of showing nothing. Opt-in, off by
# default — see `dropdown.predict=on|off` in
# ~/.config/smarthistory/config. Capped at 3 candidates regardless
# of `dropdown.limit` (see `_smarthistory_dropdown_render`).
typeset -g _smarthistory_dropdown_predict_enabled="0"
# Inline autosuggestions (`autosuggest.enabled=on`, off by default):
# the newest history command starting with the typed line is shown
# dimmed after the cursor, like zsh-autosuggestions. Works with or
# without the dropdown — with it, the ghost text is the first
# dropdown row that extends the line, so no second search runs. See
# `_smarthistory_autosuggest_render` and the accept widgets below.
typeset -g _smarthistory_autosuggest_enabled="0"
if [[ "$(_smarthistory_run config get autosuggest.enabled 2>/dev/null)" == "on" ]]; then
    _smarthistory_autosuggest_enabled="1"
fi
# The suggestion suffix (the not-yet-typed part) currently shown as
# ghost text, or empty. Cleared by `_smarthistory_dropdown_clear`, so
# every path that wipes POSTDISPLAY also drops it.
typeset -g _smarthistory_autosuggest_text=""
if [[ "$(_smarthistory_run config get dropdown.enabled 2>/dev/null)" == "on" ]]; then
    _smarthistory_dropdown_enabled="1"
    _smarthistory_dropdown_limit_raw=$(_smarthistory_run config get dropdown.limit 2>/dev/null)
    [[ "$_smarthistory_dropdown_limit_raw" == (<->|auto) ]] && _smarthistory_dropdown_limit=$_smarthistory_dropdown_limit_raw
    _smarthistory_dropdown_minchars_raw=$(_smarthistory_run config get dropdown.minchars 2>/dev/null)
    [[ "$_smarthistory_dropdown_minchars_raw" == <-> ]] && _smarthistory_dropdown_minchars=$_smarthistory_dropdown_minchars_raw
    unset _smarthistory_dropdown_limit_raw _smarthistory_dropdown_minchars_raw
    case "$(_smarthistory_run config get dropdown.matchmode 2>/dev/null)" in
        substring) _smarthistory_matchmode="substring" ;;
        *) _smarthistory_matchmode="prefix" ;;
    esac
    case "$(_smarthistory_run config get dropdown.boxchars 2>/dev/null)" in
        unicode) _smarthistory_boxchars="unicode" ;;
        *) _smarthistory_boxchars="ascii" ;;
    esac
    [[ "$(_smarthistory_run config get dropdown.predict 2>/dev/null)" == "on" ]] \
        && _smarthistory_dropdown_predict_enabled="1"
fi
# `dropdown.historyposition=above` draws the Up-arrow history box ABOVE
# the prompt (oldest entry on top, the recalled one right above the
# prompt) instead of below it. Read outside the `dropdown.enabled`
# block because the history box is drawn either way.
typeset -g _smarthistory_history_above=0
[[ "$(_smarthistory_run config get dropdown.historyposition 2>/dev/null)" == "above" ]] \
    && _smarthistory_history_above=1
# Whether the live dropdown also suggests subcommands, options and values
# (`complete.enabled=on`, needs `smarthistory specs update` or own specs), below
# at most `complete.history` history rows.
typeset -g _smarthistory_complete_enabled=0
typeset -gi _smarthistory_complete_history=3
# `--live` for `smarthistory complete`: `cached` shows the values it has
# (branches, scripts, ...) and gets the others in the background, which
# takes the shell server; `off` runs nothing (`complete.live=off`).
typeset -g _smarthistory_complete_live="off"
# `--no-learn`: keep the order of the specs (`complete.learn=off`).
typeset -ga _smarthistory_complete_order
# The background request: its connection, and the line it is for.
typeset -gi _smarthistory_complete_fd=0
typeset -g _smarthistory_complete_line=""
# The arguments to send in the background, empty if there is no need.
typeset -ga _smarthistory_complete_todo
# Ctrl-F: whether the arguments are being filtered, by what, and the keymap
# to go back to. See `_smarthistory_filter_start`.
typeset -gi _smarthistory_filtering=0
typeset -g _smarthistory_filter=""
typeset -g _smarthistory_filter_keymap="main"
if [[ "$_smarthistory_dropdown_enabled" = "1" \
    && "$(_smarthistory_run config get complete.enabled 2>/dev/null)" == "on" ]]; then
    _smarthistory_complete_enabled=1
    (( _smarthistory_server_ok )) \
        && [[ "$(_smarthistory_run config get complete.live 2>/dev/null)" == "on" ]] \
        && _smarthistory_complete_live="cached"
    [[ "$(_smarthistory_run config get complete.learn 2>/dev/null)" == "off" ]] \
        && _smarthistory_complete_order=(--no-learn)
    _smarthistory_complete_history=$(_smarthistory_run config get complete.history 2>/dev/null)
fi
# How the list is drawn (`dropdown.look`): "box" (the original frame),
# "plain" (no frame) or "card" (a frame with a title and a count), the
# latter two by `_smarthistory_list_paint`. Hints, icons and panel only
# apply to those two. Read here because, like the position above, the
# look also applies to the history box when the dropdown is off.
typeset -g _smarthistory_dropdown_look="box"
typeset -g _smarthistory_dropdown_hints=0
typeset -g _smarthistory_dropdown_icons="ascii"
typeset -g _smarthistory_dropdown_panel="none"
# First visible row (0-based) of a list that is longer than the screen
# has room for.
typeset -gi _smarthistory_dropdown_top=0
case "$(_smarthistory_run config get dropdown.look 2>/dev/null)" in
    plain) _smarthistory_dropdown_look="plain" ;;
    card)  _smarthistory_dropdown_look="card" ;;
esac
if [[ "$_smarthistory_dropdown_look" != "box" ]]; then
    [[ "$(_smarthistory_run config get dropdown.hints 2>/dev/null)" == "on" ]] \
        && _smarthistory_dropdown_hints=1
    case "$(_smarthistory_run config get dropdown.icons 2>/dev/null)" in
        unicode) _smarthistory_dropdown_icons="unicode" ;;
        nerd)    _smarthistory_dropdown_icons="nerd" ;;
        none)    _smarthistory_dropdown_icons="none" ;;
    esac
    [[ "$(_smarthistory_run config get dropdown.panel 2>/dev/null)" == "tint" ]] \
        && _smarthistory_dropdown_panel="tint"
    # The frame and the ellipsis follow `dropdown.boxchars`, which the
    # block above only reads when the dropdown is on.
    [[ "$(_smarthistory_run config get dropdown.boxchars 2>/dev/null)" == "unicode" ]] \
        && _smarthistory_boxchars="unicode"
fi
# zle has no "text above the prompt" slot, so the box is drawn by
# temporarily prepending it to PROMPT (see `_smarthistory_prompt_box_show`).
# `_saved_prompt` is the user's own prompt, `_box_prompt` the PROMPT we
# set, `_box_ps` the box's prompt-escaped text.
typeset -g _smarthistory_saved_prompt="" _smarthistory_box_prompt="" _smarthistory_box_ps=""
typeset -gi _smarthistory_prompt_boxed=0 _smarthistory_prompt_dirty=0
# Whether `_smarthistory_precmd` resolves and publishes the current
# time-tracking project after each command. Off by default: unlike
# `$_smarthistory_mode`/`$_smarthistory_matchmode` above (already-held
# zsh state, free to export), this needs an actual `smarthistory
# project current` subprocess call — a real cost per command, so it's
# opt-in via `prompt.project=on` in ~/.config/smarthistory/config
# (read once here at init time, same convention as `dropdown.enabled`
# above). See `_smarthistory_precmd`'s use of this and
# `_smarthistory_current_project` below.
typeset -g _smarthistory_prompt_project_enabled="0"
[[ "$(_smarthistory_run config get prompt.project 2>/dev/null)" == "on" ]] \
    && _smarthistory_prompt_project_enabled="1"
# Whether `_smarthistory_preexec`/`_smarthistory_precmd` emit OSC 133
# shell-integration markers around every command, giving
# `capture-tmux`/`capture-herdr` an exact output boundary instead of
# guessing from the command text and prompt shape. On by default — see
# `shellintegration.osc133` in docs/configuration.md for the off-switch
# and rationale. Read once here at init time (same convention as
# `prompt.project` above), not per-command — a per-command
# `smarthistory config get` round trip just to check a flag would add
# real subprocess latency to every single command.
typeset -g _smarthistory_osc133_enabled="1"
[[ "$(_smarthistory_run config get shellintegration.osc133 2>/dev/null)" == "off" ]] \
    && _smarthistory_osc133_enabled="0"
# The most recently resolved project slug (empty string when no
# project is active/tracking is paused), its accumulated active
# seconds for TODAY, and an "hh:mm" rendering of those seconds — all
# three updated in `_smarthistory_precmd` right after every real
# command, since that's the only thing that can actually change any
# of them (a directory change, an explicit `project select`, or
# simply more time having elapsed on the same project). Only ever set
# when `_smarthistory_prompt_project_enabled=1`; stay empty otherwise.
typeset -g _smarthistory_current_project=""
typeset -g _smarthistory_current_project_secs=""
typeset -g _smarthistory_current_project_hm=""
# Mirror the search-scope/match-mode/project state into real
# environment variables, not just the zsh-internal
# `$_smarthistory_mode`/`$_smarthistory_matchmode`/
# `$_smarthistory_current_project`/`$_smarthistory_current_project_secs`/
# `$_smarthistory_current_project_hm` shell variables above — a
# separate prompt system (oh-my-posh, starship, etc.) runs as its own
# subprocess on every prompt render and can only see actual exported
# env vars, not this shell's internal state. Kept in sync by
# `_smarthistory_sync_prompt_env`, called here and again from
# `_smarthistory_cycle_mode`/`_smarthistory_cycle_matchmode`/
# `_smarthistory_precmd` whenever any of these values changes. See
# docs/configuration.md for a sample oh-my-posh segment reading these.
_smarthistory_sync_prompt_env() {
    export SMARTHISTORY_MODE="$_smarthistory_mode"
    export SMARTHISTORY_MATCHMODE="$_smarthistory_matchmode"
    export SMARTHISTORY_PROJECT="$_smarthistory_current_project"
    export SMARTHISTORY_PROJECT_TIME="$_smarthistory_current_project_secs"
    export SMARTHISTORY_PROJECT_TIME_HM="$_smarthistory_current_project_hm"
}
_smarthistory_sync_prompt_env
# Optional per-candidate syntax highlighting inside the dropdown box
# (`dropdown.highlight=on`): lexical token coloring via `bat`, plus a
# self-checked green/red for the first word's alias/function/
# builtin/command validity (`bat` alone can't tell a valid command
# from a typo — see `_smarthistory_command_validity_hlspec` below).
# Silently stays off if `bat` isn't on `$PATH`, even when the config
# says on — same soft-dependency convention as the rest of this app
# (surfaced via `smarthistory check`, not a startup warning).
typeset -g _smarthistory_dropdown_highlight_enabled="0"
if [[ "$_smarthistory_dropdown_enabled" = "1" \
    && "$(_smarthistory_run config get dropdown.highlight 2>/dev/null)" == "on" \
    && -n "$(command -v bat 2>/dev/null)" ]]; then
    _smarthistory_dropdown_highlight_enabled="1"
fi
# Comment-expansion: type a comment's text at the start of the
# command line, then a space, and it expands to the most recently
# used command carrying that exact comment (`smarthistory add ...
# --comment ...`) — the same UX as zsh-abbr/fish abbreviations. Off
# by default like `dropdown.enabled` above. Enable with
# `commentexpand.enabled=on` in ~/.config/smarthistory/config.
typeset -g _smarthistory_commentexpand_enabled="0"
if [[ "$(_smarthistory_run config get commentexpand.enabled 2>/dev/null)" == "on" ]]; then
    _smarthistory_commentexpand_enabled="1"
fi
# Glob-triggered Tab file completion: pressing Tab on a word
# containing shell-glob syntax (`* ? [ ]`) — e.g. `vi a*<TAB>` or
# `vi foo/*<TAB>` — launches `smarthistory tui --glob-complete
# <word>`, a locked file-completion picker, instead of running
# normal zsh completion. Off by default like `dropdown.enabled`/
# `commentexpand.enabled` above (it hooks Tab). Enable with
# `globcomplete.enabled=on` in ~/.config/smarthistory/config. See
# `_smarthistory_globcomplete_accept` below for the widget itself.
typeset -g _smarthistory_globcomplete_enabled="0"
if [[ "$(_smarthistory_run config get globcomplete.enabled 2>/dev/null)" == "on" ]]; then
    _smarthistory_globcomplete_enabled="1"
fi
# True (and sets `REPLY` to the word) iff the cursor is at the
# absolute end of `BUFFER` (`RBUFFER` empty — v1 scope: a glob word
# earlier in the line is not detected, falls through to normal
# completion untouched) AND the trailing whitespace-delimited token
# of `LBUFFER` contains full shell-glob syntax (`*`, `?`, or a `[`
# bracket-expression opener). Doesn't validate the glob is
# well-formed — `crate::files::glob_to_regex` on the Rust side
# handles a malformed pattern gracefully (zero results + a status
# message, not a crash), so this check only needs to be a cheap,
# permissive "does this look glob-ish" filter.
_smarthistory_globcomplete_word() {
    [[ -z "$RBUFFER" ]] || return 1
    local word="${LBUFFER##* }"
    [[ -n "$word" ]] || return 1
    [[ "$word" == *'*'* || "$word" == *'?'* || "$word" == *'['* ]] || return 1
    REPLY="$word"
    return 0
}
# True iff the command being completed is `cd` — the first
# whitespace-separated word of `LBUFFER`, trimmed of leading
# whitespace. When true, `_smarthistory_globcomplete_accept` opens
# the DIRECTORY picker (`--glob-complete-dir`) instead of the file
# picker, since `cd`'s argument is always a directory, never a file.
# Scope limitation: only recognizes a simple leading `cd`, not `cd`
# appearing after a `;`/`&&`/`||`/`|` in a compound command line
# (e.g. `ls && cd proj*` still opens the file picker) — the common
# case is a bare `cd <TAB>`, and getting the compound case right
# would need real shell-syntax parsing, not a cheap prefix check.
_smarthistory_globcomplete_is_cd() {
    [[ "${LBUFFER%% *}" == "cd" ]]
}
# True iff the command being completed is `kill` — REQUIRES a
# trailing space after the command word (`kill `, not bare `kill`),
# so plain command-name completion (`kill` vs e.g. `killall`) still
# works normally when nothing has been typed after it yet. Unlike
# `_smarthistory_globcomplete_is_cd`, this does NOT require the
# trailing word to look glob-ish — PIDs have no glob concept, so
# `kill <TAB>` should open the process picker even with nothing (or
# plain non-glob text) typed after it. Same compound-command scope
# limitation as `_smarthistory_globcomplete_is_cd`: only a simple
# leading `kill` is recognized.
_smarthistory_globcomplete_is_kill() {
    [[ "$LBUFFER" == "kill "* ]]
}
# Tab handler for the glob-completion picker. Two independent
# triggers, checked in order:
#
#   1. `kill <TAB>` (see `_smarthistory_globcomplete_is_kill`) — ALWAYS
#      opens the process picker (`--pid-complete`), with whatever's
#      typed after `kill ` (possibly nothing) as the search filter.
#      No glob syntax required or interpreted.
#   2. A glob-looking trailing word (see `_smarthistory_globcomplete_word`)
#      — opens the file picker (`--glob-complete`), or the directory
#      picker (`--glob-complete-dir`) when the command is `cd`.
#
# Either path launches `smarthistory tui <flag> <pattern>` as a
# blocking subprocess, exactly like `_smarthistory_select` (`^R`)
# does for the main history picker: the TUI renders to stderr, only
# its final printed result hits stdout, so `$(...)` captures cleanly
# with no `zle -I`/`stty` dance needed. An empty result (Esc/Ctrl-C
# inside the picker) leaves `BUFFER` completely unmodified in both
# paths — we never write to it in that case. Neither trigger firing
# falls straight through to normal completion, so this is always
# safe to bind as the sole `^I` handler.
_smarthistory_globcomplete_accept() {
    local word result glob_flag
    if [[ "$_smarthistory_globcomplete_enabled" = "1" ]]; then
        if [[ -z "$RBUFFER" ]] && _smarthistory_globcomplete_is_kill; then
            # Replaces the ENTIRE argument portion after `kill `
            # (not just a trailing word) — the picker's returned PID
            # list is the full desired argument set, same as the
            # cd/file pickers replacing their whole matched glob word.
            result=$(smarthistory tui --pid-complete "${LBUFFER#kill }")
            if [[ -n "$result" ]]; then
                LBUFFER="kill ${result}"
            fi
            return
        fi
        if _smarthistory_globcomplete_word; then
            word="$REPLY"
            # `cd`'s argument is always a directory, never a file —
            # open the directory picker instead (`--glob-complete-dir`),
            # which shows only directory entries and has no
            # multi-select (you can only `cd` into one place). See
            # `_smarthistory_globcomplete_is_cd`.
            if _smarthistory_globcomplete_is_cd; then
                glob_flag="--glob-complete-dir"
            else
                glob_flag="--glob-complete"
            fi
            # NO stderr redirect here — unlike the data-fetching
            # `smarthistory search`/`config get` calls elsewhere in
            # this file, this subprocess is an interactive full-screen
            # TUI that draws to stderr specifically so `$(...)` can
            # capture its stdout result cleanly (see
            # `_smarthistory_select`/`^R`, the same pattern, also
            # un-redirected). Piping stderr to /dev/null would discard
            # the entire picker UI while the process stays alive
            # waiting for input — invisible, not actually hung, but
            # indistinguishable from a frozen shell.
            result=$(smarthistory tui "$glob_flag" "$word")
            if [[ -n "$result" ]]; then
                # `$word` is glob-detected precisely because it
                # contains `* ? [` — quoting it here is load-bearing,
                # not cosmetic: zsh's `%` suffix-removal treats an
                # UNQUOTED parameter as an active glob pattern, so
                # `${LBUFFER%$word}` would let `word`'s own `*` match
                # "zero or more characters" and strip too little (the
                # shortest-match semantics of `%` would find a
                # shorter satisfying suffix and leave the literal
                # trailing glob characters behind in `LBUFFER`).
                # Quoting `"$word"` inside the pattern position forces
                # a literal (non-glob) match instead — documented zsh
                # behavior, unlike bash where quoting doesn't affect
                # `%`/`##` pattern interpretation.
                LBUFFER="${LBUFFER%"${word}"}${result}"
            fi
            return
        fi
    fi
    zle expand-or-complete
}
zle -N _smarthistory_globcomplete_accept
# (Palette init runs further down, after
# `_smarthistory_color_to_hlspec` is defined — see the comment block
# marked "Resolved TUI palette" near `_smarthistory_strip_ansi`.)
# Whether the menu is currently drawn, the 0-based highlighted row,
# and the raw (still `\n`/`\r`-escaped, per the CLI's one-line-per-row
# convention) candidate commands for the current render.
typeset -g _smarthistory_dropdown_visible=0
typeset -g _smarthistory_dropdown_selected=0
# Set to 1 by an explicit dismissal (Esc, Ctrl-K) so the menu stays
# closed for the rest of this command line, even though the wrapped
# editing widgets keep firing `_smarthistory_dropdown_render` on every
# keystroke. Cleared back to 0 in `_smarthistory_precmd` — i.e. the
# suppression lasts exactly "until a new command line", matching every
# exit path (Enter, Ctrl-C abort, empty Enter) uniformly, since precmd
# runs before the next prompt regardless of how the previous line ended.
typeset -g _smarthistory_dropdown_suppressed=0
# Whether the user has actually navigated the menu (Up / Down) since
# it was last (re)painted with a new candidate set. Tab only commits
# `_smarthistory_dropdown_selected` into BUFFER when this is 1 — with
# no explicit choice, `_smarthistory_dropdown_selected` sits at its
# default 0 but nothing is highlighted and Tab falls through to plain
# completion. See `_smarthistory_dropdown_accept`.
typeset -g _smarthistory_dropdown_chosen=0
typeset -ga _smarthistory_dropdown_candidates
# `_smarthistory_dropdown_meta[i]` holds the trimmed `diff` (age,
# e.g. "5m", "2h", "3d") string for `_smarthistory_dropdown_candidates[i]`
# — the two arrays are built in lockstep by `_smarthistory_dropdown_render`
# and are always the same length. Only `_smarthistory_dropdown_paint`
# ever reads this array (to draw the right-aligned "last called"
# column). The commit/accept widgets (`_smarthistory_dropdown_commit`,
# `_smarthistory_reset_and_accept`, `_smarthistory_dropdown_run_first`)
# must keep reading ONLY `_smarthistory_dropdown_candidates` — that
# array holds bare command text and nothing else, so it can be
# unescaped straight into BUFFER without stripping anything back out.
typeset -ga _smarthistory_dropdown_meta
# `_smarthistory_dropdown_exit[i]` holds the trimmed `exit_code`
# string (e.g. "0", "1", "127") for `_smarthistory_dropdown_candidates[i]`
# — same lockstep-array contract as `_smarthistory_dropdown_meta`
# above, built by the same loop in `_smarthistory_dropdown_render`.
# `_smarthistory_dropdown_paint` draws it as a `+`/`x` marker (green/
# red via `_smarthistory_dropdown_hl_success`/`_hl_error`, the same
# specs the optional `dropdown.highlight` first-word validity check
# already uses) right after the row's selection marker. An empty
# string (the defensive "couldn't parse this row" fallback) draws no
# marker at all, same fail-soft convention as a missing `diff`.
typeset -ga _smarthistory_dropdown_exit
# `_smarthistory_dropdown_hl_spans[i]` holds the optional
# `dropdown.highlight` syntax-color spans for
# `_smarthistory_dropdown_candidates[i]`, as newline-joined
# `"start end fg=#rrggbb"` entries (see `_smarthistory_ansi_to_spans`)
# — empty string when highlighting is off or this row's `bat` output
# didn't round-trip to the exact candidate text. Built in lockstep
# with the two arrays above by `_smarthistory_dropdown_render`, read
# only by `_smarthistory_dropdown_paint`.
typeset -ga _smarthistory_dropdown_hl_spans
# For rows that are suggestions of `smarthistory complete` instead of
# history: the kind (`command`, `option`, `value`, `file`, `folder`; empty for
# history), what to show instead of the candidate, which is the whole
# resulting line, and `!` (dangerous), `+` (needs more), `/` (a folder) or
# `.`. Shorter than the candidates
# if there are no such rows after some index.
typeset -ga _smarthistory_dropdown_kinds
typeset -ga _smarthistory_dropdown_labels
typeset -ga _smarthistory_dropdown_abouts
typeset -ga _smarthistory_dropdown_flags
# The part of the line those suggestions were matched against.
typeset -g _smarthistory_dropdown_typed=""
# Session-wide cache of `bat` syntax-span output, keyed by the exact
# candidate command text. `bat`'s spawn + run is ~16ms of a ~21ms
# keystroke (the single largest cost in
# `_smarthistory_dropdown_render`), and a candidate's styling never
# changes within one shell session: the only inputs are the command
# text and `_smarthistory_dropdown_bat_theme`, both fixed by the time
# the palette is resolved at init. Caching across prompts — not just
# within one — is what makes this pay: the same command shows up in
# many different searches ("git status" matches "g", "gi", "git",
# "git s", …), so a per-keystroke cache missed most of the time while
# a session-wide one hits ~90% of bat calls.
#
# The value is the newline-joined span string for that candidate
# (same shape `_smarthistory_dropdown_hl_spans` holds), or the empty
# string when `bat` didn't round-trip the text byte-for-byte —
# caching that negative result too, since it's equally fixed for the
# session and re-running `bat` for it every keystroke is exactly the
# cost this cache exists to avoid.
typeset -gA _smarthistory_dropdown_hl_cache
# Reset on every source of this file. `typeset -gA` on an existing
# map leaves its contents untouched, and re-sourcing re-runs the
# palette block further down — which may resolve a different
# `_smarthistory_dropdown_bat_theme` (e.g. after toggling the TUI's
# color scheme and re-sourcing). Styled spans cached under the old
# theme must not survive into the new one, so drop them here, before
# that resolution runs. In a fresh shell this is a no-op.
_smarthistory_dropdown_hl_cache=()
# Bound on the map above. Dropping the whole map on overflow is an
# O(1) reset costing at most one extra `bat` call for the visible
# rows, versus the per-keystroke bookkeeping a real LRU would need.
typeset -gi _smarthistory_dropdown_hl_cache_max=4096

# Larger look-ahead pool for the "what usually comes next" predictions
# reached via Down once real history is exhausted (see
# `_smarthistory_try_activate_predictions` further down this file) —
# fetched once per activation and then paged through 3 at a time by
# `_smarthistory_prediction_walk_paint`, the same way
# `_smarthistory_history_walk_paint` pages through real history. Kept
# separate from `_smarthistory_dropdown_candidates` (which only ever
# holds the currently-VISIBLE 3-item window, shared with the generic
# dropdown paint) so continuing past that window reveals further,
# already-fetched predictions instead of wrapping back to the first
# one. `_smarthistory_prediction_index` is a 1-based RANK into this
# array (rank 1 = most probable) — the rank of the row the highlight
# currently sits on, not a window offset, since the box shows ranks
# in order top-to-bottom and the highlight moves row by row.
typeset -ga _smarthistory_prediction_lines
typeset -g _smarthistory_prediction_index=0

# Clear the menu (if any) and mark it not visible. Safe to call
# unconditionally (e.g. from precmd) even when nothing is showing.
_smarthistory_dropdown_clear() {
    _smarthistory_complete_cancel
    [[ -n "$POSTDISPLAY" ]] && POSTDISPLAY=""
    _smarthistory_prompt_box_hide
    # Also drop any `region_highlight` entries the box paint left
    # behind for the POSTDISPLAY region (offsets >= $#BUFFER).
    # Entries below that offset belong to $BUFFER itself (e.g. a
    # syntax-highlighting plugin's own region_highlight use) and
    # must be left untouched — see `_smarthistory_dropdown_hl_prune`.
    _smarthistory_dropdown_hl_prune
    _smarthistory_dropdown_visible=0
    _smarthistory_dropdown_chosen=0
    _smarthistory_walking_history=0
    _smarthistory_dropdown_active_kind=""
    _smarthistory_autosuggest_text=""
    _smarthistory_filter_off
}

# Convert `$1` plus `region_highlight`-style "start end spec" spans
# (`$3...`, offsets relative to a string `$2` characters before `$1`)
# into prompt-escaped text in REPLY: `%F{}`/`%K{}`/`%B`/`%U` per
# segment, literal `%` doubled. Follows zle's merge rule: a later
# colour-bearing spec replaces the whole fg/bg pair so far.
_smarthistory_hl_to_prompt() {
    local text=$1 off=$2
    shift 2
    local -a bps ss es specs parts
    local sp part seg fg bg out=""
    local -i a b i j bold ul n=$#text
    for sp in "$@"; do
        parts=(${=sp})
        a=$(( parts[1] - off )); b=$(( parts[2] - off ))
        (( b <= 0 )) && continue
        (( a < 0 )) && a=0
        ss+=($a); es+=($b); specs+=("${parts[3]}"); bps+=($a $b)
    done
    bps=(0 $n $bps)
    bps=(${(onu)bps})
    for (( i = 1; i < ${#bps}; i++ )); do
        a=${bps[i]}; b=${bps[i+1]}
        (( a >= n )) && break
        (( b > n )) && b=n
        fg="" bg="" bold=0 ul=0
        for (( j = 1; j <= ${#specs}; j++ )); do
            (( ss[j] <= a && es[j] >= b )) || continue
            [[ "${specs[j]}" == *(fg|bg)=* ]] && fg="" bg=""
            for part in ${(s:,:)specs[j]}; do
                case $part in
                    fg=*) fg=${part#fg=} ;;
                    bg=*) bg=${part#bg=} ;;
                    bold) bold=1 ;;
                    underline) ul=1 ;;
                    none) fg="" bg="" bold=0 ul=0 ;;
                esac
            done
        done
        seg=${text[a+1,b]}
        out+='%f%k%b%u'
        [[ -n "$fg" ]] && out+="%F{$fg}"
        [[ -n "$bg" ]] && out+="%K{$bg}"
        (( bold )) && out+='%B'
        (( ul )) && out+='%U'
        out+=${seg//\%/%%}
    done
    REPLY="$out%f%k%b%u"
}

# Prepend the box (`$1`, already prompt-escaped) to the user's prompt
# and mark it for redraw. With PROMPT_SUBST the box goes in by reference so `$`
# and backticks in recalled commands are never expanded.
_smarthistory_prompt_box_show() {
    if (( ! _smarthistory_prompt_boxed )); then
        _smarthistory_saved_prompt=$PROMPT
        _smarthistory_prompt_boxed=1
    fi
    _smarthistory_box_ps=$1
    if [[ -o prompt_subst ]]; then
        PROMPT='${_smarthistory_box_ps}'$'\n'"$_smarthistory_saved_prompt"
    else
        PROMPT="$_smarthistory_box_ps"$'\n'"$_smarthistory_saved_prompt"
    fi
    _smarthistory_box_prompt=$PROMPT
    # Immediate: show is always a paint's last step, so this is the
    # widget's only reset (a preceding hide only marked it dirty).
    _smarthistory_prompt_dirty=1
    _smarthistory_prompt_box_flush
}

# Undo `_smarthistory_prompt_box_show`. Only restores when PROMPT is
# still the one we set, so a theme that rebuilt PROMPT in its own
# precmd is never clobbered with the stale copy.
_smarthistory_prompt_box_hide() {
    (( _smarthistory_prompt_boxed )) || return 0
    _smarthistory_prompt_boxed=0
    [[ "$PROMPT" == "$_smarthistory_box_prompt" ]] && PROMPT=$_smarthistory_saved_prompt
    _smarthistory_box_ps=""
    _smarthistory_prompt_dirty=1
    return 0
}

# Apply a pending PROMPT change with ONE `zle reset-prompt`. Show/hide
# only mark it dirty because a widget often does both (clear, then
# repaint), and two reset-prompts in one widget move the cursor up
# twice — erasing that many lines of earlier terminal output. Runs from
# `zle-line-pre-redraw`, and explicitly before accept/abort (so the box
# is gone before the command's output starts) and before every `zle -M`
# (a reset deferred past a message eats a line and the message).
_smarthistory_prompt_box_flush() {
    (( _smarthistory_prompt_dirty )) || return 0
    _smarthistory_prompt_dirty=0
    zle && zle reset-prompt
    return 0
}

# Remove every `region_highlight` entry whose start offset falls
# in the POSTDISPLAY region (>= $#BUFFER) — i.e. every entry the
# box paint itself added — while leaving any entry that starts
# inside $BUFFER untouched. `region_highlight` is a shared zle
# array (zsh-syntax-highlighting and similar plugins also write to
# it for the command-buffer text), so this widget must never blank
# the whole array — only ever prune its own tail.
_smarthistory_dropdown_hl_prune() {
    (( ${#region_highlight} == 0 )) && return
    local base=$#BUFFER
    # `_entry` (the loop variable) and `_parts` are declared once,
    # before the loop, and only ever plain-assigned inside it — a
    # bare `local` re-declaration inside a loop body makes zsh
    # print the existing binding (`varname=value`) to stdout on
    # every iteration, which would leak into the user's terminal.
    local -a _kept _parts
    local _entry
    for _entry in "${region_highlight[@]}"; do
        _parts=(${=_entry})
        (( _parts[1] < base )) && _kept+=("$_entry")
    done
    region_highlight=("${_kept[@]}")
}

# Convert a CSS color name, 16-color terminal name, or `#rrggbb` /
# `0xrrggbb` hex string into a zle `region_highlight` colour spec
# (`<attr>=<index>` or `<attr>=#rrggbb`). Used by the palette-init
# block above to turn `smarthistory config get palette`'s
# `key=value` lines into specs the box-drawing paint appends to
# `region_highlight`.
#
# `$1` is the colour; optional `$2` names the cell half to paint —
# `fg` (the default, so every plain-colour call site is unchanged)
# or `bg`. The `bg` form exists for the selected-row band, whose
# fill comes from the palette's `selection` slot: that slot is a
# BACKGROUND colour everywhere else in the app (see
# docs/configuration.md's `tuicolor.selection` row and the TUI's
# `Theme::selection_color()`), so painting it as a foreground — what
# this widget did before the band existed — renders an almost
# invisible gutter glyph on any theme whose selection colour is
# close to its background.
#
# IMPORTANT: this deliberately does NOT return raw ANSI SGR bytes
# (`\x1b[36m` etc). `POSTDISPLAY` is plain buffer text as far as
# zle's redisplay engine is concerned — it does not interpret
# embedded escape sequences, it shows the literal ESC byte as
# `^[` (its usual "unprintable control character" rendering).
# The only way to color text in `BUFFER`/`POSTDISPLAY` is zle's
# own `region_highlight` array, whose offsets are measured across
# `$BUFFER` followed directly by `$POSTDISPLAY` (see zshzle(1)).
# That's why the box paint below builds `region_highlight` entries
# instead of splicing SGR codes into the string.
#
# Recognized inputs (case-insensitive):
#   * The 8 standard ANSI names: black / red / green / yellow /
#     blue / magenta / cyan / white
#   * The 8 bright variants: gray (alias for grey), darkgray,
#     lightred, lightgreen, lightyellow, lightblue, lightmagenta,
#     lightcyan
#   * `#rrggbb` and `0xrrggbb` hex (truecolor, `fg=#rrggbb`)
#   * `reset` → empty (no highlight spec needed; region_highlight
#     entries are scoped by start/end, not by an explicit reset)
# Anything else (a typo, an unknown CSS name, a malformed hex)
# returns the empty string so the caller falls through to its
# default — a fail-soft policy that matches the rest of init.zsh
# (a bad palette must not break the dropdown).
#
# Truecolor output is `fg=#rrggbb` / `bg=#rrggbb`, zle's truecolor
# extension to the `region_highlight` / `zle_highlight` spec syntax
# (zsh 5.8+), supported by every modern terminal (kitty, alacritty,
# wezterm, iTerm2, gnome-terminal, …). 256-color fallback is
# intentionally not emitted — a terminal that can read `#rrggbb`
# from the user via the config file can also read it back as
# truecolor.
_smarthistory_color_to_hlspec() {
    local raw=${1:l}  # lowercase, mirrors the Rust resolve_color behavior
    # Which half of the cell this colour paints. Any value other
    # than the literal `bg` keeps the historical foreground
    # behavior, so a future caller passing a typo can't silently
    # turn a foreground colour into a background one.
    local attr=fg
    [[ "$2" == "bg" ]] && attr=bg
    # Strip leading whitespace.
    raw=${raw## }
    raw=${raw%% }
    case "$raw" in
        # Standard ANSI foreground indices (0-7), matching SGR 30-37.
        black)   print -n -- "${attr}=0" ;;
        red)     print -n -- "${attr}=1" ;;
        green)   print -n -- "${attr}=2" ;;
        yellow)  print -n -- "${attr}=3" ;;
        blue)    print -n -- "${attr}=4" ;;
        magenta) print -n -- "${attr}=5" ;;
        cyan)    print -n -- "${attr}=6" ;;
        white)   print -n -- "${attr}=7" ;;
        # Bright variants (indices 8-15, matching SGR 90-97;
        # `gray` is the alias for the default "no bold" gray,
        # `darkgray` is the explicit version — same index, kept
        # as separate names so a user reading the source can map
        # `tuicolor.dim=gray` to the palette index without
        # surprise).
        gray|darkgray|darkgrey) print -n -- "${attr}=8" ;;
        lightred)     print -n -- "${attr}=9" ;;
        lightgreen)   print -n -- "${attr}=10" ;;
        lightyellow)  print -n -- "${attr}=11" ;;
        lightblue)    print -n -- "${attr}=12" ;;
        lightmagenta) print -n -- "${attr}=13" ;;
        lightcyan)    print -n -- "${attr}=14" ;;
        # `reset` needs no spec of its own under region_highlight
        # (kept here for symmetry with the Rust `color_to_css`
        # round-trip — not currently emitted by the widget).
        reset) print -n -- "" ;;
        # Truecolor hex: `#rrggbb` and `0xrrggbb`. The two forms
        # differ by 2 chars (`#` vs `0x`), so a fixed offset is
        # cleaner than re-globbing.
        '#'*|0x*)
            local hex
            if [[ "$raw" == '#'* ]]; then
                hex=${raw[2,-1]}
            else
                hex=${raw[3,-1]}
            fi
            # 6-char hex exactly — anything else is malformed
            # and we fall through to the empty string.
            if [[ "$hex" == [0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f] ]]; then
                print -n -- "${attr}=#${hex}"
            else
                # Malformed hex — fail soft.
                print -n -- ""
            fi
            ;;
        # Unknown name — fail soft.
        *) print -n -- "" ;;
    esac
}

# Strip ANSI CSI / SGR escape sequences from a string and return the
# visible-character length (i.e. the number of columns the string
# actually occupies on screen). Used by the width math in
# `_smarthistory_dropdown_paint` so embedded SGR codes (once the CLI
# starts emitting them — see the `search --ansi=full` flag) don't
# desync the box's `-` border, the row right-pad, and the
# `interior_max` truncation. The implementation recognises the common
# SGR form (`ESC [ … m`) and skips the parameter + final byte; other
# CSI families (cursor movement, erase-in-line, …) are ignored too
# because we only ever embed SGR codes — but the parser is forgiving
# in case the CLI ever emits a stray `\x1b[K` or similar.
#
# Uses zsh's `EXTENDED_GLOB` (enabled per-call via `setopt
# LOCAL_OPTIONS`) because the bare-glob form of `${var//PAT/REPL}`
# treats `[0-9;?]` as a glob character class, then chokes on the
# unquoted `?` (or — worse — silently matches too much) once you
# add a `*` or `#` after it. Under EXTENDED_GLOB the `#` is the
# "zero-or-more of preceding" quantifier (the analog of regex
# `*`), so `[0-9;?]#[a-zA-Z]` means "one char from {digit, ;, ?},
# repeated zero or more times, then one alpha" — which is exactly
# what an SGR parameter string looks like (`1m`, `38;5;208m`, `0m`).
# `LOCAL_OPTIONS` confines the option to the function so a parent
# shell that has `NO_EXTENDED_GLOB` set isn't affected.
#
# The visible length is returned via the `REPLY` parameter (the
# standard zsh convention for "this function's output is in
# `REPLY`") rather than printed to stdout. The earlier
# implementation used `print -n -- $#stripped` which works fine in
# `local x=$(…)` contexts but is fragile: a single missed capture
# (a stray context, an interactive session with the function called
# outside a command substitution, a debug hook that intercepts
# stdout, etc.) leaks the digit string into the terminal as
# visible noise. The widget was suffering from exactly that bug —
# the user typed `g` and saw `row_visible=5` and `row='  [g]'`
# printed as text alongside the box. Using `REPLY` makes the
# function a pure parameter-mutator, so it can't possibly leak.
_smarthistory_strip_ansi() {
    setopt LOCAL_OPTIONS EXTENDED_GLOB
    local stripped=${1//$'\x1b'\[[0-9;?]#[a-zA-Z]/}
    REPLY=$#stripped
}

# Parse one `bat --color=always`-highlighted line into plain text plus
# `region_highlight`-shaped color spans, for the optional
# `dropdown.highlight` feature. `bat` wraps each token as
# `ESC[38;2;R;G;Bm<text>ESC[0m` (24-bit truecolor foreground, no
# nesting observed in practice) — this walks the string, opening a
# span on a `38;2;R;G;B` code and closing it on the next escape of any
# kind (a `0` reset in the common case; any other SGR code the user's
# `bat` theme might emit, e.g. bold, closes it too rather than being
# tracked — a deliberate v1 simplification: worst case a token loses
# its color, nothing corrupts).
#
# `$1` is the ANSI-colored line. `$2` is the NAME of an array
# variable in the caller's scope to fill with `"start end fg=#rrggbb"`
# spans (0-based character offsets into the PLAIN text, matching
# `region_highlight`'s own convention and `_smarthistory_dropdown_paint`'s
# `_hl` array) — same indirect-array-by-name convention
# `_smarthistory_register_hook` uses elsewhere in this file. The
# plain (ANSI-stripped) text is returned via `REPLY`, standard
# convention for this file — and must come out byte-identical to what
# `_smarthistory_strip_ansi` would produce from the same input, since
# that plain text is what actually gets drawn.
_smarthistory_ansi_to_spans() {
    local remaining=$1
    local out_array_name=$2
    local out="" span_color="" code pre rest
    local -i span_open=0 span_start=0
    local -a spans=() rgb
    while [[ -n "$remaining" ]]; do
        if [[ "$remaining" == *$'\x1b'* ]]; then
            # Everything up to (not including) the next ESC byte is
            # plain text — the same anchored-glob-strip style
            # `_smarthistory_strip_ansi` above already uses for this
            # exact family of pattern, rather than `=~`/backreference
            # matching (POSIX ERE's handling of a backslash before a
            # metacharacter like `[` is unspecified — that's what
            # broke an earlier regex-based version of this function).
            pre="${remaining%%$'\x1b'*}"
            out+="$pre"
            rest="${remaining[$#pre+1,-1]}"  # from the ESC byte onward
            if [[ "$rest" == $'\x1b'\[*m* ]]; then
                rest="${rest#$'\x1b'\[}"
                code="${rest%%m*}"
                remaining="${rest#${code}m}"
                if [[ "$code" == 38\;2\;[0-9]*\;[0-9]*\;[0-9]* ]]; then
                    rgb=(${(s:;:)code})
                    if (( span_open )); then
                        (( $#out > span_start )) && spans+=("$span_start $#out $span_color")
                    fi
                    span_color=$(printf 'fg=#%02x%02x%02x' "$rgb[3]" "$rgb[4]" "$rgb[5]")
                    span_start=$#out
                    span_open=1
                else
                    if (( span_open )); then
                        (( $#out > span_start )) && spans+=("$span_start $#out $span_color")
                        span_open=0
                    fi
                fi
            else
                # A lone ESC not followed by a well-formed `...m`
                # SGR sequence — shouldn't happen with `bat`'s
                # output, but treat the byte as plain text rather
                # than looping forever on it.
                out+=$'\x1b'
                remaining="${rest[2,-1]}"
            fi
        else
            out+="$remaining"
            remaining=""
        fi
    done
    if (( span_open )); then
        (( $#out > span_start )) && spans+=("$span_start $#out $span_color")
    fi
    REPLY="$out"
    eval "${out_array_name}=(\"\${spans[@]}\")"
}

# Resolve a candidate's first word to `_smarthistory_dropdown_hl_success`
# (an alias, function, builtin, a command on `$PATH`, or a common zsh
# reserved word — `if`/`for`/`while`/`case`/`{`/`sudo`/… — that a
# lexical-only highlighter like `bat` has no way to validate) or
# `_smarthistory_dropdown_hl_error` 
# Result via `REPLY`.
_smarthistory_command_validity_hlspec() {
    local word=$1
    case "$word" in
        if|then|else|elif|fi|for|while|until|do|done|case|esac|select|\
        function|time|coproc|repeat|'{'|'}'|'('|')'|sudo|env|command|exec|\
        builtin|noglob|nocorrect)
            REPLY=$_smarthistory_dropdown_hl_success
            return
            ;;
    esac
    if (( ${+aliases[(e)$word]} )) || (( ${+galiases[(e)$word]} )) \
        || (( ${+functions[(e)$word]} )) || (( ${+builtins[(e)$word]} )) \
        || (( ${+commands[(e)$word]} )) || whence -p -- "$word" >/dev/null 2>&1; then
        REPLY=$_smarthistory_dropdown_hl_success
    else
        REPLY=$_smarthistory_dropdown_hl_error
    fi
}

# ---- Resolved TUI palette (one-shot at init) ----
#
# Read the same `tuicolor.*` block the TUI uses to draw its chrome
# — with the active theme's overrides applied — so the dropdown
# box borders and selection gutter match the user's actual TUI
# theme (e.g. a `theme.dark=gruvbox` user sees orange borders,
# not the hardcoded defaults). One `smarthistory config get
# palette` call per shell startup; the user can `exec zsh` (or
# restart the terminal) to pick up theme changes from the TUI
# after a `Ctrl-N` theme cycle, same as every other cached
# setting in this file. Per-keystroke palette re-reads would add
# a subprocess to every typed character when the dropdown is
# visible — not worth it.
#
# The values land in these `region_highlight` spec strings:
#   _smarthistory_dropdown_hl_accent   — box corners, top/bottom border, unselected-row gutter
#   _smarthistory_dropdown_hl_sel_bg   — selected-row band BACKGROUND (the `selection` slot)
#   _smarthistory_dropdown_hl_sel_fg   — selected-row band FOREGROUND (the `fg` slot)
#   _smarthistory_dropdown_hl_warning  — same slots as `_hl_accent`, used instead of it for
#                                         the prediction box specifically (see
#                                         `_smarthistory_dropdown_active_kind`)
# (no trailing "reset" string is needed — region_highlight entries
# are scoped by explicit start/end offsets, so there's nothing to
# bleed into the next region the way a raw SGR code can.)
#
# The selected-row band is a *pair* because `tuicolor.selection` is a
# background colour (docs/configuration.md; the TUI paints it via
# `Theme::selection_color()` as a row background) and the text drawn
# on top of it needs an explicit foreground to stay readable. The two
# are emitted as one combined `fg=…,bg=…` entry per painted span —
# see `band_spec` in `_smarthistory_dropdown_paint` for why they
# can't simply be two overlapping entries.
#
# Defaults (accent=cyan, selection=blue, fg=white) match the TUI's
# built-in palette and `resolved_palette`'s own fallbacks, so a
# first-run install (no config file) gets a colored dropdown out of
# the box. Any unparseable value from the CLI is silently replaced
# with the default — same fail-soft policy the rest of this file
# uses.
#
# This block runs at init.zsh *source* time (after the
# dropdown-enabled gating block above and after both helpers,
# `_smarthistory_color_to_hlspec` and `_smarthistory_strip_ansi`,
# are defined). When the dropdown is disabled, none of this
# matters — the specs are set but never consulted by any paint
# call (the dropdown widget is registered in the `if` block
# above).
typeset -g _smarthistory_dropdown_hl_accent="fg=6"  # cyan fallback
typeset -g _smarthistory_dropdown_hl_sel_bg="bg=4"  # blue fallback
typeset -g _smarthistory_dropdown_hl_sel_fg="fg=7"  # white fallback
# Border/corner/gutter color for the prediction box specifically
# (`_smarthistory_dropdown_active_kind == "predict"`) — swapped in for
# `_smarthistory_dropdown_hl_accent` by `_smarthistory_dropdown_paint`
# so a "what usually comes next" guess is visually distinct from the
# real-history box's normal theme-accent border at a glance, same
# `tuicolor.warning` slot the TUI itself uses for "this isn't a fact,
# it's a hint" chrome.
typeset -g _smarthistory_dropdown_hl_warning="fg=3"  # yellow fallback
# Used by the optional `dropdown.highlight` syntax-highlighting
# feature (see `_smarthistory_command_validity_hlspec` below) to mark
# a candidate's first word as a resolvable command (green) or not
# (red) — same green/red convention as `tuicolor.success`/
# `tuicolor.error` elsewhere in the app.
typeset -g _smarthistory_dropdown_hl_success="fg=2"  # green fallback
typeset -g _smarthistory_dropdown_hl_error="fg=1"    # red fallback
# Ghost-text color for the currently-highlighted candidate's
# not-yet-typed remainder (see the shadow-text block in
# `_smarthistory_dropdown_paint`) — same `tuicolor.dim` slot the TUI
# itself uses for secondary/de-emphasized text, and the same visual
# convention zsh-autosuggestions uses for its own suggestion text.
typeset -g _smarthistory_dropdown_hl_dim="fg=8"  # bright-black/gray fallback
# Background behind the list for `dropdown.panel=tint`. Empty without a
# theme that has RGB colors: `config get palette` then has no `panel`.
typeset -g _smarthistory_dropdown_hl_panel=""
# Backgrounds of the marker on the selected row that says what Enter does:
# usually, and for a dangerous row. Also only with RGB colors.
typeset -g _smarthistory_dropdown_hl_action=""
typeset -g _smarthistory_dropdown_hl_caution=""
# `bat --theme` argument for the `dropdown.highlight` feature —
# "dark" or "light", matching `bg`'s perceived brightness the exact
# way `highlight_with_bat`'s `bat_theme_arg()` does (Rust side, used
# for the `$`/`&`/`,` preview panes and `smart-open.default=bat`), so
# the dropdown's syntax colors read correctly against the same
# background the rest of the app already assumes. Defaults to "dark"
# — same "matches the TUI's default active scheme" convention as
# `smarthistory config get palette`'s own scheme default.
typeset -g _smarthistory_dropdown_bat_theme="dark"

# Detect whether the terminal advertises color support at all.
# `region_highlight` entries are converted to real terminal escape
# sequences by zle's own redisplay engine (not by us), so this is
# no longer a defense against raw ESC bytes leaking out as literal
# text — that failure mode is exactly what moving to
# `region_highlight` (see `_smarthistory_color_to_hlspec` above)
# fixes. This check just avoids asking zle to color a genuinely
# colorless terminal, so the widget falls back to plain Unicode
# box characters there.
#
# Detection is best-effort: we check the standard curses/terminfo
# `colors` capability (a small number = no color) AND look for
# the `RGB` terminfo capability (which 24-bit-color terminals
# advertise). The `COLORTERM=truecolor` env var is a strong
# positive signal too. Any one of these being true is enough to
# trust that the terminal can render color; otherwise we disable
# coloring entirely.
#
# `tput` is a loadable zsh module via `zmodload zsh/terminfo`,
# but the binary isn't guaranteed to be on $PATH inside a
# non-interactive `smarthistory init zsh` source — so the
# checks are wrapped in `(( $+commands[tput] ))` guards and
# fall through to the conservative answer (no color) when the
# binary is missing.
typeset -g _smarthistory_dropdown_color_ok=0
if [[ -n "$COLORTERM" && "$COLORTERM" == *"color"* ]]; then
    _smarthistory_dropdown_color_ok=1
elif (( $+commands[tput] )); then
    # `tput colors` returns the number of colors the terminal
    # advertises. Anything >= 8 means basic ANSI color works.
    # For 24-bit color we additionally check `tput RGB`, which
    # returns the RGB strings if supported.
    local _tput_colors
    _tput_colors=$(tput colors 2>/dev/null)
    if [[ -n "$_tput_colors" && "$_tput_colors" -ge 8 ]]; then
        # `tput RGB` returns a non-empty string iff the
        # terminal supports 24-bit color via the standard
        # SGR form. False negatives are possible on
        # terminals that support truecolor but don't expose
        # it through terminfo; the COLORTERM check above
        # catches those.
        if tput RGB 2>/dev/null | grep -q .; then
            _smarthistory_dropdown_color_ok=1
        else
            # 8/16-color terminal without explicit truecolor
            # support. Still safe to ask zle for basic ANSI
            # colors — accept it.
            _smarthistory_dropdown_color_ok=1
        fi
    fi
fi
# If color isn't OK, blank out the highlight specs so the paint
# function appends no `region_highlight` entries at all (the plain
# Unicode box chars are still drawn, just without color).
if (( _smarthistory_dropdown_color_ok == 0 )); then
    _smarthistory_dropdown_hl_accent=""
    _smarthistory_dropdown_hl_sel_bg=""
    _smarthistory_dropdown_hl_sel_fg=""
    _smarthistory_dropdown_hl_success=""
    _smarthistory_dropdown_hl_error=""
    _smarthistory_dropdown_hl_dim=""
    _smarthistory_dropdown_hl_warning=""
fi
if [[ "$_smarthistory_dropdown_enabled" = "1" ]]; then
    # Disable `xtrace` for the palette-init block too — see
    # `_smarthistory_dropdown_paint` for the rationale. The
    # `smarthistory config get palette` subprocess call, the
    # `_smarthistory_dropdown_palette_raw` capture, and the
    # loop body below would otherwise dump a wall of trace
    # noise into the user's terminal at shell startup. Same
    # save/restore dance as the paint function — restoring on
    # the way out so a user with `set -x` enabled in their
    # .zshrc keeps it enabled after init.
    local _sm_dropdown_xtrace_was=$options[xtrace]
    setopt NO_XTRACE
    _smarthistory_dropdown_palette_raw=$(_smarthistory_run config get palette 2>/dev/null)
    # The CLI emits one `key=value` line per `tuicolor.*` slot. A
    # failure (binary missing, corrupt config, permission denied)
    # leaves `_palette_raw` empty; we then skip the loop and the
    # defaults above stand. No `setopt ERR_EXIT` here — a bad
    # palette read must not break the rest of init.zsh.
    if [[ -n "$_smarthistory_dropdown_palette_raw" ]]; then
        local _smarthistory_dropdown_palette_key _smarthistory_dropdown_palette_value
        while IFS='=' read -r _smarthistory_dropdown_palette_key _smarthistory_dropdown_palette_value; do
            # Strip stray whitespace from each side; the CLI
            # doesn't emit spaces, but a hand-edited session file
            # or a future formatting change could.
            _smarthistory_dropdown_palette_key=${_smarthistory_dropdown_palette_key// /}
            _smarthistory_dropdown_palette_value=${_smarthistory_dropdown_palette_value## }
            _smarthistory_dropdown_palette_value=${_smarthistory_dropdown_palette_value%% }
            case "$_smarthistory_dropdown_palette_key" in
                accent)
                    local _hlspec=$(_smarthistory_color_to_hlspec "$_smarthistory_dropdown_palette_value")
                    [[ -n "$_hlspec" ]] && _smarthistory_dropdown_hl_accent=$_hlspec
                    unset _hlspec
                    ;;
                selection)
                    # `selection` is the band's BACKGROUND; `fg` is
                    # the text colour drawn on top of it. See the
                    # `_smarthistory_dropdown_hl_sel_bg` declaration
                    # for why the pair is needed.
                    local _hlspec=$(_smarthistory_color_to_hlspec "$_smarthistory_dropdown_palette_value" bg)
                    [[ -n "$_hlspec" ]] && _smarthistory_dropdown_hl_sel_bg=$_hlspec
                    unset _hlspec
                    ;;
                success)
                    local _hlspec=$(_smarthistory_color_to_hlspec "$_smarthistory_dropdown_palette_value")
                    [[ -n "$_hlspec" ]] && _smarthistory_dropdown_hl_success=$_hlspec
                    unset _hlspec
                    ;;
                error)
                    local _hlspec=$(_smarthistory_color_to_hlspec "$_smarthistory_dropdown_palette_value")
                    [[ -n "$_hlspec" ]] && _smarthistory_dropdown_hl_error=$_hlspec
                    unset _hlspec
                    ;;
                warning)
                    local _hlspec=$(_smarthistory_color_to_hlspec "$_smarthistory_dropdown_palette_value")
                    [[ -n "$_hlspec" ]] && _smarthistory_dropdown_hl_warning=$_hlspec
                    unset _hlspec
                    ;;
                dim)
                    local _hlspec=$(_smarthistory_color_to_hlspec "$_smarthistory_dropdown_palette_value")
                    [[ -n "$_hlspec" ]] && _smarthistory_dropdown_hl_dim=$_hlspec
                    unset _hlspec
                    ;;
                panel)
                    [[ "$_smarthistory_dropdown_panel" == "tint" ]] && (( _smarthistory_dropdown_color_ok )) \
                        && _smarthistory_dropdown_hl_panel=$(_smarthistory_color_to_hlspec "$_smarthistory_dropdown_palette_value" bg)
                    ;;
                action)
                    (( _smarthistory_dropdown_color_ok )) \
                        && _smarthistory_dropdown_hl_action=$(_smarthistory_color_to_hlspec "$_smarthistory_dropdown_palette_value" bg)
                    ;;
                caution)
                    (( _smarthistory_dropdown_color_ok )) \
                        && _smarthistory_dropdown_hl_caution=$(_smarthistory_color_to_hlspec "$_smarthistory_dropdown_palette_value" bg)
                    ;;
                fg)
                    # Text colour for the selected-row band. Comes
                    # from the theme's own `fg` so the band stays
                    # readable on light themes too (a hardcoded white
                    # foreground would vanish against a light
                    # `selection` background).
                    local _hlspec=$(_smarthistory_color_to_hlspec "$_smarthistory_dropdown_palette_value")
                    [[ -n "$_hlspec" ]] && _smarthistory_dropdown_hl_sel_fg=$_hlspec
                    unset _hlspec
                    ;;
                bg)
                    # `resolved_palette` emits `bg` as `#rrggbb` when
                    # a built-in theme is active, but falls back to
                    # the hardcoded `Palette::builtin()` default
                    # (currently the named color `black`) when no
                    # theme is selected — handle both forms, same as
                    # `_smarthistory_color_to_hlspec` does for the
                    # other palette slots. Named form is checked
                    # against the exact same "light" name list
                    # `is_color_light` uses on the Rust side (White,
                    # the six Light* colors, and Gray); hex form uses
                    # the same ITU-R BT.601 perceived-brightness
                    # formula, light when > 127.
                    case "${_smarthistory_dropdown_palette_value:l}" in
                        '#'[0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F][0-9a-fA-F])
                            local _sm_bg_hex=${_smarthistory_dropdown_palette_value#'#'}
                            local -i _sm_bg_r=16#${_sm_bg_hex[1,2]}
                            local -i _sm_bg_g=16#${_sm_bg_hex[3,4]}
                            local -i _sm_bg_b=16#${_sm_bg_hex[5,6]}
                            local -i _sm_bg_brightness=$(( (_sm_bg_r * 299 + _sm_bg_g * 587 + _sm_bg_b * 114) / 1000 ))
                            (( _sm_bg_brightness > 127 )) && _smarthistory_dropdown_bat_theme="light" || _smarthistory_dropdown_bat_theme="dark"
                            unset _sm_bg_hex _sm_bg_r _sm_bg_g _sm_bg_b _sm_bg_brightness
                            ;;
                        white|lightred|lightgreen|lightyellow|lightblue|lightmagenta|lightcyan|gray|grey)
                            _smarthistory_dropdown_bat_theme="light"
                            ;;
                        *)
                            _smarthistory_dropdown_bat_theme="dark"
                            ;;
                    esac
                    ;;
                # All other slots (highlight, info, badgefg, listbg,
                # …) are currently unused by the dropdown widget.
                # Reading them anyway keeps the call site identical
                # to the TUI's palette resolution; a future widget
                # addition just needs a new case arm.
                *) ;;
            esac
        done <<< "$_smarthistory_dropdown_palette_raw"
        unset _smarthistory_dropdown_palette_key _smarthistory_dropdown_palette_value
    fi
    unset _smarthistory_dropdown_palette_raw
    [[ "$_sm_dropdown_xtrace_was" == "on" ]] && setopt XTRACE
    unset _sm_dropdown_xtrace_was
fi

# Shadow/ghost text: when a candidate is actually highlighted
# (`chosen == 1`, i.e. the user has navigated to a specific row
# via Up/Down rather than just seeing the fresh
# unhighlighted box), show its not-yet-typed remainder inline
# right after the cursor, dimmed — the same POSTDISPLAY mechanism
# and visual convention zsh-autosuggestions itself uses, so it
# reads as a live preview of what accepting this candidate would
# produce (Right-arrow / Ctrl-E / Enter already commit exactly
# this text via `_smarthistory_dropdown_commit`, unchanged by
# this feature — it's purely an additional rendering, not a new
# accept path). `\n`/`\r` are marker-substituted the same
# way candidate rows already are (`; `), so a multi-line
# candidate's ghost text can't desync the box's own
# newline-counted layout that follows it in `out`.
#
# With `autosuggest.enabled=on` and no row highlighted, the ghost
# text is the autosuggestion instead: the first candidate that
# extends the typed line (`_smarthistory_autosuggest_pick`), which
# Right / Ctrl-E / End / Alt-F then accept (see
# `_smarthistory_autosuggest_accept`). Never on an empty line.
# Sets REPLY to the text, empty for none.
_smarthistory_dropdown_ghost() {
    local _sm_ghost_text=""
    if (( _smarthistory_dropdown_chosen == 1 )); then
        local _sm_ghost_raw=${_smarthistory_dropdown_candidates[$((_smarthistory_dropdown_selected+1))]}
        _smarthistory_unescape "$_sm_ghost_raw"
        local _sm_ghost_full=$REPLY
        _sm_ghost_full=${_sm_ghost_full//$'\n'/'; '}
        _sm_ghost_full=${_sm_ghost_full//$'\r'/}
        if [[ "$_sm_ghost_full" == "$BUFFER"* ]]; then
            _sm_ghost_text=${_sm_ghost_full#$BUFFER}
        fi
    elif [[ "$_smarthistory_autosuggest_enabled" = "1" ]] && (( $#BUFFER > 0 && ! _smarthistory_filtering )) \
        && _smarthistory_autosuggest_pick "${_smarthistory_dropdown_candidates[@]}"; then
        _sm_ghost_text=$REPLY
        _smarthistory_autosuggest_text=$REPLY
    fi
    REPLY=$_sm_ghost_text
}

# Splice the collected spans into `region_highlight`, shifted by
# `$#BUFFER` (POSTDISPLAY starts right after BUFFER — see
# zshzle(1) on region_highlight offsets). Prune this widget's
# own previous entries first so repainting doesn't accumulate
# stale spans; entries belonging to $BUFFER itself (e.g. a
# syntax-highlighting plugin's own region_highlight use) are
# never touched — see `_smarthistory_dropdown_hl_prune`.
#
# Works on the caller's `out` (the text after the cursor) and `_hl` (its
# spans, as "start end spec").
_smarthistory_dropdown_splice() {
    local -a _parts
    local _entry
    (( _smarthistory_filtering )) && _smarthistory_filter_line
    # `dropdown.historyposition=above`: the history box goes into the
    # prompt instead; POSTDISPLAY keeps only the (ghost-text) first line.
    if (( _smarthistory_history_above )) && [[ "$_smarthistory_dropdown_active_kind" == "history" ]]; then
        local _sm_ghost_line=${out%%$'\n'*}
        _smarthistory_hl_to_prompt "${out#*$'\n'}" $(( $#_sm_ghost_line + 1 )) "${_hl[@]}"
        _smarthistory_prompt_box_show "$REPLY"
        out=$_sm_ghost_line
        _hl=()
    else
        _smarthistory_prompt_box_hide
    fi
    _smarthistory_dropdown_hl_prune
    if (( ${#_hl} > 0 )); then
        local base=$#BUFFER
        for _entry in "${_hl[@]}"; do
            _parts=(${=_entry})
            region_highlight+=("$((base + _parts[1])) $((base + _parts[2])) ${_parts[3]}")
        done
    fi
    POSTDISPLAY="$out"
}

# The most rows the live dropdown shows, in REPLY.
_smarthistory_dropdown_rows() {
    REPLY=$_smarthistory_dropdown_limit
    # Half the screen, but at least 8 rows.
    [[ "$REPLY" == "auto" ]] && REPLY=$(( LINES / 2 > 8 ? LINES / 2 : 8 ))
}

# Ask for the arguments that fit the line and append them to the
# candidates, up to `$1` rows. Only once there is a command and a space:
# before that, history is the better source.
_smarthistory_complete_fetch() {
    (( _smarthistory_complete_enabled && $1 > 0 )) || return 0
    [[ "$LBUFFER" == *[^[:space:]][[:space:]]* ]] || return 0
    local -a args=(--line "$LBUFFER" --limit "$1" $_smarthistory_complete_order) words lines fields
    # The command word after the last separator, if it is an alias.
    words=(${(z)LBUFFER})
    local -i at=${words[(I)(;|\||\|\||\|&|&|&&|\()]}
    local name=${words[at+1]}
    [[ -n "$name" && -n "${aliases[$name]}" ]] && args+=(--alias "$name=${aliases[$name]}")
    _smarthistory_server_nowait=1 _smarthistory_capture complete "${args[@]}" --live "$_smarthistory_complete_live"
    [[ -n "$REPLY" ]] || return 0
    lines=("${(@f)REPLY}")
    _smarthistory_dropdown_typed=${lines[1]%$'\t'*}
    [[ "$lines[1]" == *$'\t1' ]] && _smarthistory_complete_todo=("${args[@]}" --live run)
    local line
    for line in "${(@)lines[2,-1]}"; do
        fields=("${(@ps:\t:)line}")
        (( $#fields == 5 )) || continue
        # The same command can already be there from history.
        (( ${_smarthistory_dropdown_candidates[(Ie)$fields[5]]} )) && continue
        _smarthistory_dropdown_candidates+=("$fields[5]")
        at=${#_smarthistory_dropdown_candidates}
        _smarthistory_dropdown_kinds[at]=$fields[1]
        _smarthistory_dropdown_flags[at]=$fields[2]
        _smarthistory_dropdown_labels[at]=$fields[3]
        _smarthistory_dropdown_abouts[at]=$fields[4]
    done
}

# Get the values that take longer without holding up the keys: send the
# request and let zle call the widget below when the answer is there.
_smarthistory_complete_later() {
    (( $#_smarthistory_complete_todo )) || return 0
    _smarthistory_complete_cancel
    _smarthistory_server_send complete "${_smarthistory_complete_todo[@]}" || return 0
    _smarthistory_complete_fd=$_smarthistory_server_fd
    _smarthistory_complete_line=$BUFFER
    zle -F -w $_smarthistory_complete_fd _smarthistory_complete_arrived
}
# Stop waiting. The server still finishes, for the next time.
_smarthistory_complete_cancel() {
    local -i fd=_smarthistory_complete_fd
    (( fd )) || return 0
    _smarthistory_complete_fd=0
    zle && zle -F $fd
    exec {fd}>&-
}
_smarthistory_complete_arrived() {
    local -i fd=_smarthistory_complete_fd
    (( fd && fd == $1 )) || { zle -F $1; return 0 }
    _smarthistory_complete_fd=0
    zle -F $fd
    _smarthistory_server_receive $fd 1
    # The answer is in the server's cache now, so draw the list again,
    # unless the line or the list is no longer the one it was for.
    [[ "$BUFFER" == "$_smarthistory_complete_line" ]] || return 0
    (( _smarthistory_walking_history )) && return 0
    local chosen="" top=$_smarthistory_dropdown_top
    (( _smarthistory_dropdown_visible && _smarthistory_dropdown_chosen )) \
        && chosen=${_smarthistory_dropdown_candidates[_smarthistory_dropdown_selected+1]}
    local _smarthistory_complete_final=1
    _smarthistory_dropdown_render
    # Keep the selected row selected, wherever it is now.
    local -i at=0
    [[ -n "$chosen" ]] && at=${_smarthistory_dropdown_candidates[(Ie)$chosen]}
    if (( at && _smarthistory_dropdown_visible )); then
        _smarthistory_dropdown_selected=$(( at - 1 ))
        _smarthistory_dropdown_chosen=1
        _smarthistory_dropdown_top=$top
        _smarthistory_dropdown_paint
    fi
    zle -R
}
zle -N _smarthistory_complete_arrived

# Filter the arguments by a part of their name or description (Ctrl-F).
#
# What is typed goes into `_smarthistory_filter` instead of the command
# line. For that the filter has a keymap of its own, which also leaves the
# usual meaning of every key alone, Ctrl-R's included. Everything that
# closes the list ends the filter too, in `_smarthistory_dropdown_clear`.
_smarthistory_filter_start() {
    # Only at the end of the line, where Ctrl-F has nothing else to do.
    if [[ $CURSOR -ne $#BUFFER && "$KEYS" == $'\C-f' ]]; then
        zle forward-char
        return
    fi
    if [[ $CURSOR -ne $#BUFFER || "$BUFFER" == [[:space:]]* ]]; then
        _smarthistory_prompt_box_flush; zle -M "no arguments to filter"
        return
    fi
    _smarthistory_dropdown_clear
    _smarthistory_filtering=1
    _smarthistory_filter=""
    _smarthistory_filter_keymap=${KEYMAP:-main}
    zle -K _smarthistory_filter
    _smarthistory_filter_render
    # Values that are still on their way count: they can be all there is.
    if (( ${#_smarthistory_dropdown_candidates} == 0 && _smarthistory_complete_fd == 0 )); then
        _smarthistory_filter_end
        _smarthistory_prompt_box_flush; zle -M "no arguments to filter"
    fi
}
_smarthistory_filter_off() {
    (( _smarthistory_filtering )) || return 0
    _smarthistory_filtering=0
    _smarthistory_filter=""
    zle && zle -K $_smarthistory_filter_keymap
    return 0
}
# Back to the whole list, or to none if it was closed before.
_smarthistory_filter_end() {
    _smarthistory_dropdown_clear
    _smarthistory_dropdown_render
}
# Fill the list with the arguments that match. Asks for all of them again:
# the live list may have left some out, and the values that take longer
# may have arrived.
_smarthistory_filter_render() {
    _smarthistory_dropdown_candidates=()
    _smarthistory_dropdown_meta=()
    _smarthistory_dropdown_exit=()
    _smarthistory_dropdown_kinds=()
    _smarthistory_dropdown_flags=()
    _smarthistory_dropdown_labels=()
    _smarthistory_dropdown_abouts=()
    _smarthistory_dropdown_hl_spans=()
    _smarthistory_complete_todo=()
    _smarthistory_complete_fetch 1000
    local -i i n most=1000
    # The box can't scroll, so it gets no more rows than it shows.
    [[ "$_smarthistory_dropdown_look" == "box" ]] && most=$(( LINES > 9 ? LINES - 7 : 2 ))
    local needle=${(L)_smarthistory_filter} name
    # Rows with a match in the name first, then in the description.
    local -a named described
    for (( i = 1; i <= ${#_smarthistory_dropdown_candidates}; i++ )); do
        if [[ "${(L)_smarthistory_dropdown_labels[i]}" == *"$needle"* ]]; then
            named+=($i)
        elif [[ "${(L)_smarthistory_dropdown_abouts[i]}" == *"$needle"* ]]; then
            described+=($i)
        fi
    done
    named=(${named[@]} ${described[@]})
    (( $#named > most )) && named=(${named[1,most]})
    n=$#named
    local -a rows
    for name in candidates kinds flags labels abouts; do
        rows=()
        for i in $named; do rows+=("${${(P)${:-_smarthistory_dropdown_$name}}[i]}"); done
        set -A _smarthistory_dropdown_$name "${rows[@]}"
    done
    _smarthistory_dropdown_visible=1
    _smarthistory_walking_history=0
    _smarthistory_dropdown_active_kind="search"
    # With a filter, the first match is the likely one.
    _smarthistory_dropdown_chosen=$(( n > 0 && $#needle > 0 ))
    _smarthistory_dropdown_selected=0
    _smarthistory_dropdown_top=0
    _smarthistory_dropdown_paint
    (( _smarthistory_complete_final )) || _smarthistory_complete_later
}
# Put the line with the filter below the command line: into the caller's
# `out`, moving the spans in `_hl` that come after it.
_smarthistory_filter_line() {
    local ghost=${out%%$'\n'*} line="   filter: " text=$_smarthistory_filter
    local -i at=$(( $#ghost + 1 )) from to i room=$(( COLUMNS - 26 ))
    local -a part
    # The end of a long filter is where the typing happens.
    (( room < 4 )) && room=4
    while (( ${(m)#text} > room )); do text=${text[2,-1]}; done
    line+="$text "
    from=$(( at + $#line - 1 ))
    (( ${#_smarthistory_dropdown_candidates} )) || line+="  no match"
    for (( i = 1; i <= $#_hl; i++ )); do
        part=(${=_hl[i]})
        (( part[1] >= $#ghost )) && _hl[i]="$(( part[1] + $#line + 1 )) $(( part[2] + $#line + 1 )) $part[3]"
    done
    out="$ghost"$'\n'"$line${out[$#ghost+1,-1]}"
    to=$(( at + $#line ))
    [[ -n "$_smarthistory_dropdown_hl_dim" ]] && _hl+=("$at $to $_smarthistory_dropdown_hl_dim")
    (( $#text )) && _hl+=("$(( from - $#text )) $from ${_smarthistory_dropdown_hl_accent:+$_smarthistory_dropdown_hl_accent,}bold")
    # Where the next character goes.
    _hl+=("$from $(( from + 1 )) standout")
}
_smarthistory_filter_insert() {
    local char=$KEYS
    if [[ "$char" != [[:print:]] || $#char -ne 1 ]]; then
        # Only the first byte is in `KEYS`: let zle read the character.
        local buffer=$BUFFER
        local -i cursor=$CURSOR
        local -a spans=("${region_highlight[@]}")
        BUFFER=""
        zle .self-insert
        char=$BUFFER
        BUFFER=$buffer
        CURSOR=$cursor
        region_highlight=("${spans[@]}")
    fi
    _smarthistory_filter+=$char
    _smarthistory_filter_render
}
_smarthistory_filter_paste() {
    local text
    zle .bracketed-paste text
    text=${text%%[$'\r\n']*}
    _smarthistory_filter+=${text//[[:cntrl:]]/ }
    _smarthistory_filter_render
}
_smarthistory_filter_backspace() {
    [[ -n "$_smarthistory_filter" ]] || return 0
    _smarthistory_filter=${_smarthistory_filter[1,-2]}
    _smarthistory_filter_render
}
_smarthistory_filter_erase() {
    _smarthistory_filter=""
    _smarthistory_filter_render
}
_smarthistory_filter_next() {
    (( ${#_smarthistory_dropdown_candidates} )) && _smarthistory_dropdown_navigate_next
}
_smarthistory_filter_prev() {
    (( ${#_smarthistory_dropdown_candidates} )) && _smarthistory_dropdown_navigate_prev
}
# Only insert the row, also with Enter: it was found by its description,
# so there should be a chance to look at the line before it runs.
_smarthistory_filter_accept() {
    (( ${#_smarthistory_dropdown_candidates} )) || return 0
    _smarthistory_dropdown_commit end || _smarthistory_filter_end
}
# The TUI search, as outside the filter.
_smarthistory_filter_select() {
    _smarthistory_filter_end
    zle _smarthistory_select
}

# Whether the selected row must only be inserted, not run: it needs a
# value, it is dangerous, or it comes from the filter.
_smarthistory_dropdown_holds() {
    (( _smarthistory_filtering )) && return 0
    [[ -n "${_smarthistory_dropdown_kinds[$1]:-}" && "${_smarthistory_dropdown_flags[$1]}" == [+!] ]]
}

# Draw the list in the `plain` or `card` look. Same state and same
# mechanism as the box in `_smarthistory_dropdown_paint`, which calls this
# and has already set the accent for predictions:
#
#   plain:  (empty line)                card:  +- History (dir) --- 1/3 -+
#           + git status        5m             | + git status        5m |
#           x git stahs         2h             | x git stahs         2h |
#           (empty line)                       +- Up/Down select -------+
#           Up/Down select     1/3
#
# The empty lines are left out in a low window. With key hints, the
# selected row ends with a marker that says what Enter does to it.
# A list that is too long for the screen scrolls with the selection.
_smarthistory_list_paint() {
    local -i n=${#_smarthistory_dropdown_candidates}
    local -i card=0 chrome=0 rows i idx
    if [[ "$_smarthistory_dropdown_look" == "card" ]]; then
        card=1 chrome=2
    elif (( _smarthistory_dropdown_hints )); then
        chrome=1
    fi
    # Lines for the space around a `plain` list, if there is enough left.
    local -i air=$(( card ? 0 : 1 + _smarthistory_dropdown_hints ))
    (( air )) && [[ -n "$_smarthistory_dropdown_hl_panel" ]] && (( air++ ))
    (( chrome += _smarthistory_filtering ))
    if (( LINES - 4 - chrome - air >= (n < 3 ? n : 3) )); then
        (( chrome += air ))
    else
        air=0
    fi
    if (( n == 0 && _smarthistory_filtering )); then
        local out="" esc="Esc"
        local -a _hl
        if (( _smarthistory_dropdown_hints )); then
            [[ "$_smarthistory_boxchars" == "unicode" ]] && esc="esc"
            out=$'\n'"    "
            _smarthistory_list_hints $(( COLUMNS - 6 )) "Ctrl-U" clear "$esc" back "Ctrl-R" search
            [[ -n "$_smarthistory_dropdown_hl_dim" ]] && _hl=("1 $#out $_smarthistory_dropdown_hl_dim" "${_hl[@]}")
        fi
        _smarthistory_dropdown_splice
        return
    fi
    if (( n == 0 )); then
        POSTDISPLAY=""
        _smarthistory_prompt_box_hide
        _smarthistory_dropdown_hl_prune
        return
    fi
    # Leaves the prompt and a few lines above it on the screen.
    rows=$(( LINES - 4 - chrome ))
    if [[ "$_smarthistory_dropdown_active_kind" == "search" ]]; then
        _smarthistory_dropdown_rows
        (( rows > REPLY )) && rows=$REPLY
    fi
    (( rows < 1 )) && rows=1
    (( rows > n )) && rows=n
    # The first visible row: moves only as far as the selection needs.
    local -i top=_smarthistory_dropdown_top sel=-1
    (( _smarthistory_dropdown_chosen )) && sel=_smarthistory_dropdown_selected
    (( sel >= 0 && sel < top )) && top=sel
    (( sel >= top + rows )) && top=$(( sel - rows + 1 ))
    (( top > n - rows )) && top=$(( n - rows ))
    (( top < 0 )) && top=0
    _smarthistory_dropdown_top=top

    # Never the last column: some terminals wrap there.
    local -i width=$(( COLUMNS > 21 ? COLUMNS - 1 : 20 ))
    local -i inner=$(( width - 2 * card ))
    local tl tr bl br rule side more keys_move key_tab key_enter key_esc
    if [[ "$_smarthistory_boxchars" == "unicode" ]]; then
        tl="╭" tr="╮" bl="╰" br="╯" rule="─" side="│" more="…"
        keys_move="↑↓" key_tab="⇥" key_enter="↵" key_esc="esc"
    else
        tl="+" tr="+" bl="+" br="+" rule="-" side="|" more="~"
        keys_move="Up/Down" key_tab="Tab" key_enter="Enter" key_esc="Esc"
    fi

    local out="" REPLY
    local -a _hl
    local -i at
    local accent=$_smarthistory_dropdown_hl_accent dim=$_smarthistory_dropdown_hl_dim
    local panel=$_smarthistory_dropdown_hl_panel
    local sel_bg=$_smarthistory_dropdown_hl_sel_bg
    # The background goes into every spec: a later spec with a color
    # replaces both colors of an earlier one (see `band_spec` above).
    local on_panel=${panel:+,$panel} on_band=${sel_bg:+,$sel_bg}
    local band=${sel_bg}${sel_bg:+${_smarthistory_dropdown_hl_sel_fg:+,}}${_smarthistory_dropdown_hl_sel_fg}
    _smarthistory_dropdown_ghost
    out=$REPLY
    [[ -n "$out" && -n "$dim" ]] && _hl+=("0 $#out $dim")

    # Position: in the whole walk for the history and prediction boxes,
    # whose candidates are only the few rows around the selection.
    local count=$n title="History (${_smarthistory_mode})"
    # An array even for one word, or `[1]` would be its first letter.
    local -a words=(${(z)LBUFFER})
    (( sel >= 0 )) && count="$(( sel + 1 ))/$n"
    case "$_smarthistory_dropdown_active_kind" in
        history)
            count="${_smarthistory_index}/${#_smarthistory_lines}"
            (( _smarthistory_partial )) && count+="+"
            ;;
        search)
            [[ -n "${_smarthistory_dropdown_kinds[-1]:-}" ]] && title=${words[1]}
            ;;
        predict)
            title="Next"
            (( sel >= 0 && ${#_smarthistory_prediction_lines} )) \
                && count="${_smarthistory_prediction_index}/${#_smarthistory_prediction_lines}"
            ;;
    esac
    # Only keys that do something right now. Tab and Enter take a row
    # once one is selected; Esc closes the live dropdown only.
    local -a hints=()
    local enter=run
    if (( _smarthistory_dropdown_hints )); then
        if (( sel >= 0 )); then
            hints=("$keys_move" move)
            if _smarthistory_dropdown_holds $(( sel + 1 )); then
                enter=insert
            elif [[ "$_smarthistory_dropdown_enabled" = "1" && "$_smarthistory_dropdown_active_kind" != "history" ]]; then
                hints+=("$key_tab" insert)
            fi
            hints+=("$key_enter" $enter)
        else
            hints=("$keys_move" select)
        fi
        if (( _smarthistory_filtering )); then
            [[ -n "$_smarthistory_filter" ]] && hints+=("Ctrl-U" clear)
            hints+=("$key_esc" back "Ctrl-R" search)
        elif [[ "$_smarthistory_dropdown_enabled" = "1" ]]; then
            hints+=("$key_esc" close)
            # Early on, as a narrow window leaves out the last ones.
            [[ "$_smarthistory_dropdown_active_kind" == "search" && -n "${_smarthistory_dropdown_kinds[-1]:-}" ]] \
                && hints[3,2]=("Ctrl-F" filter)
        fi
    fi

    if (( card )); then
        out+=$'\n'
        _smarthistory_list_edge "$tl" "$tr" "$title" "$count"
    fi
    # Above the prompt, the space belongs on the other side.
    local -i above=0
    (( _smarthistory_history_above )) && [[ "$_smarthistory_dropdown_active_kind" == "history" ]] && above=1
    (( air && ! above )) && _smarthistory_list_blank

    # Age column, as wide as the widest age shown, and for suggestions
    # the column of their names, at most 40% of the list.
    local -i age_width=0 name_width=0 name_max=$(( inner * 2 / 5 ))
    for (( i = 0; i < rows; i++ )); do
        idx=$(( top + i + 1 ))
        (( ${#_smarthistory_dropdown_meta[idx]} > age_width )) && age_width=${#_smarthistory_dropdown_meta[idx]}
        [[ -n "${_smarthistory_dropdown_kinds[idx]:-}" ]] \
            && (( ${(m)#_smarthistory_dropdown_labels[idx]} > name_width )) \
            && name_width=${(m)#_smarthistory_dropdown_labels[idx]}
    done
    # Indent, caret, icon and two spaces before the text; one space after it.
    local indent="   "
    local -i lead=7 icons=1 room shown start row_start text_width hit
    (( name_width > name_max )) && name_width=name_max
    [[ "$_smarthistory_dropdown_icons" == "none" ]] && lead=5 icons=0
    room=$(( inner - lead - 1 ))
    (( age_width )) && room=$(( room - age_width - 2 ))
    (( room < 4 )) && room=4 age_width=0
    local text raw icon icon_spec caret on base needle lower word span kind about marker
    local -i fit
    local -a parts
    for (( i = 0; i < rows; i++ )); do
        idx=$(( top + i + 1 ))
        out+=$'\n'
        row_start=$#out
        if (( idx - 1 == sel )); then
            on=$on_band base=$band caret=" "
            # Without colors there is no band to show the selection.
            [[ -z "$band" ]] && caret=">"
        else
            on=$on_panel base=$panel caret=" "
        fi
        if (( card )); then
            out+=$side
            [[ -n "$accent" ]] && _hl+=("$row_start $#out $accent$on_panel")
        fi
        at=$#out
        raw=${_smarthistory_dropdown_candidates[idx]}
        kind=${_smarthistory_dropdown_kinds[idx]:-}
        about="" needle=${(L)LBUFFER}
        if [[ -n "$kind" ]]; then
            raw=${_smarthistory_dropdown_labels[idx]}
            about=${_smarthistory_dropdown_abouts[idx]}
            needle=${(L)_smarthistory_dropdown_typed}
            (( _smarthistory_filtering )) && needle=${(L)_smarthistory_filter}
            REPLY=$raw
        else
            _smarthistory_unescape "$raw"
        fi
        text=${REPLY//$'\n'/; }
        # One column each, so the highlight offsets stay valid.
        text=${text//[[:cntrl:]]/ }
        # What Enter does, at the end of the selected row, unless the
        # command or the start of the description needs the space.
        marker="" fit=room
        if (( idx - 1 == sel && _smarthistory_dropdown_hints )); then
            marker=" $key_enter $enter "
            at=${(m)#text}
            [[ -n "$kind" ]] && (( at < name_width )) && at=name_width
            [[ -n "$about" ]] && (( at += 3 + (${(m)#about} < 12 ? ${(m)#about} : 12) ))
            (( fit -= $#marker + (age_width > 0) ))
            if (( at + 2 > fit )); then
                marker="" fit=room
            else
                # Said here, so not in the footer again.
                at=${hints[(I)$key_enter]}
                hints[at,at+1]=()
            fi
            at=$#out
        fi
        shown=$#text
        if (( ${(m)#text} > fit )); then
            # Drop whole characters: a wide one may not fit exactly.
            text=${text[1,fit-1]}
            while (( ${(m)#text} > fit - 1 )); do text=${text[1,-2]}; done
            shown=$#text
            text+=$more
        fi
        text_width=${(m)#text}
        if [[ -n "$about" ]]; then
            # The description, three columns after the names.
            (( at = fit - (text_width > name_width ? text_width : name_width) - 3 - 2 * (${#marker} > 0) ))
            if (( at >= 8 || at >= ${(m)#about} )); then
                (( ${(m)#about} > at )) && about="${(mr:at-1:)about}$more"
            else
                about=""
            fi
            at=$#out
        fi
        _smarthistory_list_icon "${_smarthistory_dropdown_exit[idx]:-}" "$kind"
        icon=$REPLY
        case "$kind${_smarthistory_dropdown_flags[idx]:-}:${_smarthistory_dropdown_exit[idx]:-}" in
            *!:*) icon_spec=$_smarthistory_dropdown_hl_error ;;
            ?*:*) icon_spec=$accent ;;
            :0)  icon_spec=$_smarthistory_dropdown_hl_success ;;
            :)  icon_spec=$dim ;;
            *)  icon_spec=$_smarthistory_dropdown_hl_error ;;
        esac
        if (( icons )); then
            out+="$indent$caret$icon  "
        else
            out+="$indent$caret "
        fi
        start=$#out
        out+=$text
        if [[ -n "$about" ]]; then
            (( text_width < name_width )) && out+=${(l:name_width-text_width:: :)}
            out+="   "
            hit=$#out
            out+=$about
            text_width=$(( (text_width > name_width ? text_width : name_width) + 3 + ${(m)#about} ))
        fi
        out+=${(l:fit-text_width:: :)}
        if (( age_width )); then
            out+="  ${(l:age_width:: :)_smarthistory_dropdown_meta[idx]}"
        fi
        [[ -n "$marker" ]] && (( age_width )) && out+=" "
        out+="$marker "
        # Whole row first, then the parts on top of it.
        [[ -n "$base" ]] && _hl+=("$at $#out $base")
        if [[ -n "$marker" ]]; then
            word=$_smarthistory_dropdown_hl_action
            [[ -n "$kind" && "${_smarthistory_dropdown_flags[idx]}" == "!" ]] && word=$_smarthistory_dropdown_hl_caution
            if [[ -n "$word" ]]; then
                word+=${_smarthistory_dropdown_hl_sel_fg:+,$_smarthistory_dropdown_hl_sel_fg}
            else
                word=$band
            fi
            _hl+=("$(( $#out - 1 - $#marker )) $(( $#out - 1 )) ${word:+$word,}bold")
        fi
        [[ -n "$about" && -n "$dim" ]] && (( idx - 1 != sel )) \
            && _hl+=("$hit $(( hit + $#about )) $dim$on")
        if (( _smarthistory_filtering )) && [[ -n "$needle" && "${(L)about}" == *"$needle"* ]]; then
            word=${${(L)about}%%"$needle"*}
            _hl+=("$(( hit + $#word )) $(( hit + $#word + $#needle )) ${accent:+$accent$on,}bold")
        fi
        [[ -n "$kind" && "${_smarthistory_dropdown_flags[idx]}" == "!" && -n "$_smarthistory_dropdown_hl_error" ]] \
            && _hl+=("$start $((start + shown)) $_smarthistory_dropdown_hl_error$on")
        (( icons )) && [[ -n "$icon_spec" ]] && _hl+=("$((at + $#indent + 1)) $((at + $#indent + 2)) $icon_spec$on")
        (( age_width )) && [[ -n "$dim" ]] && (( idx - 1 != sel )) \
            && _hl+=("$(( $#out - 1 - age_width )) $(( $#out - 1 )) $dim$on")
        if (( idx - 1 == sel )); then
            _hl+=("$start $((start + shown)) bold")
        elif [[ -z "$kind" && "$_smarthistory_dropdown_highlight_enabled" = "1" && "$raw" == "${text[1,shown]}"* ]]; then
            # The spans describe the raw text, which the row starts with.
            for span in "${(@f)_smarthistory_dropdown_hl_spans[idx]:-}"; do
                parts=(${=span})
                (( $#parts == 3 && parts[1] < shown )) || continue
                (( parts[2] > shown )) && parts[2]=$shown
                _hl+=("$((start + parts[1])) $((start + parts[2])) ${parts[3]}$on")
            done
            word=${raw%%[[:space:]]*}
            if [[ -n "$word" ]] && (( $#word <= shown )); then
                _smarthistory_command_validity_hlspec "$word"
                [[ -n "$REPLY" ]] && _hl+=("$start $((start + $#word)) $REPLY$on")
            fi
        fi
        # What was typed, where the row matches it.
        if [[ "$_smarthistory_dropdown_active_kind" == "search" && -n "$needle" ]]; then
            lower=${(L)text[1,shown]}
            if [[ "$lower" == *"$needle"* ]]; then
                hit=${#lower%%"$needle"*}
                _hl+=("$((start + hit)) $((start + hit + $#needle)) ${accent:+$accent$on,}bold")
            fi
        fi
        if (( card )); then
            at=$#out
            out+=$side
            [[ -n "$accent" ]] && _hl+=("$at $#out $accent$on_panel")
        fi
    done

    if (( card )); then
        out+=$'\n'
        _smarthistory_list_edge "$bl" "$br" "" "" "${hints[@]}"
    elif (( _smarthistory_dropdown_hints )); then
        (( air )) && _smarthistory_list_blank
        out+=$'\n'
        row_start=$#out
        out+="$indent "
        _smarthistory_list_hints $(( width - $#count - 4 - $#indent )) "${hints[@]}"
        text_width=$(( $#out - row_start ))
        out+="${(l:width-text_width-$#count-1:: :)}$count "
        # First, so that the keys painted above stay on top.
        [[ -n "$dim$panel" ]] && _hl=("$row_start $#out ${dim:-$panel}${dim:+$on_panel}" "${_hl[@]}")
    fi
    (( air )) && { (( above )) || [[ -n "$panel" ]] } && _smarthistory_list_blank
    _smarthistory_dropdown_splice
}

# Append an empty line to the caller's `out`, on the panel if there is one.
_smarthistory_list_blank() {
    out+=$'\n'
    [[ -n "$panel" ]] || return 0
    _hl+=("$#out $(( $#out + width )) $panel")
    out+=${(l:width:: :)}
}

# The icon for a history row with the exit status `$1` (empty: unknown),
# or for a suggestion of the kind `$2`, in REPLY.
_smarthistory_list_icon() {
    case "$_smarthistory_dropdown_icons:$2" in
        none:*|*:)     ;;
        ascii:command) REPLY=">"; return ;;
        ascii:option)  REPLY="-"; return ;;
        ascii:folder)  REPLY="/"; return ;;
        ascii:*)       REPLY="*"; return ;;
        unicode:command) REPLY="›"; return ;;
        unicode:option)  REPLY="–"; return ;;
        unicode:folder)  REPLY="▸"; return ;;
        unicode:*)       REPLY="•"; return ;;
        # terminal, flag, file, folder and tag
        nerd:command)  REPLY=$'\uf120'; return ;;
        nerd:option)   REPLY=$'\uf024'; return ;;
        nerd:file)     REPLY=$'\uf15b'; return ;;
        nerd:folder)   REPLY=$'\uf07b'; return ;;
        nerd:*)        REPLY=$'\uf02b'; return ;;
    esac
    case "$_smarthistory_dropdown_icons:$1" in
        none:*)    REPLY="" ;;
        ascii:0)   REPLY="+" ;;
        ascii:)    REPLY=" " ;;
        ascii:*)   REPLY="x" ;;
        unicode:0) REPLY="✓" ;;
        unicode:)  REPLY="·" ;;
        unicode:*) REPLY="✗" ;;
        # check, clock and cross
        nerd:0)    REPLY=$'\uf00c' ;;
        nerd:)     REPLY=$'\uf017' ;;
        nerd:*)    REPLY=$'\uf00d' ;;
    esac
}

# Append as many of the key hints `$2...` (key, action, key, action, ...)
# to the caller's `out` as fit into `$1` columns.
_smarthistory_list_hints() {
    local -i left=$1
    shift
    local key action gap=""
    for key action in "$@"; do
        (( left -= $#gap + $#key + 1 + $#action ))
        (( left < 0 )) && return
        out+=$gap
        _hl+=("$#out $(( $#out + $#key )) ${_smarthistory_dropdown_hl_sel_fg:+$_smarthistory_dropdown_hl_sel_fg$on_panel,}bold")
        out+="$key $action"
        gap="   "
    done
}

# Append a frame line to the caller's `out`: corners `$1` and `$2`, the
# title `$3` on the left, `$4` on the right, or key hints `$5...`.
_smarthistory_list_edge() {
    local left=$1 right=$2 title=$3 count=$4
    shift 4
    local -i from=$#out used at spans=$#_hl
    out+="$left$rule"
    if [[ -n "$title" ]] && (( $#title + $#count + 10 <= width )); then
        at=$(( $#out + 1 ))
        out+=" $title "
        _hl+=("$at $(( at + $#title )) ${_smarthistory_dropdown_hl_sel_fg:+$_smarthistory_dropdown_hl_sel_fg$on_panel,}bold")
    fi
    if (( $# )); then
        out+=" "
        _smarthistory_list_hints $(( width - 6 )) "$@"
        out+=" "
    fi
    used=$(( $#out - from + 2 ))
    if [[ -n "$count" ]] && (( used + $#count + 2 <= width )); then
        (( used += $#count + 2 ))
    else
        count=""
    fi
    while (( used++ < width )); do out+=$rule; done
    if [[ -n "$count" ]]; then
        at=$(( $#out + 1 ))
        out+=" $count "
        [[ -n "$dim" ]] && _hl+=("$at $(( at + $#count )) $dim$on_panel")
    fi
    out+="$rule$right"
    # The frame's own color goes under the title and the hints.
    [[ -n "$accent$panel" ]] \
        && _hl[spans+1,spans]=("$from $#out ${accent:-$panel}${accent:+$on_panel}")
}

# Redraw POSTDISPLAY from the current `_smarthistory_dropdown_candidates`
# / `_smarthistory_dropdown_selected` state, WITHOUT re-querying the DB
# (used by Up/Down to move the selection, and after any state change
# that doesn't change the candidate set).
_smarthistory_dropdown_paint() {
    # Disable `xtrace` for the duration of the paint call. The
    # widget's per-row `local row_visible=$(…)` and similar
    # assignments would otherwise be traced as
    # `+func:line> local row_visible=N` (and the
    # `local -a _hl _parts` style too) every time the user typed — a wall of debug
    # noise that's especially bad inside a live zle widget
    # where the trace bytes overwrite POSTDISPLAY and break
    # the box layout entirely. The user almost certainly has
    # `set -x` enabled in their interactive session for
    # unrelated debugging; the widget has to coexist with
    # that. We unconditionally turn the option off and
    # restore the previous value on return — `LOCAL_OPTIONS`
    # alone wouldn't help here because that option only
    # scopes *changes* made inside the function, not the
    # *inherited* xtrace state.
    local _sm_dropdown_xtrace_was=$options[xtrace]
    setopt NO_XTRACE
    # Predictions get a visually distinct border color
    # (`_smarthistory_dropdown_hl_warning`) instead of the normal
    # theme-accent border every other box uses — a `local` of the same
    # name shadows the global for the rest of this function call only,
    # auto-restored on return regardless of which of the several
    # `return`s below fires (same reason the `bg` shorthand doesn't
    # need its own manual restore either).
    if [[ "$_smarthistory_dropdown_active_kind" == "predict" ]]; then
        local _smarthistory_dropdown_hl_accent=$_smarthistory_dropdown_hl_warning
    fi
    if [[ "$_smarthistory_dropdown_look" != "box" ]]; then
        _smarthistory_list_paint
        [[ "$_sm_dropdown_xtrace_was" == "on" ]] && setopt XTRACE
        return
    fi
    local -a rows
    local raw c marker exit_char row i=0
    # Border/gutter glyph set, chosen once per paint from
    # `_smarthistory_boxchars` (see its declaration for why ASCII is
    # the default). The two sets are deliberately the same WIDTH
    # assumption — one column per glyph — so every piece of geometry
    # below (`hr`, the borders, the row pad) is identical either way;
    # only the characters differ. On a terminal that renders the
    # Unicode set two columns wide, the unicode mode's lines wrap —
    # that's why it's opt-in, not the default.
    #
    #   ascii   : + - | !   (selection marker `> `, exit `+`/`x`)
    #   unicode : ╭ ╮ ╰ ╯ ─ │ ┃   (rounded corners)
    local corner_tl corner_tr corner_bl corner_br
    local gutter_plain gutter_sel hr_fill
    if [[ "$_smarthistory_boxchars" == "unicode" ]]; then
        corner_tl="╭"; corner_tr="╮"; corner_bl="╰"; corner_br="╯"
        gutter_plain="│"; gutter_sel="┃"; hr_fill="─"
    else
        corner_tl="+"; corner_tr="+"; corner_bl="+"; corner_br="+"
        gutter_plain="|"; gutter_sel="!"; hr_fill="-"
    fi
    # The box is one column narrower than the terminal: the two corner
    # glyphs plus the two `hr`-adjacent glyphs are `width + 4` display
    # columns (4 frame glyphs + 1 padding column each side), so
    # `width = COLUMNS - 5` leaves the last terminal column free.
    # The same budget is the command-text truncation cap — the padding
    # columns are part of the interior, not slack outside it.
    local interior_max=$(( COLUMNS > 12 ? COLUMNS - 5 : 4 ))
    # Clamp to available terminal rows so a long candidate list can't
    # push content off the bottom of the screen. The extra -2 (on top
    # of the existing headroom) accounts for the box's own top/bottom
    # border rows.
    local max_rows=$(( LINES > 8 ? LINES - 6 : 2 ))
    # Reserve room for the right-aligned "last called" age column
    # (`_smarthistory_dropdown_meta`, e.g. "5m"/"2h"/"3d") BEFORE
    # truncating any command text — the age must never be pushed off
    # the box, the command truncates first. Computed here, ahead of
    # the candidate loop below, because `age_width` doesn't depend on
    # (possibly truncated) command text at all, so it can shrink the
    # command truncation budget (`interior_cmd_max`) for the very
    # same pass that builds `rows[]`. `age_width` stays 0 — and
    # `interior_cmd_max` collapses to plain `interior_max`, i.e.
    # today's exact behavior, no age column drawn at all — whenever
    # every candidate's age came back empty (the render function's
    # defensive fallback for a line it couldn't parse).
    local age_width=0 age_visible age_val
    local -i _sm_age_i=0
    for age_val in "${_smarthistory_dropdown_meta[@]}"; do
        (( _sm_age_i >= max_rows )) && break
        _smarthistory_strip_ansi "$age_val"
        age_visible=$REPLY
        (( age_visible > age_width )) && age_width=$age_visible
        _sm_age_i=$((_sm_age_i+1))
    done
    local -r age_gap=2
    local interior_cmd_max=$interior_max
    if (( age_width > 0 )); then
        interior_cmd_max=$(( interior_max - age_gap - age_width ))
        (( interior_cmd_max < 4 )) && interior_cmd_max=4
    fi
    for raw in "${_smarthistory_dropdown_candidates[@]}"; do
        (( i >= max_rows )) && break
        _smarthistory_unescape "$raw"
        c=$REPLY
        # A suggestion: its name and description, not the whole line.
        [[ -n "${_smarthistory_dropdown_kinds[i+1]:-}" ]] \
            && c="${(r:24:)_smarthistory_dropdown_labels[i+1]}  ${_smarthistory_dropdown_abouts[i+1]}"
        # A multiline command would otherwise break the one-row-per-
        # candidate layout; show a visible marker instead, same
        # convention the Rust TUI list uses for the same reason.
        # ASCII (`; `) rather than the Unicode `↵` for the same
        # double-width reason as the box borders below.
        c=${c//$'\n'/'; '}
        c=${c//$'\r'/}
        if (( _smarthistory_dropdown_chosen == 1 && i == _smarthistory_dropdown_selected )); then
            marker="> "
        else
            marker="  "
        fi
        # Exit-status marker: `+` for a clean exit, `x` for anything
        # else, a blank column (not a missing column — `marker_len`
        # below assumes every row has one) when the `exit_code` field
        # couldn't be parsed for this row. Color is applied in the
        # second (drawing) pass below, via a `region_highlight` span
        # at this fixed offset — this pass only decides the glyph.
        # ASCII rather than the double-width-capable `✓`/`✗` Unicode.
        case "${_smarthistory_dropdown_exit[$((i+1))]:-}" in
            0)  exit_char="+" ;;
            "") exit_char=" " ;;
            *)  exit_char="x" ;;
        esac
        row="${marker}${exit_char} ${c}"
        # `smarthistory search` is called with `--ansi=off` (see the
        # args comment in `_smarthistory_dropdown_render`), so `row`
        # never actually carries embedded SGR codes today — the
        # strip is kept anyway as a defensive no-op so the width
        # math can't silently desync the box border if that ever
        # changes.
        _smarthistory_strip_ansi "$row"
        local row_visible=$REPLY
        if (( row_visible > interior_cmd_max )); then
            # `...` is three columns, and it has to fit INSIDE the
            # budget, not extend past it: keep `interior_cmd_max - 3`
            # characters and spend the last three columns on the
            # ellipsis. (`interior_cmd_max` is clamped to >= 4 above,
            # so this index is always at least 1.)
            row="${row[1,$((interior_cmd_max-3))]}..."
        fi
        rows+=("$row")
        i=$((i+1))
    done
    if (( ${#rows} == 0 && _smarthistory_filtering )); then
        local out=""
        local -a _hl
        _smarthistory_dropdown_splice
        [[ "$_sm_dropdown_xtrace_was" == "on" ]] && setopt XTRACE
        return
    fi
    if (( ${#rows} == 0 )); then
        POSTDISPLAY=""
        _smarthistory_prompt_box_hide
        _smarthistory_dropdown_hl_prune
        return
    fi
    # Box width = full terminal width, always — not the widest row.
    # `interior_max` is `COLUMNS - 5`, which makes `+-<hr>-+` (width+4
    # display columns) span the terminal edge-to-edge. Rows pad to the
    # command budget (`interior_cmd_max`) and the age column, when
    # drawn, lands at the far right edge, so the box is edge-to-edge
    # regardless of how short the candidates are.
    local width=$interior_max
    # `hr` is `width` copies of the fill glyph, built by zsh's own
    # padding expansion rather than a manual loop. Two literal call
    # sites rather than one parameterized by `$hr_fill`: zsh's
    # `${(l:width::FILL:)}` fill is a literal in the expansion, not a
    # variable reference (`${(l:w::${f}:)}` pads with the characters
    # of the string `${f}` literally, braces and all).
    local hr
    if [[ "$_smarthistory_boxchars" == "unicode" ]]; then
        hr="${(l:width::─:)}"
    else
        hr="${(l:width::-:)}"
    fi
    # Build `out` as PLAIN TEXT — no embedded escape codes. POSTDISPLAY
    # is inert buffer text as far as zle's redisplay engine is
    # concerned; it does not interpret escape sequences spliced into
    # it, it shows the literal ESC byte as `^[` the same way it would
    # show any other unprintable control character typed at the
    # prompt. Splicing `\x1b[38;2;…m` into POSTDISPLAY (the previous
    # implementation) is exactly why colors showed up as literal
    # `^[[38;2;…m` text instead of an actual accent color.
    #
    # Coloring is applied afterwards via zle's `region_highlight`
    # array, whose offsets are measured across `$BUFFER` followed
    # directly by `$POSTDISPLAY` (zshzle(1)). `_hl` collects one
    # "start end spec" triple per colored span with offsets relative
    # to the start of `out` — they get shifted by `$#BUFFER` in the
    # splice step below, once `out` is finished and about to become
    # POSTDISPLAY.
    #
    # Layout (spec is the empty string, and so no `_hl` entry is
    # recorded, when the terminal color-capability check failed —
    # see `_smarthistory_dropdown_color_ok` above):
    #   top border         → `_smarthistory_dropdown_hl_accent`
    #   bottom border      → `_smarthistory_dropdown_hl_accent`
    #   unselected gutter   → `_smarthistory_dropdown_hl_accent`
    #   selected row        → `band_spec` (one combined
    #                          `fg=…,bg=…` entry) painted across the
    #                          ENTIRE line — left gutter, text, pad,
    #                          age column and right border — so the
    #                          row the cursor is on reads as a solid,
    #                          full-width bar. See `band_spec` below.
    #   right-side border   → `_smarthistory_dropdown_hl_accent` for
    #                          unselected rows; on the selected row it
    #                          keeps the accent foreground but inherits
    #                          the band's background, so the bar isn't
    #                          broken by a two-column notch at the
    #                          right edge.
    #   selected row's text → `bold` (unconditional — bold isn't a
    #                          color, so it isn't gated by
    #                          `_smarthistory_dropdown_color_ok`),
    #                          covering the age column too when one
    #                          is drawn.
    #   age column (unselected rows) → `_smarthistory_dropdown_hl_accent`
    #                          — same spec as the borders, so no new
    #                          palette variable or config key for it.
    #
    # All the loop-driver / scratch locals below (`_hl_start`,
    # `_entry`, `_parts`, `gutter_spec`, `gutter_text`) are declared
    # once, here, before any loop, and only ever plain-assigned
    # inside one — a bare `local` re-declaration inside a loop body
    # makes zsh print the existing binding (`varname=value`) to
    # stdout on every iteration, which would leak into the user's
    # terminal (same fix already applied to `row_visible` / `row` /
    # `side` above).
    local -a _hl _parts _sm_row_hl_entries
    local _sm_word _sm_hl_entry _sm_hl_parts hl_base
    local _hl_start _entry gutter_spec gutter_text
    local row_start bold_start bold_end row_end
    local band_start band_end band_border_start
    local age_text age_field age_start is_selected exit_spec
    # The selected-row band, as ONE pre-joined `region_highlight`
    # spec (e.g. `fg=#e4e4e8,bg=#384048`). It has to be a single
    # entry rather than two overlapping ones because of how zle
    # merges `region_highlight` (`Src/Zle/zle_refresh.c`, the loop
    # over `region_highlights`): when a later entry sets ANY colour
    # it REPLACES the whole colour pair so far
    # (`base_atr_on = (base_atr_on & ~TXT_ATTR_ON_VALUES_MASK) |
    # rhp->atr`), so a separate `bg=…` entry emitted after a
    # `fg=…` one silently discards the foreground instead of
    # combining with it. One comma-joined spec sets both halves
    # atomically. Empty when color is unavailable.
    local band_spec=""
    if [[ -n "$_smarthistory_dropdown_hl_sel_bg" ]]; then
        band_spec=$_smarthistory_dropdown_hl_sel_bg
        [[ -n "$_smarthistory_dropdown_hl_sel_fg" ]] && band_spec="${band_spec},${_smarthistory_dropdown_hl_sel_fg}"
    elif [[ -n "$_smarthistory_dropdown_hl_sel_fg" ]]; then
        band_spec=$_smarthistory_dropdown_hl_sel_fg
    fi
    # Border/gutter spec for the selected row's own right-hand
    # border column: the accent foreground (so the frame still reads
    # as a frame) over the band's background (so the bar runs
    # unbroken to the right edge). Built by appending the band's
    # `bg=` half to the accent spec; falls back to the plain band
    # spec when the accent has no colour to contribute, and to the
    # accent alone when there's no band.
    local band_border_spec="$band_spec"
    if [[ -n "$_smarthistory_dropdown_hl_accent" ]]; then
        if [[ -n "$_smarthistory_dropdown_hl_sel_bg" ]]; then
            band_border_spec="${_smarthistory_dropdown_hl_accent},${_smarthistory_dropdown_hl_sel_bg}"
        else
            band_border_spec="$_smarthistory_dropdown_hl_accent"
        fi
    fi
    # `--prefix` search (see the args comment above) guarantees every
    # candidate's command text starts with the exact bytes of
    # `$LBUFFER` — that's the span this widget bolds to recreate the
    # "matched prefix" emphasis `--ansi=full` used to (unreliably)
    # provide. `marker_len` is the fixed width of the selection
    # marker (`"> "` / `"  "`) PLUS the exit-status marker (the
    # `+`/`x`/` ` glyph plus its trailing space) prepended to every
    # row in the candidate-building loop above — the bold span starts
    # right after both.
    local matchlen=$#LBUFFER
    local -r marker_len=4
    local out=""
    _smarthistory_dropdown_ghost
    local _sm_ghost_text=$REPLY
    if [[ -n "$_sm_ghost_text" ]]; then
        if [[ -n "$_smarthistory_dropdown_hl_dim" ]]; then
            _hl_start=$#out
            out+="$_sm_ghost_text"
            _hl+=("$_hl_start $#out $_smarthistory_dropdown_hl_dim")
        else
            out+="$_sm_ghost_text"
        fi
    fi
    unset _sm_ghost_text
    out+=$'\n'
    if [[ -n "$_smarthistory_dropdown_hl_accent" ]]; then
        _hl_start=$#out
        out+="${corner_tl}${hr_fill}${hr}${hr_fill}${corner_tr}"
        _hl+=("$_hl_start $#out $_smarthistory_dropdown_hl_accent")
    else
        out+="${corner_tl}${hr_fill}${hr}${hr_fill}${corner_tr}"
    fi
    # The per-row pad must be computed against the *visible* width,
    # not the byte length. `row` doesn't carry embedded SGR codes
    # today (`--ansi=off`), but the pad is still built from
    # `row_visible` rather than `${#row}` as a defensive measure —
    # see the per-row `_smarthistory_strip_ansi` comment above. Build
    # the pad by hand: `interior_cmd_max - row_visible` spaces appended to the
    # raw row (the matched-prefix / selected-row emphasis is applied
    # afterwards via `region_highlight`, not embedded in `row`
    # itself, so it can never desync this math).
    local side pad
    for (( i = 0; i < ${#rows}; i++ )); do
        (( is_selected = _smarthistory_dropdown_chosen == 1 && i == _smarthistory_dropdown_selected ))
        if (( is_selected )); then
            side="$gutter_sel"
            gutter_text="${gutter_sel} "
            gutter_spec=$band_spec
        else
            side="$gutter_plain"
            gutter_text="${gutter_plain} "
            gutter_spec=$_smarthistory_dropdown_hl_accent
        fi
        row=${rows[$((i+1))]}
        _smarthistory_strip_ansi "$row"
        row_visible=$REPLY
        # Precompute this row's `dropdown.highlight` token-color spans
        # (if any). Guard: `row` minus its marker must equal the RAW
        # candidate text the spans were computed against, byte for
        # byte — a single check that covers both ways the drawn text
        # can diverge from that raw text: `_smarthistory_unescape`
        # (multi-line commands) and truncation (the "..." ellipsis).
        # Either one invalidates the spans' offsets, so highlighting
        # is skipped for this row rather than risk drawing colors
        # against text they don't describe.
        #
        # Only unselected rows get these token colors: on the selected
        # row the band's own `fg=…,bg=…` is a single region_highlight
        # entry covering the whole row, and since a later
        # colour-bearing entry REPLACES the entire colour pair
        # (Src/Zle/zle_refresh.c — see `band_spec`), splicing token
        # colours inside the band would either be overwritten by it
        # or overwrite the band's background for those bytes,
        # punching holes in the bar. The band's own foreground plus
        # bold is the emphasis there instead.
        _sm_row_hl_entries=()
        if (( ! is_selected )) \
            && [[ "$_smarthistory_dropdown_highlight_enabled" = "1" \
            && "${row[$((marker_len+1)),-1]}" == "${_smarthistory_dropdown_candidates[$((i+1))]}" ]]; then
            [[ -n "${_smarthistory_dropdown_hl_spans[$((i+1))]:-}" ]] \
                && _sm_row_hl_entries=("${(f)_smarthistory_dropdown_hl_spans[$((i+1))]}")
            # First-word command-validity span, appended LAST so it
            # takes priority over `bat`'s purely lexical color for
            # that same range (region_highlight applies same-attribute
            # overlaps in array order — later wins).
            _sm_word=${_smarthistory_dropdown_candidates[$((i+1))]%%[[:space:]]*}
            if [[ -n "$_sm_word" ]]; then
                _smarthistory_command_validity_hlspec "$_sm_word"
                [[ -n "$REPLY" ]] && _sm_row_hl_entries+=("0 $#_sm_word $REPLY")
            fi
        fi
        # Right-justify this row's age into a fixed `age_width`
        # column (e.g. "5m" and "10m" both occupy the same 3
        # columns) — empty when no age column is being drawn at all
        # this render (`age_width == 0`).
        age_text=${_smarthistory_dropdown_meta[$((i+1))]}
        # Color spec for this row's exit-status glyph (drawn into `row`
        # already, by the row-building loop above) — same green/red
        # specs `dropdown.highlight`'s command-validity check uses,
        # resolved unconditionally at init time (gated only on color
        # support, not on `dropdown.highlight` itself), so they're safe
        # to reuse here even when that unrelated feature is off. Empty
        # when the exit code couldn't be parsed for this row (blank
        # glyph, nothing to color) or color is unavailable.
        case "${_smarthistory_dropdown_exit[$((i+1))]:-}" in
            0)  exit_spec=$_smarthistory_dropdown_hl_success ;;
            "") exit_spec="" ;;
            *)  exit_spec=$_smarthistory_dropdown_hl_error ;;
        esac
        if (( age_width > 0 )); then
            age_field="${(l:age_width:: :)age_text}"
        else
            age_field=""
        fi
        # Pad stretches every row to the command column's full budget
        # (`interior_cmd_max` = terminal width minus borders/age), so
        # the age column — when drawn — right-aligns at the box's far
        # edge and the box itself is always terminal-wide. The fixed
        # `age_gap` separator is emitted unconditionally right before
        # the age field below, regardless of how much (if any) pad
        # this particular row needed; folding the gap into `pad`
        # (an earlier version of this code did) meant the gap
        # silently vanished for the widest row (whichever row's
        # `pad` computed to 0), leaving its age column one gap short
        # of every other row's.
        pad=$(( interior_cmd_max - row_visible ))
        # `(l:0:: :)` is the empty-pad guard — `${(l:-1:: :)}` is a
        # zsh error. Clamp to 0 so the negative case (the row was
        # already truncated to `interior_cmd_max - 1` cols) is harmless.
        (( pad < 0 )) && pad=0
        out+=$'\n'
        if (( is_selected )); then
            # No per-piece color entry for the selected row: the
            # band appended at the end of this row covers the gutter
            # text too, and a second colour entry here would just be
            # replaced by it. `band_start` marks where the band opens.
            band_start=$#out
            out+="$gutter_text"
        elif [[ -n "$gutter_spec" ]]; then
            _hl_start=$#out
            out+="$gutter_text"
            _hl+=("$_hl_start $#out $gutter_spec")
        else
            out+="$gutter_text"
        fi
        if (( is_selected )); then
            # The band (appended after this row's age column and
            # right border, below) supplies the colours; `bold` is
            # applied separately at the very end so it ORs in on top
            # of the band instead of racing it.
            row_start=$#out
            out+="$row"
        else
            row_start=$#out
            out+="$row"
            if (( matchlen > 0 )) && [[ -z "${_smarthistory_dropdown_kinds[i+1]:-}" ]]; then
                row_end=$#out
                bold_start=$(( row_start + marker_len ))
                bold_end=$(( bold_start + matchlen ))
                (( bold_end > row_end )) && bold_end=$row_end
                (( bold_start < bold_end )) && _hl+=("$bold_start $bold_end bold")
            fi
        fi
        # Color the exit-status glyph drawn 2 bytes into `row` (right
        # after the 2-byte selection marker) — fixed offset regardless
        # of `is_selected`, both branches above set `row_start` to the
        # same "start of `row` within `out`" meaning. Length 1: just
        # the glyph itself, not its trailing space.
        #
        # On the SELECTED row this is deferred to the end of the row
        # (see below) and emitted with the band's `bg=` half appended:
        # a bare `fg=…` entry landing inside the band would replace
        # the band's colours wholesale for that one byte, punching a
        # background-coloured hole in the bar.
        if (( ! is_selected )); then
            [[ -n "$exit_spec" ]] && _hl+=("$((row_start + 2)) $((row_start + 3)) $exit_spec")
        fi
        # Splice in this row's `dropdown.highlight` spans (token
        # colors + the first-word validity span, see above) — offset
        # past the marker. These are unselected rows only (the
        # precompute above skips the selected row entirely), so
        # there's no band for them to conflict with; each span is a
        # lone foreground colour over the terminal's own background.
        if (( ${#_sm_row_hl_entries} > 0 )); then
            hl_base=$(( row_start + marker_len ))
            for _sm_hl_entry in "${_sm_row_hl_entries[@]}"; do
                _sm_hl_parts=(${=_sm_hl_entry})
                _hl+=("$(( hl_base + _sm_hl_parts[1] )) $(( hl_base + _sm_hl_parts[2] )) ${_sm_hl_parts[3]}")
            done
        fi
        (( pad > 0 )) && out+="${(l:pad:: :)}"
        if (( age_width > 0 )); then
            # The `age_gap`-wide separator is fixed and unconditional
            # (unlike `pad` above, which can be 0) — it's what
            # actually reserves the gap `width` accounts for.
            out+="${(l:age_gap:: :)}"
            if (( is_selected )); then
                out+="$age_field"
            else
                age_start=$#out
                out+="$age_field"
                [[ -n "$_smarthistory_dropdown_hl_accent" ]] && _hl+=("$age_start $#out $_smarthistory_dropdown_hl_accent")
            fi
        fi
        # The right border is `" ${side}"` (space THEN the bar) to
        # mirror the left gutter's `"${gutter_text}"` (bar THEN
        # space) — both sides need exactly one padding column between
        # the border and the content for the box to be exactly
        # `width + 4` wide (2 border chars + 1 padding column each
        # side), matching the top/bottom border's `+-<hr>-+` math.
        # The previous `"${side} "` (bar THEN space, with nothing
        # padding the left side of the bar) put the padding column
        # *outside* the box instead of inside it, making every
        # content row exactly one column narrower than the border —
        # invisible on a live terminal (trailing spaces still occupy
        # a cell) but visible as soon as trailing whitespace is
        # trimmed (e.g. copy-pasting the box out of the terminal).
        #
        # Unselected rows always carry the accent spec. Selected rows
        # are painted by the band below, with an accent-over-band
        # override just for this border pair, so the bar reaches the
        # right edge while the frame still reads as a frame.
        if (( is_selected )); then
            band_border_start=$#out
            out+=" ${side}"
        elif [[ -n "$_smarthistory_dropdown_hl_accent" ]]; then
            _hl_start=$#out
            out+=" ${side}"
            _hl+=("$_hl_start $#out $_smarthistory_dropdown_hl_accent")
        else
            out+=" ${side}"
        fi
        if (( is_selected )); then
            band_end=$#out
            # Order matters here: zle applies overlapping entries in
            # array order and a later colour-bearing entry REPLACES
            # the colours set so far (Src/Zle/zle_refresh.c), so the
            # whole-row band goes FIRST and the narrower overrides
            # that must sit on top of it are appended after.
            [[ -n "$band_spec" ]] && _hl+=("$band_start $band_end $band_spec")
            # Exit-status glyph: its own foreground (green/red) over
            # the band's background, so the marker stays legible on
            # the bar instead of being replaced by it.
            if [[ -n "$exit_spec" ]]; then
                if [[ -n "$_smarthistory_dropdown_hl_sel_bg" ]]; then
                    _hl+=("$((row_start + 2)) $((row_start + 3)) ${exit_spec},${_smarthistory_dropdown_hl_sel_bg}")
                else
                    _hl+=("$((row_start + 2)) $((row_start + 3)) $exit_spec")
                fi
            fi
            [[ -n "$band_border_spec" ]] \
                && _hl+=("$band_border_start $band_end $band_border_spec")
            # Bold last: an attribute-only spec ORs into whatever
            # colours are already set for these bytes rather than
            # replacing them, so it can safely cover the whole band.
            _hl+=("$band_start $band_end bold")
        fi
    done
    out+=$'\n'
    if [[ -n "$_smarthistory_dropdown_hl_accent" ]]; then
        _hl_start=$#out
        out+="${corner_bl}${hr_fill}${hr}${hr_fill}${corner_br}"
        _hl+=("$_hl_start $#out $_smarthistory_dropdown_hl_accent")
    else
        out+="${corner_bl}${hr_fill}${hr}${hr_fill}${corner_br}"
    fi
    _smarthistory_dropdown_splice
    # Restore the xtrace state the user's shell had when we
    # entered the function — see the comment block at the
    # top of the function for why we turn it off in the first
    # place. Without the restore, the widget would silently
    # *disable* xtrace for the rest of the user's session
    # after the first paint, which is a worse failure mode
    # than the original leak.
    [[ "$_sm_dropdown_xtrace_was" == "on" ]] && setopt XTRACE
    unset _sm_dropdown_xtrace_was
}

# Re-query smarthistory for the current LBUFFER and redraw. Called
# after every keystroke (via the wrapped self-insert/delete/paste
# widgets below) when the dropdown is enabled.
# Shared "what usually comes next" query — the same successor-frequency
# lookup (or, with no last command yet, the frequent-recent-commands
# fallback) both the passive 3-row glance `_smarthistory_dropdown_render`
# shows on a fresh empty prompt AND the deeper paging pool
# `_smarthistory_fetch_prediction_pool` fetches need. Parameterized on
# `$1` (the candidate limit) instead of each call site hardcoding its
# own. Sets `REPLY` to the raw, already `cut -f2`'d command list (one
# per line) — same shape the old inline version produced.
_smarthistory_predict_raw() {
    local limit=$1
    local -a _sm_predict_scope_args
    case "$_smarthistory_mode" in
        sess)   _sm_predict_scope_args=(--session) ;;
        dir)    _sm_predict_scope_args=(--directory "$PWD") ;;
        global) _sm_predict_scope_args=() ;;
    esac
    if [[ -n "$_smarthistory_last_cmd" ]]; then
        _smarthistory_capture next "$_smarthistory_last_cmd" --limit "$limit" "${_sm_predict_scope_args[@]}"
        _smarthistory_reply_field2
    else
        local -a _sm_frequent_scope_args
        case "$_smarthistory_mode" in
            dir) _sm_frequent_scope_args=(--directory "$PWD") ;;
            *)   _sm_frequent_scope_args=() ;;
        esac
        _smarthistory_capture next --limit "$limit" "${_sm_frequent_scope_args[@]}"
        _smarthistory_reply_field2
    fi
}

_smarthistory_dropdown_render() {
    # See `_smarthistory_dropdown_paint` for why we disable
    # `xtrace` here too — the render function calls paint, and
    # the assignments in this function (the `args` array, the
    # `raw` capture, the `_smarthistory_dropdown_candidates`
    # assignment) would otherwise be traced as debug noise on
    # every keystroke when the user has `set -x` enabled.
    # Same save/restore dance as the paint function.
    local _sm_dropdown_xtrace_was=$options[xtrace]
    setopt NO_XTRACE
    [[ "$_smarthistory_dropdown_enabled" = "1" ]] || return
    if (( _smarthistory_filtering )); then
        _smarthistory_filter_render
        [[ "$_sm_dropdown_xtrace_was" == "on" ]] && setopt XTRACE
        return
    fi
    # Suppressed by an explicit Esc/Ctrl-K dismissal earlier in this
    # same command line — stay closed until `_smarthistory_precmd`
    # resets the flag for the next prompt. See
    # `_smarthistory_dropdown_suppressed`'s declaration above.
    [[ $_smarthistory_dropdown_suppressed -eq 1 ]] && return
    # POSTDISPLAY always renders after the buffer's current end, so
    # the menu only makes sense with the cursor there — same
    # constraint zsh-autosuggestions' ghost text has, for the same
    # reason.
    if [[ $CURSOR -ne $#BUFFER ]]; then
        _smarthistory_dropdown_clear
        return
    fi
    # Privacy convention: never suggest for a space-prefixed line
    # (see the precmd hook's HIST_NO_STORE handling above).
    if [[ "$LBUFFER" == [[:space:]]* ]]; then
        _smarthistory_dropdown_clear
        return
    fi
    # An empty command line is a special case, independent of
    # `dropdown.minchars` (which gates the NORMAL search below —
    # `minchars=0` would otherwise also mean "show every history row
    # on an empty line," which is a different, unwanted feature).
    # With nothing typed there's no search to run at all; the only
    # thing worth showing is a "what's next" prediction, gated only on
    # opt-in — NOT on whether `_smarthistory_last_cmd` is set. A brand
    # new shell (nothing run yet this session) has no successor to
    # predict from, but still falls through to the frequent-commands
    # fallback below rather than showing nothing.
    if (( $#LBUFFER == 0 )); then
        if [[ "$_smarthistory_dropdown_predict_enabled" != "1" ]]; then
            _smarthistory_dropdown_clear
            return
        fi
    elif (( $#LBUFFER < _smarthistory_dropdown_minchars )); then
        _smarthistory_dropdown_clear
        return
    fi
    local raw
    # Which kind of box this render is about to draw — read by the
    # `_smarthistory_dropdown_active_kind` assignment below, which in
    # turn decides the box's border color (see that variable's own
    # doc comment). "predict" for the passive glance, "search" for a
    # normal typed-search result set.
    local _sm_dropdown_kind="search"
    if (( $#LBUFFER == 0 )); then
        _sm_dropdown_kind="predict"
        # Prediction branch (`dropdown.predict=on`, reached only when
        # the gate above already confirmed it's enabled): same
        # successor-frequency data Ctrl-S (`_smarthistory_next_history`)
        # uses, via `smarthistory next`. That command's output is
        # `<freq>\t<command>`, not the `<diff>  <exit_code>  <command>`
        # shape `smarthistory search` produces — `cut -f2` strips the
        # frequency column down to bare command lines. Those don't
        # match the 2-space-run pattern the parse loop below expects,
        # so they fall through its own defensive fallback and render
        # as plain command text with no age/exit-code marker — which
        # is correct here: a prediction isn't tied to one specific
        # past run. Hardcoded to 3 candidates (not `dropdown.limit`):
        # a "what's next" hint at the very start of a line is meant
        # to be a quick glance, not a long list to scan.
        #
        # Scoped to the current search mode, same
        # `--session`/`--directory` mapping the normal search branch
        # below uses — a SESS-scoped prediction only ever suggests a
        # successor actually observed in this session, not one
        # pulled in from an unrelated concurrently-active pane.
        _smarthistory_predict_raw 3
        raw=$REPLY
    else
        local -a args
        # `--prefix`: match commands that START WITH what's typed, not a
        # substring anywhere in the command — a plain substring match
        # made "ls" match `open "http://.../details"` (contains "ls"
        # inside the URL), which is surprising for a live as-you-type
        # completion (unlike Up/Down's keypress-triggered walk, which
        # keeps the broader substring match). Only added when
        # `_smarthistory_matchmode` is "prefix" (the default) — Alt-t
        # (`_smarthistory_cycle_matchmode`) toggles it to "substring" for
        # anyone who wants the broader match here too, accepting the
        # above noise tradeoff.
        #
        # `--ansi=off`: the widget always pipes the search call into a
        # `$()`-style capture, which is never a TTY — so `--ansi=full`
        # (and `--ansi=bold`) never actually produce styled SGR output
        # here, they fall back to bracket-wrapped text (`[ls]`) for
        # pipe-safety. Those literal `[`/`]` characters aren't part of
        # the history at all; they were the CLI's non-TTY highlight
        # fallback leaking into what the user sees. `--ansi=off` gives
        # plain, unmodified command text instead. The matched-prefix
        # emphasis `--ansi=full` was trying to provide over a real TTY
        # is recreated properly in `_smarthistory_dropdown_paint` via a
        # `region_highlight` `bold` span over the first `$#LBUFFER`
        # characters of each row — the same mechanism already used to
        # color the box chrome and bold the selected row.
        #
        # `--fields diff,exit_code,command`: `diff` (the "last called" age
        # column, e.g. "5m"/"2h"/"3d") and `exit_code` (drawn as a `+`/`x`
        # marker) are both consumed by `_smarthistory_dropdown_paint`.
        # `diff` and `exit_code` MUST come first, in this order — the CLI
        # joins fields with exactly two spaces and left-pads `diff` for
        # column alignment, but never inserts padding *between* cells, and
        # `exit_code` is always a bare integer (never contains whitespace)
        # — so the first two runs of 2+ spaces in a line unambiguously
        # bound `diff` and `exit_code`, and everything after the second one
        # is the command, even in the rare case the command itself
        # contains a run of 2+ spaces later in the line (we only ever
        # split on the first two such runs).
        _smarthistory_dropdown_rows
        local -i _sm_limit=$REPLY
        args=("$LBUFFER" --limit "$_sm_limit" --fields diff,exit_code,command --ansi=off)
        [[ "$_smarthistory_matchmode" == "prefix" ]] && args+=(--prefix)
        case "$_smarthistory_mode" in
            sess)   args+=(--session) ;;
            dir)    args+=(--directory "$PWD") ;;
            global) ;;
        esac
        _smarthistory_server_nowait=1 _smarthistory_capture search "${args[@]}"
        raw=$REPLY
    fi
    local -a _sm_dropdown_lines
    _sm_dropdown_lines=("${(f)raw}")
    # `${(f)raw}` on an empty string yields one empty element, not
    # zero — drop it so "no matches" is correctly detected below.
    if (( ${#_sm_dropdown_lines} == 1 )) && [[ -z "${_sm_dropdown_lines[1]}" ]]; then
        _sm_dropdown_lines=()
    fi
    # Split each "<diff>  <exit_code>  <command>" line and dedup by
    # COMMAND ONLY, keeping the first (newest, since `search` returns
    # newest-first) occurrence — the same command run N times has N
    # different ages/exit codes, so deduping on the whole line (the
    # old `${(u)...}` one-liner) would stop deduping once the age
    # column was added, reintroducing the duplicate-rows bug this
    # widget already fixed once. The kept occurrence's age/exit code
    # are exactly the correct "last called" values for that command.
    # `_smarthistory_dropdown_candidates` ends up with its original
    # contract unchanged (bare command text only), so no other
    # function (commit/accept widgets, etc.) needs to change.
    _smarthistory_dropdown_candidates=()
    _smarthistory_dropdown_meta=()
    _smarthistory_dropdown_exit=()
    _smarthistory_dropdown_kinds=()
    _smarthistory_dropdown_flags=()
    _smarthistory_dropdown_labels=()
    _smarthistory_dropdown_abouts=()
    local -A _sm_dropdown_seen
    local _sm_dropdown_line _sm_dropdown_diff _sm_dropdown_exit_field _sm_dropdown_cmd
    for _sm_dropdown_line in "${_sm_dropdown_lines[@]}"; do
        if [[ "$_sm_dropdown_line" =~ '^[[:space:]]*([^[:space:]]*)[[:space:]]{2,}([^[:space:]]*)[[:space:]]{2,}(.*)$' ]]; then
            _sm_dropdown_diff=$match[1]
            _sm_dropdown_exit_field=$match[2]
            _sm_dropdown_cmd=$match[3]
        else
            # Defensive fallback (e.g. a row with no diff/exit_code/
            # space runs) — treat the whole line as the command with
            # no age or exit marker, same as this widget's behavior
            # before either column existed.
            _sm_dropdown_diff=""
            _sm_dropdown_exit_field=""
            _sm_dropdown_cmd=$_sm_dropdown_line
        fi
        (( ${+_sm_dropdown_seen[$_sm_dropdown_cmd]} )) && continue
        _sm_dropdown_seen[$_sm_dropdown_cmd]=1
        _smarthistory_dropdown_candidates+=("$_sm_dropdown_cmd")
        _smarthistory_dropdown_meta+=("$_sm_dropdown_diff")
        _smarthistory_dropdown_exit+=("$_sm_dropdown_exit_field")
    done
    local -i _sm_history=${#_smarthistory_dropdown_candidates}
    _smarthistory_complete_todo=()
    if [[ "$_sm_dropdown_kind" == "search" ]] && (( _smarthistory_complete_enabled )); then
        # The arguments go below the first few history rows, or below all
        # of them if there are no arguments.
        local -a _sm_all_candidates=("${_smarthistory_dropdown_candidates[@]}")
        (( _sm_history > _smarthistory_complete_history )) \
            && _smarthistory_dropdown_candidates=("${(@)_smarthistory_dropdown_candidates[1,_smarthistory_complete_history]}")
        local -i _sm_kept=${#_smarthistory_dropdown_candidates}
        # The box can't scroll, so it gets no more rows than it shows.
        local -i _sm_room=100
        [[ "$_smarthistory_dropdown_look" == "box" ]] && _sm_room=$(( _sm_limit - _sm_kept ))
        _smarthistory_complete_fetch $_sm_room
        if (( ${#_smarthistory_dropdown_candidates} == _sm_kept )); then
            _smarthistory_dropdown_candidates=("${_sm_all_candidates[@]}")
        else
            _sm_history=_sm_kept
            _smarthistory_dropdown_meta=("${(@)_smarthistory_dropdown_meta[1,_sm_kept]}")
            _smarthistory_dropdown_exit=("${(@)_smarthistory_dropdown_exit[1,_sm_kept]}")
        fi
    fi
    if (( ${#_smarthistory_dropdown_candidates} == 0 )); then
        _smarthistory_dropdown_clear
        (( _smarthistory_complete_final )) || _smarthistory_complete_later
        return
    fi
    # Optional per-candidate syntax highlighting (`dropdown.highlight=on`):
    # all candidates that aren't already cached go through a single
    # `bat` call (one line per candidate on stdin) rather than one
    # call per row, so the cost is one subprocess PER KEYSTROKE THAT
    # NEEDS IT, not one per row.
    #
    # `_smarthistory_dropdown_hl_cache` (session-wide, keyed by
    # candidate text) usually makes that zero: as a prefix is typed
    # out, each keystroke's candidate set is mostly commands already
    # styled by an earlier keystroke or an earlier prompt, so only
    # genuinely new rows are sent to `bat`. A complete miss (empty
    # cache, or every row new) falls back to the original
    # "send them all in one call" behavior unchanged.
    _smarthistory_dropdown_hl_spans=()
    if [[ "$_smarthistory_dropdown_highlight_enabled" = "1" ]]; then
        local _sm_hl_raw _sm_hl_line _sm_hl_i
        local -a _sm_hl_lines _sm_hl_row_spans _sm_hl_missing
        _sm_hl_missing=()
        for (( _sm_hl_i = 1; _sm_hl_i <= _sm_history; _sm_hl_i++ )); do
            # `(( ${+map[$k]} ))` rather than `[[ -n "${map[$k]}" ]]`:
            # a cached EMPTY span string (the "bat couldn't round-trip
            # this row" negative result) is a real cache hit and must
            # not be retried on every subsequent keystroke.
            (( ${+_smarthistory_dropdown_hl_cache[${_smarthistory_dropdown_candidates[$_sm_hl_i]}]} )) && continue
            _sm_hl_missing+=("${_smarthistory_dropdown_candidates[$_sm_hl_i]}")
        done
        if (( ${#_sm_hl_missing} > 0 )); then
            # Bound the cache before growing it: on overflow drop the
            # whole map (see `_smarthistory_dropdown_hl_cache_max`).
            if (( ${#_smarthistory_dropdown_hl_cache} + ${#_sm_hl_missing} > _smarthistory_dropdown_hl_cache_max )); then
                _smarthistory_dropdown_hl_cache=()
            fi
            _sm_hl_raw=$(printf '%s\n' "${_sm_hl_missing[@]}" \
                | bat --language=bash --color=always --plain --theme "$_smarthistory_dropdown_bat_theme" \
                      --paging=never --tabs=0 2>/dev/null)
            _sm_hl_lines=("${(f)_sm_hl_raw}")
            for _sm_hl_i in {1..${#_sm_hl_missing}}; do
                _sm_hl_line=${_sm_hl_lines[$_sm_hl_i]:-}
                _sm_hl_row_spans=()
                if [[ -n "$_sm_hl_line" ]]; then
                    _smarthistory_ansi_to_spans "$_sm_hl_line" _sm_hl_row_spans
                    # `bat` must not have altered the text (reflowed,
                    # trimmed, ...) — if it doesn't match byte-for-byte,
                    # skip highlighting this row rather than risk
                    # splicing spans against text they don't describe.
                    if [[ "$REPLY" != "${_sm_hl_missing[$_sm_hl_i]}" ]]; then
                        _sm_hl_row_spans=()
                    fi
                fi
                _smarthistory_dropdown_hl_cache[${_sm_hl_missing[$_sm_hl_i]}]="${(F)_sm_hl_row_spans}"
            done
        fi
        for (( _sm_hl_i = 1; _sm_hl_i <= _sm_history; _sm_hl_i++ )); do
            _smarthistory_dropdown_hl_spans+=("${_smarthistory_dropdown_hl_cache[${_smarthistory_dropdown_candidates[$_sm_hl_i]}]}")
        done
        unset _sm_hl_raw _sm_hl_line _sm_hl_i _sm_hl_lines _sm_hl_row_spans _sm_hl_missing
    fi
    _smarthistory_dropdown_visible=1
    # This render (typed-search results, or the passive predict glance
    # on an empty prompt) is now what owns the shared paint state —
    # see `_smarthistory_walking_history`'s doc comment.
    _smarthistory_walking_history=0
    _smarthistory_dropdown_active_kind=$_sm_dropdown_kind
    # A fresh candidate set from a new keystroke always starts
    # unchosen — the user must re-navigate (Up / Down) to pick a
    # row again, even if they had one highlighted before this render.
    # `_selected` is reset alongside `chosen`, not just clamped to the
    # new (possibly shorter) list: leaving it pointing at the old row
    # meant the next Up/Down press — whose "first press selects the
    # top row" rule keys off `chosen == 0` — would skip straight past
    # row 1 to the stale row, and (before `_smarthistory_dropdown_commit`
    # grew its own `chosen` guard) let Ctrl-A/Ctrl-E/Right/Left commit
    # a row that was no longer highlighted. A fresh render is a fresh
    # navigation start; `_selected == 0` is what every navigation
    # widget assumes when `chosen == 0`.
    _smarthistory_dropdown_chosen=0
    _smarthistory_dropdown_selected=0
    _smarthistory_dropdown_top=0
    _smarthistory_dropdown_paint
    (( _smarthistory_complete_final )) || _smarthistory_complete_later
    [[ "$_sm_dropdown_xtrace_was" == "on" ]] && setopt XTRACE
    unset _sm_dropdown_xtrace_was
}

# Register `hookfn` to run after `widget`'s real handler, without
# ever nesting a second smarthistory-owned wrapper function around an
# existing one. `.widget` is only valid as an argument TO `zle` (to
# call a builtin bypassing overrides), not as a `zle -N` target
# directly — a plain `zle -N $orig .$widget` fails with "No such
# shell function". The fix (the same dot-call trick
# zsh-autosuggestions uses in src/bind.zsh): define a tiny dispatcher
# function whose body does the dot-call, then register THAT function
# as the widget — but unlike a naive per-feature wrap-the-current-
# widget approach, there is only ever ONE dispatcher per widget, fed
# by a growable list of hook function names, so re-sourcing this
# file (or having multiple smarthistory features hook the same
# widget, e.g. both `dropdown` and `commentexpand` on `self-insert`)
# never creates a second layer.
#
# This matters because zsh resolves a `zle`-invoked function by NAME
# at call time, not by a snapshotted reference. An earlier version of
# this file wrapped each feature's own wrapper around whatever was
# currently bound, using a fixed per-feature function name. That's
# safe for a single feature re-sourced alone, but with two features
# each wrapping the OTHER's wrapper, a second `eval "$(smarthistory
# init zsh)"` in the same shell would redefine both wrapper functions
# in place while each one's body still referenced the other's name —
# producing a two-function call cycle and a hard "maximum nested
# function level reached" crash on the very next keystroke. A single
# dispatcher that only ever wraps the pristine original widget once,
# plus an idempotent (dedup by name) hook list appended to on every
# source, has no such cycle to form.
_smarthistory_register_hook() {
    local widget=$1 hookfn=$2
    local safe=${widget//-/_}
    local dispatch="_smarthistory_dispatch_${safe}"
    local orig="_smarthistory_orig_${safe}"
    local hooks_name="_smarthistory_hooks_${safe}"
    typeset -g $hooks_name
    if [[ "${widgets[$widget]:-}" != "user:${dispatch}" ]]; then
        local has_orig=1
        case ${widgets[$widget]:-} in
            builtin)
                eval "${orig}() { zle .${widget} }"
                zle -N $orig $orig
                ;;
            user:*)
                zle -N $orig ${widgets[$widget]#user:}
                ;;
            "")
                # No existing definition at all — the normal case
                # for special hook-only widgets (`zle-line-init`,
                # `zle-line-finish`, `zle-keymap-select`, ...) on a
                # shell where nothing else has hooked them yet.
                # There's no underlying behavior to call through to
                # (unlike `self-insert` etc, `.${widget}` isn't a
                # real builtin for these), so the dispatcher below
                # skips the passthrough call entirely and only runs
                # the registered hooks.
                has_orig=0
                ;;
            *) return ;;
        esac
        if (( has_orig )); then
            eval "${dispatch}() {
                zle ${orig} -- \"\$@\"
                local _sm_hook
                for _sm_hook in \${(s: :)${hooks_name}}; do
                    \$_sm_hook
                done
            }"
        else
            eval "${dispatch}() {
                local _sm_hook
                for _sm_hook in \${(s: :)${hooks_name}}; do
                    \$_sm_hook
                done
            }"
        fi
        zle -N $widget $dispatch
    fi
    local current="${(P)hooks_name}"
    [[ " $current " == *" $hookfn "* ]] || eval "${hooks_name}=\"\${${hooks_name}} ${hookfn}\""
}
# Applies the history box's pending PROMPT change once per redraw —
# see `_smarthistory_prompt_box_flush`.
_smarthistory_register_hook zle-line-pre-redraw _smarthistory_prompt_box_flush
# Clear a stray box on any buffer edit, UNCONDITIONALLY — i.e. even
# when `dropdown.enabled=0` (the default), unlike the render hooks
# registered just below this block. Up/Down's real-history preview box
# (`_smarthistory_history_walk_paint`, further down this file) is
# always active regardless of `dropdown.enabled` — plain history
# recall isn't an opt-in feature — so without this, editing a recalled
# command (typing over it, Backspace, …) would leave a now-stale box
# sitting on screen forever whenever the (opt-in) typed-search dropdown
# happens to be off, since nothing else would ever clear it.
# `_smarthistory_dropdown_clear` is safe to call unconditionally even
# when nothing is showing (see its own doc comment), so this is a
# harmless no-op the vast majority of keystrokes.
for _smarthistory_dropdown_w in self-insert self-insert-unmeta \
    backward-delete-char vi-backward-delete-char delete-char backward-kill-word \
    kill-whole-line bracketed-paste; do
    _smarthistory_register_hook $_smarthistory_dropdown_w _smarthistory_dropdown_clear
done
unset _smarthistory_dropdown_w
if [[ "$_smarthistory_dropdown_enabled" = "1" ]]; then
    for _smarthistory_dropdown_w in self-insert self-insert-unmeta \
        backward-delete-char vi-backward-delete-char delete-char backward-kill-word \
        kill-whole-line bracketed-paste; do
        _smarthistory_register_hook $_smarthistory_dropdown_w _smarthistory_dropdown_render
    done
    unset _smarthistory_dropdown_w
    # `dropdown.predict=on` shows predictions on an EMPTY line, but
    # none of the widgets hooked above ever fire on a fresh prompt —
    # they're all keystroke-driven (self-insert et al.), so without
    # this, the prediction only ever appeared after some OTHER
    # widget happened to call `_smarthistory_dropdown_render`
    # explicitly (e.g. Ctrl-g/`_smarthistory_cycle_mode`), never on
    # the very first empty prompt. `zle-line-init` is zsh's special
    # hook widget that fires once whenever zle starts editing a new
    # line — i.e. right after each prompt is drawn — which is
    # exactly the "arrived at a fresh line" moment predictions need.
    # `precmd` (where `_smarthistory_last_cmd` is updated for the
    # command that just finished) always runs before `zle-line-init`,
    # so the prediction is already correct by the time this fires.
    if [[ "$_smarthistory_dropdown_predict_enabled" = "1" ]]; then
        _smarthistory_register_hook zle-line-init _smarthistory_dropdown_render
    fi
    # Pure navigation: move the highlighted row forward/backward
    # (wraparound) and paint — NEVER touch BUFFER. These are what
    # Up/Down (`_smarthistory_up_history` / `_smarthistory_down_history`)
    # call while the dropdown is showing; selecting a candidate is
    # exclusively a cursor-key action now (Tab used to double as a
    # forward-cycle key too — see `_smarthistory_dropdown_accept`
    # below for why that changed).
    #
    # The two are exact mirror images. Each anchors on the row at the
    # end it is heading toward on its first press (`chosen == 0`) and
    # then steps a single row per press, wrapping only when it runs off
    # that end:
    #
    #   Down: top row (1)      -> 2 -> 3 -> ... -> n -> 1
    #   Up:   bottom row (n)   -> n-1 -> n-2 -> ... -> 1 -> n
    #
    # `navigate_prev` used to decrement unconditionally, so from a
    # fresh box its first press wrapped 0 -> `n-1`: the highlight
    # jumped straight to the OLDEST candidate, and since the row it
    # then left was the one it had just shown, the walk read as
    # non-monotonic next to `Down`'s — the "cursor keys feel
    # unintuitive" report. Anchoring on the bottom row instead means
    # the highlight travels smoothly up the box on successive presses,
    # the same way `Down` travels smoothly down it.
    _smarthistory_dropdown_navigate_next() {
        if (( _smarthistory_dropdown_chosen == 1 )); then
            _smarthistory_dropdown_selected=$(( (_smarthistory_dropdown_selected + 1) % ${#_smarthistory_dropdown_candidates} ))
        fi
        _smarthistory_dropdown_chosen=1
        _smarthistory_dropdown_paint
    }
    _smarthistory_dropdown_navigate_prev() {
        if (( _smarthistory_dropdown_chosen == 1 )); then
            _smarthistory_dropdown_selected=$(( (_smarthistory_dropdown_selected - 1 + ${#_smarthistory_dropdown_candidates}) % ${#_smarthistory_dropdown_candidates} ))
        else
            _smarthistory_dropdown_selected=$(( ${#_smarthistory_dropdown_candidates} - 1 ))
        fi
        _smarthistory_dropdown_chosen=1
        _smarthistory_dropdown_paint
    }
    # Tab has exactly two jobs, and navigation isn't one of them
    # anymore: with a candidate already highlighted (the user
    # navigated there with Up/Down), Tab copies it into BUFFER — via
    # `_smarthistory_dropdown_commit` below, the same "fill in the
    # buffer and close the menu" helper Ctrl-A/Ctrl-E/Right/Left
    # already use — and stops there; it does NOT run the command.
    # (Enter, `_smarthistory_reset_and_accept` further down, commits
    # AND runs in one press when a candidate is already selected —
    # so Tab-then-review-then-Enter and just-Enter are both valid
    # ways to accept a selected candidate; Tab alone is for when you
    # want to see/edit the full command before running it.) With
    # NOTHING highlighted yet (a
    # fresh, not-yet-navigated candidate set — including the common
    # "exactly one candidate matches" case), Tab falls straight
    # through to the normal completion widget, same as when the
    # dropdown isn't showing at all.
    #
    # This replaces an earlier design where Tab ALSO drove selection
    # (cycling candidates forward, plus an auto "expand to the
    # longest common prefix" shortcut on the very first press). That
    # auto-expand degenerates to "the whole candidate" with only one
    # match, so typing a genuinely new argument that happened to be a
    # prefix of exactly one old history entry (e.g. `less /tmp/test2`
    # with `less /tmp/test1` in history) silently replaced the whole
    # buffer with the old line on the very first Tab — before the
    # user had navigated or selected anything. Splitting "select"
    # (Up/Down only) from "commit" (Tab only, and only once something
    # is actually selected) removes that surprise entirely: Tab can
    # never rewrite the buffer to something the user didn't
    # deliberately navigate to first.
    _smarthistory_dropdown_accept() {
        if [[ $_smarthistory_dropdown_visible -eq 1 && $_smarthistory_dropdown_chosen -eq 1 ]] \
            && _smarthistory_dropdown_commit end; then
            return
        fi
        # `_smarthistory_globcomplete_accept` itself falls through to
        # `zle expand-or-complete` when `globcomplete.enabled=off`
        # (the default) or the trailing word isn't glob-like, so this
        # is a behavior-neutral third job for Tab, not a fourth
        # unconditional detour — see its own doc comment.
        local before=$BUFFER
        _smarthistory_globcomplete_accept
        # zsh's completion changed the line: what the list says comes next
        # is out of date.
        if (( _smarthistory_complete_enabled && _smarthistory_dropdown_visible )) && [[ "$BUFFER" != "$before" ]]; then
            _smarthistory_dropdown_render
        fi
    }
    zle -N _smarthistory_dropdown_accept
    bindkey '^I' _smarthistory_dropdown_accept
    # Esc dismisses the menu without touching BUFFER, and keeps it
    # closed for the rest of this command line (see
    # `_smarthistory_dropdown_suppressed`). Nothing was bound to bare
    # Esc before this feature existed, so the "menu not visible"
    # branch is a genuine no-op (preserves prior behavior exactly) —
    # in particular it must NOT set the suppression flag, or pressing
    # Esc before the menu has even appeared would silently disable it
    # for the whole line.
    _smarthistory_dropdown_dismiss() {
        if [[ $_smarthistory_dropdown_visible -eq 1 ]]; then
            _smarthistory_dropdown_clear
            _smarthistory_dropdown_suppressed=1
        fi
    }
    zle -N _smarthistory_dropdown_dismiss
    bindkey '^[' _smarthistory_dropdown_dismiss
    # Shift-Tab is deliberately left unbound by this feature (falls
    # through to zsh's own default, `reverse-menu-complete`, exactly
    # as if the dropdown didn't exist). It used to be a second
    # backward-cycling selection key alongside Tab; now that
    # selection is exclusively Up/Down (cursor keys), there's nothing
    # left for it to do here.
    # Commit the highlighted candidate into BUFFER and close the
    # menu. `$1` decides where CURSOR ends up: "start" -> 0, "end" ->
    # end of the new BUFFER, anything else (including no argument) ->
    # leave CURSOR at whatever value it already had (used by the
    # Right/Left arrow widgets below, which commit without repositioning
    # the cursor at all). Shared by Tab/Ctrl-A/Ctrl-E/Right/Left, and
    # by Enter (`_smarthistory_reset_and_accept`).
    #
    # Refuses (returns 1, leaving BUFFER untouched) unless a row is
    # actually highlighted — the same `chosen == 1` navigate-first
    # rule Tab and Enter already gate on. Without that check here,
    # Ctrl-A/Ctrl-E/Right/Left committed whatever `_selected` happened
    # to hold, and a re-render resets `chosen` to 0 but deliberately
    # leaves `_selected` alone (see `_smarthistory_dropdown_render`),
    # so typing another character after navigating and then pressing
    # Right silently rewrote the buffer to a row that was no longer
    # highlighted. The four callers fall through to their plain zsh
    # behavior (end-of-line / beginning-of-line / forward-char /
    # backward-char) on a refusal, so an unnavigated box no longer
    # hijacks ordinary cursor movement either.
    _smarthistory_dropdown_commit() {
        [[ $_smarthistory_dropdown_visible -eq 1 \
            && $_smarthistory_dropdown_chosen -eq 1 \
            && ${#_smarthistory_dropdown_candidates} -gt 0 ]] || return 1
        local raw=${_smarthistory_dropdown_candidates[$((_smarthistory_dropdown_selected+1))]}
        _smarthistory_unescape "$raw"
        BUFFER=$REPLY
        case "$1" in
            start) CURSOR=0 ;;
            end)   CURSOR=${#BUFFER} ;;
            *)     ;;  # leave CURSOR untouched
        esac
        local _sm_flag=""
        [[ -n "${_smarthistory_dropdown_kinds[$((_smarthistory_dropdown_selected+1))]:-}" ]] \
            && _sm_flag=${_smarthistory_dropdown_flags[$((_smarthistory_dropdown_selected+1))]}
        _smarthistory_dropdown_clear
        _smarthistory_dropdown_selected=0
        # An option that takes a value, or a folder: go on from there.
        [[ "$_sm_flag" == [+/] && "$1" == "end" ]] && _smarthistory_dropdown_render
        return 0
    }
    # ^ `_smarthistory_dropdown_clear` already resets `_chosen`; the
    # explicit `_selected=0` above just picks a sane default row for
    # whenever the menu reopens.
    # Ctrl-E: select the highlighted candidate, cursor at the end.
    # Falls through to zsh's default `end-of-line` when no menu is
    # showing (we're taking over `^E`, so preserve its prior meaning
    # explicitly) — and likewise when the menu IS showing but nothing
    # is highlighted yet (`_smarthistory_dropdown_commit` refuses),
    # so `^E` still means "jump to end of line" on an unnavigated box.
    _smarthistory_dropdown_select_end() {
        if [[ $_smarthistory_dropdown_visible -eq 1 ]] \
            && _smarthistory_dropdown_commit end; then
            return
        fi
        _smarthistory_autosuggest_accept && return
        zle end-of-line
    }
    zle -N _smarthistory_dropdown_select_end
    bindkey '^E' _smarthistory_dropdown_select_end
    # Ctrl-A: select the highlighted candidate, cursor at the start.
    # Falls through to `beginning-of-line` otherwise, same reasoning.
    _smarthistory_dropdown_select_start() {
        if [[ $_smarthistory_dropdown_visible -eq 1 ]] \
            && _smarthistory_dropdown_commit start; then
            return
        fi
        zle beginning-of-line
    }
    zle -N _smarthistory_dropdown_select_start
    bindkey '^A' _smarthistory_dropdown_select_start
    # Ctrl-K: standard kill-line, plus close the dropdown menu first if
    # it's open — and keep it closed for the rest of this command line
    # (see `_smarthistory_dropdown_suppressed`). Nothing was bound to
    # `^K` before this feature (zsh's emacs-mode default is
    # `kill-line`; this dropdown code never touched it), so the
    # fallthrough is `zle kill-line` unconditionally — same "call the
    # currently-registered widget, not a hardcoded builtin" convention
    # the other fallbacks use (see Ctrl-A/Ctrl-E/arrows above). Closing
    # the menu here means every other dropdown-aware binding reverts
    # to its plain zsh meaning on the very next keystroke, since they
    # all branch on `_smarthistory_dropdown_visible`.
    _smarthistory_dropdown_kill_line() {
        if [[ $_smarthistory_dropdown_visible -eq 1 ]]; then
            _smarthistory_dropdown_clear
            _smarthistory_dropdown_suppressed=1
        fi
        zle kill-line
    }
    zle -N _smarthistory_dropdown_kill_line
    bindkey '^K' _smarthistory_dropdown_kill_line
    # Right arrow: select the highlighted candidate WITHOUT moving
    # the cursor — unlike Ctrl-E, CURSOR is left exactly where it was
    # (typically mid-word, right after whatever prefix the user had
    # typed), not jumped to the start or end of the (now longer)
    # committed text. Falls through to normal cursor-right
    # (`forward-char`) when no menu is showing, so ordinary editing
    # is completely unaffected. The actual key bindings (including
    # terminfo/symbolic fallbacks, for terminals that emit a
    # different escape sequence) are registered further down, next
    # to the Up/Down bindings — see the comment there.
    _smarthistory_dropdown_select_end_arrow() {
        if [[ $_smarthistory_dropdown_visible -eq 1 ]] \
            && _smarthistory_dropdown_commit; then
            return
        fi
        _smarthistory_autosuggest_accept && return
        zle forward-char
    }
    zle -N _smarthistory_dropdown_select_end_arrow
    # Left arrow: same commit-without-moving-cursor behavior as Right
    # above (both do exactly the same thing to CURSOR — "leave it" —
    # they only differ in their non-visible-menu fallback). Falls
    # through to normal cursor-left (`backward-char`) otherwise.
    _smarthistory_dropdown_select_start_arrow() {
        if [[ $_smarthistory_dropdown_visible -eq 1 ]] \
            && _smarthistory_dropdown_commit; then
            return
        fi
        zle backward-char
    }
    zle -N _smarthistory_dropdown_select_start_arrow
    # Ctrl-Space: run the FIRST candidate (index 0) immediately,
    # regardless of whatever row Tab/Down navigation may have
    # highlighted — a "just run the top match" shortcut that skips
    # navigating there first. Mirrors `_smarthistory_reset_and_accept`
    # (Enter, defined further down): commit the candidate into
    # BUFFER, reset the cached dropdown/history state, then run it
    # via `zle .accept-line`. Most terminals send NUL (`^@`) for
    # Ctrl-Space, which is unbound in vanilla zsh, so the no-menu
    # case is a genuine no-op — there's no prior behavior to
    # preserve.
    _smarthistory_dropdown_run_first() {
        if [[ $_smarthistory_dropdown_visible -eq 1 && ${#_smarthistory_dropdown_candidates} -gt 0 ]]; then
            local raw=${_smarthistory_dropdown_candidates[1]}
            _smarthistory_unescape "$raw"
            BUFFER=$REPLY
            CURSOR=${#BUFFER}
            if _smarthistory_dropdown_holds 1; then
                _smarthistory_dropdown_clear
                return
            fi
            _smarthistory_reset_state
            _smarthistory_prompt_box_flush
            zle .accept-line
        fi
    }
    zle -N _smarthistory_dropdown_run_first
    bindkey '^@' _smarthistory_dropdown_run_first
fi
# When the dropdown feature is off (the default), nothing else in
# this file touches `^I` — bind the glob-completion widget directly.
# `_smarthistory_globcomplete_accept` itself falls through to `zle
# expand-or-complete` when `globcomplete.enabled=off` or the
# trailing word isn't glob-like, so this reproduces today's exact
# Tab behavior byte-for-byte whenever the new feature isn't in use.
# Guarded on the INVERSE of the dropdown gate so the two paths never
# both try to own `^I` — see the `_smarthistory_dropdown_accept`
# patch above for the dropdown-enabled path.
if [[ "$_smarthistory_dropdown_enabled" != "1" ]]; then
    bindkey '^I' _smarthistory_globcomplete_accept
fi
# Post-hook for the comment-expansion widget below: runs after the
# real self-insert, so `LBUFFER` already includes the just-typed
# character. Only fires on a literal space keystroke, with the
# cursor at the end of the buffer, and only when everything typed so
# far on the line (i.e. `word`, the buffer with the trailing space
# stripped) contains no other whitespace — that's what enforces
# "written to the *begin* of the command line": if an earlier space
# had already been typed, `word` would contain it too, and the guard
# below would fail.
_smarthistory_commentexpand_check() {
    [[ "$_smarthistory_commentexpand_enabled" = "1" ]] || return
    [[ $CURSOR -eq $#BUFFER ]] || return
    # Checking `LBUFFER` for a trailing space (rather than requiring
    # `$KEYS` to be exactly one space) is what makes this robust to
    # typeahead batching: when a slow keystroke handler (e.g. the
    # dropdown feature's synchronous `smarthistory search` call on
    # every character) can't keep up with fast typing, the terminal
    # may deliver several buffered characters to a single
    # `self-insert` invocation, so `$KEYS` won't be a lone space even
    # though the buffer now genuinely ends in one.
    [[ "$LBUFFER" == *' ' ]] || return
    local word=${LBUFFER%' '}
    [[ -n "$word" && "$word" != *[[:space:]]* ]] || return
    local resolved
    resolved=$(_smarthistory_run expand "$word" 2>/dev/null)
    [[ -n "$resolved" ]] || return
    BUFFER="${resolved} "
    CURSOR=$#BUFFER
    # Clear any stale dropdown suggestion the buffer replacement left
    # behind — a no-op when the dropdown feature isn't enabled.
    (( ${+functions[_smarthistory_dropdown_clear]} )) && _smarthistory_dropdown_clear
}
if [[ "$_smarthistory_commentexpand_enabled" = "1" ]]; then
    # `magic-space` (not `self-insert`) is what a plain space
    # keypress actually invokes when it's bound the way oh-my-zsh's
    # `lib/key-bindings.zsh` (and plenty of plain .zshrc setups) bind
    # it — `bindkey ' ' magic-space` is the well-known zsh default for
    # history-bang expansion (e.g. `!!ls` + space). A hook only on
    # `self-insert`/`self-insert-unmeta` would then never fire for the
    # one keystroke this feature cares about, so `magic-space` is
    # wrapped here too — harmless to wrap unconditionally even when
    # space is left on plain `self-insert`, since only one of the two
    # widgets is ever actually bound to the space key at a time.
    for _smarthistory_ce_w in self-insert self-insert-unmeta magic-space; do
        _smarthistory_register_hook $_smarthistory_ce_w _smarthistory_commentexpand_check
    done
    unset _smarthistory_ce_w
fi

_smarthistory_reset_state() {
    _smarthistory_lines=()
    _smarthistory_partial=0
    _smarthistory_index=0
    _smarthistory_query_key=""
    _smarthistory_last_match=""
    _smarthistory_dropdown_clear
    _smarthistory_dropdown_selected=0
    _smarthistory_debug_log "reset_state: cleared all caches"
}

_smarthistory_cycle_mode() {
    local old_mode="$_smarthistory_mode"
    case "$_smarthistory_mode" in
        sess)   _smarthistory_mode="dir" ;;
        dir)    _smarthistory_mode="global" ;;
        global) _smarthistory_mode="sess" ;;
    esac
    _smarthistory_debug_log "cycle_mode: $old_mode -> $_smarthistory_mode"
    _smarthistory_sync_prompt_env
    # Invalidate the match cache; the next Up/Down will re-query under
    # the new scope.
    _smarthistory_reset_state
    # `_smarthistory_reset_state` just cleared the dropdown (if any
    # was showing); re-render immediately under the new scope rather
    # than leaving the buffer bare until the next keystroke. Ctrl-G
    # doesn't fire self-insert, so nothing else would trigger this.
    if [[ "$_smarthistory_dropdown_enabled" = "1" ]]; then
        _smarthistory_dropdown_render
    fi
    # `zle -M` is a transient status-line message (same mechanism the
    # Up/Down widgets use for "no history matches" etc.) — shown until
    # the next keystroke, not a permanent prompt fixture, so there's
    # no leftover text to clean up. `${(U)_smarthistory_mode}`
    # uppercases via a zsh parameter-expansion flag, matching the
    # SESS/DIR/GLOBAL spelling used elsewhere.
    _smarthistory_prompt_box_flush; zle -M "smarthistory mode set to ${(U)_smarthistory_mode}"
}

# Toggle the dropdown's match mode between "prefix" (only commands
# STARTING WITH what's typed) and "substring" (matches anywhere in
# the command — the same broader match Up/Down already uses). A
# no-op when the dropdown itself is off, since match mode has nothing
# to affect in that case; bound unconditionally anyway (not gated
# inside the dropdown-enabled block like the dropdown-specific
# widgets above) so toggling it before turning the dropdown on still
# sticks for when it IS turned on later in the same shell.
_smarthistory_cycle_matchmode() {
    local old_mode="$_smarthistory_matchmode"
    case "$_smarthistory_matchmode" in
        prefix)    _smarthistory_matchmode="substring" ;;
        substring) _smarthistory_matchmode="prefix" ;;
    esac
    _smarthistory_debug_log "cycle_matchmode: $old_mode -> $_smarthistory_matchmode"
    _smarthistory_sync_prompt_env
    if [[ "$_smarthistory_dropdown_enabled" = "1" ]]; then
        # Same re-render-immediately rationale as `_smarthistory_cycle_mode`
        # — Alt-t doesn't fire self-insert, so nothing else would trigger
        # a re-query under the new match mode. Unconditional call (not
        # gated on visibility/minchars): `_smarthistory_reset_state` just
        # cleared `_smarthistory_dropdown_visible` to 0 above, so a
        # visibility check here could never be true anyway —
        # `_smarthistory_dropdown_render` already has its own minchars/
        # cursor-position guards and handles the "nothing to show" case
        # by clearing, exactly like `_smarthistory_cycle_mode` relies on.
        _smarthistory_reset_state
        _smarthistory_dropdown_render
    fi
    # Shown regardless of whether the dropdown is on — the toggle key
    # should always confirm it did something, not just when there's a
    # dropdown to re-render. See `_smarthistory_cycle_mode`'s `zle -M`
    # for why this is transient (no leftover text to clean up).
    _smarthistory_prompt_box_flush; zle -M "smarthistory match set to $_smarthistory_matchmode"
}

# Populate the match cache for the current (mode, pwd, prefix) triple.
# Sets _smarthistory_lines and resets _smarthistory_index to 0.
# Called by both Up and Down whenever the cache is stale.
#
# The cache is keyed on the *original* prefix (the LBUFFER at the
# time the user typed before pressing Up), not the current LBUFFER.
# After the first Up, BUFFER contains a full match (e.g. "test-thing-1"),
# not the original prefix ("test"). Re-priming on that would search
# for the full string and return only itself, making Up a no-op.
# To detect "user pressed Up again" vs "user typed new text", we
# compare BUFFER to the most recent match we set; if they match,
# the user just pressed Up/Down and we keep walking.
# Debug logging. Set SMARTHISTORY_DEBUG=1 in the environment to
# enable. The log file is created on first use and appended to.
# Use a small `tail -f ~/.local/cache/smarthistory/widget-debug.log`
# from another terminal to watch what the widget is doing.
_smarthistory_debug_log() {
    [ "$SMARTHISTORY_DEBUG" = "1" ] || return 0
    local msg="$1"
    local logfile="$HOME/.local/cache/smarthistory/widget-debug.log"
    # Best-effort: don't fail the widget if the log can't be written.
    {
        print -r -- "$(date '+%H:%M:%S') $msg" >> "$logfile" 2>/dev/null
    } || true
}

# Fetch the newest `$2` matches (0: all) for the prefix `$1` in the
# current scope into the array `reply`.
_smarthistory_fetch_matches() {
    local args=("$1" --limit "$2" --no-highlight)
    case "$_smarthistory_mode" in
        sess)   args+=(--session) ;;
        dir)    args+=(--directory "$PWD") ;;
        global) ;;
    esac
    _smarthistory_debug_log "running: smarthistory search ${args[*]}"
    _smarthistory_capture search "${args[@]}"
    # Without the check, no match would become one empty match.
    reply=()
    [[ -n "$REPLY" ]] && reply=("${(f)REPLY}")
}

# How many matches the first Up/Down loads. Loading a long history takes
# a noticeable moment, and few walks go further than this.
_smarthistory_first_page=200
_smarthistory_lines=()
_smarthistory_partial=0
_smarthistory_prefix=""

# Load the rest of the matches once the walk gets close to the end of
# the first page (the box shows two entries beyond the current one).
_smarthistory_load_older() {
    (( _smarthistory_partial && _smarthistory_index + 3 > ${#_smarthistory_lines} )) || return 0
    _smarthistory_partial=0
    local -a reply
    _smarthistory_fetch_matches "$_smarthistory_prefix" 0
    # Other shells may have added commands at the top since. Continue
    # after the entry that was last, wherever it is now.
    local -i n=${#_smarthistory_lines} at
    at=${reply[(ieb:n:)${_smarthistory_lines[-1]}]}
    (( at > ${#reply} )) && at=n
    _smarthistory_lines+=("${(@)reply[at+1,-1]}")
}

_smarthistory_prime_cache() {
    # Two checks decide whether to re-query:
    #
    # 1. Did the user just press Up/Down (no new typing)? If BUFFER
    #    still equals the last match we showed, the user pressed
    #    Up/Down again. The cached results are still valid; we just
    #    need to advance the index. (Without this check, the
    #    second press would re-query with the previous match as
    #    the new prefix, returning only that one row and effectively
    #    making Up a no-op.)
    #
    # 2. Has the (mode, pwd, prefix) triple changed since the last
    #    query? If the user `cd`'d, switched scope (Ctrl+G), or
    #    typed a new prefix, the cached results may be stale.
    #
    # The first check fires for the common "press Up again" case.
    # The second check fires when state has actually changed.
    if [ -n "$_smarthistory_last_match" ] && [ "$BUFFER" = "$_smarthistory_last_match" ]; then
        _smarthistory_debug_log "prime_cache: BUFFER == last_match, advancing without re-query"
        return
    fi
    local query_key="$_smarthistory_mode|$PWD|$LBUFFER"
    _smarthistory_debug_log "prime_cache: BUFFER=[$BUFFER] LBUFFER=[$LBUFFER] PWD=[$PWD] mode=[$_smarthistory_mode] query_key=[$query_key] cached=[$_smarthistory_query_key]"
    if [ "$query_key" = "$_smarthistory_query_key" ]; then
        _smarthistory_debug_log "prime_cache: cache HIT, skipping re-query"
        return
    fi
    # Re-query with the current LBUFFER (which is the user's typed
    # prefix, since neither check fired).
    _smarthistory_debug_log "prime_cache: cache MISS"
    local -a reply
    _smarthistory_prefix=$LBUFFER
    _smarthistory_fetch_matches "$_smarthistory_prefix" $_smarthistory_first_page
    _smarthistory_lines=("${(@)reply}")
    _smarthistory_partial=$(( ${#reply} >= _smarthistory_first_page ))
    _smarthistory_index=0
    _smarthistory_query_key="$query_key"
    _smarthistory_last_match=""
    _smarthistory_debug_log "prime_cache: got ${#_smarthistory_lines} match(es) (LBUFFER=[$LBUFFER], PWD=[$PWD])"
}

_smarthistory_unescape() {
    # The CLI escapes newlines in
    # multiline commands as the
    # two-character sequence `\n`
    # so a single row fits on one
    # line of CLI output and the
    # `(f)` record splitter sees
    # exactly one match per row.
    # Here we convert the escape
    # back to a real newline so the
    # zsh line editor renders the
    # command as the user originally
    # typed it: with multiple
    # physical lines.
    #
    # Zsh's `${var//pattern/repl}`
    # expansion treats the
    # backslashes in `\\n` as
    # literal two-character
    # patterns, and the `$'\n'`
    # replacement is an ANSI-C
    # quoted string that yields a
    # real newline.
    #
    # Result goes to `$REPLY` (same convention as
    # `_smarthistory_strip_ansi`) rather than stdout: the dropdown
    # paints one row per candidate on every keystroke, and a
    # `$(...)` capture per row forked a subshell each time — the
    # bulk of the per-keystroke paint cost. Trailing newlines are
    # still trimmed, exactly as the former `$(...)` capture did.
    REPLY=$1
    REPLY=${REPLY//\\n/$'\n'}
    REPLY=${REPLY//\\r/$'\r'}
    while [[ "$REPLY" == *$'\n' ]]; do
        REPLY=${REPLY%$'\n'}
    done
}


# Populate the prediction dropdown (`dropdown.predict`'s "what
# usually comes next" list — the same rendering
# `_smarthistory_dropdown_render`'s `$#LBUFFER == 0` branch computes,
# normally triggered automatically via `zle-line-init` on a fresh
# prompt) and, if it found at least one candidate, immediately
# highlight the most probable one — the box's TOP row, as if the user
# had explicitly navigated there with Down already. Called by
# `_smarthistory_down_history`
# when it's about to hit "nothing more to show" walking real history
# forward: rather than just clearing the line, Down continues past
# the newest real command into "what usually comes after it," a
# natural extension of "further forward than the most recent thing
# that happened" into "the (predicted) future."
#
# Returns success (0) only when a candidate was actually found and
# highlighted; the caller falls back to its own default behavior
# (clearing the line) on failure (1). Guarded on `LBUFFER` being
# empty here (not just inside `_smarthistory_dropdown_render`, which
# would otherwise run its *typed-search* branch instead) — this must
# never fire for a non-empty, no-real-matches search.
_smarthistory_try_activate_predictions() {
    [[ "$_smarthistory_dropdown_enabled" = "1" ]] || return 1
    [[ -z "$LBUFFER" ]] || return 1
    _smarthistory_fetch_prediction_pool
    (( ${#_smarthistory_prediction_lines} == 0 )) && return 1
    _smarthistory_prediction_index=1
    _smarthistory_prediction_walk_paint
    return 0
}

# Fetch a deeper "what usually comes next" pool than the 3-row passive
# glance `_smarthistory_dropdown_render` shows on a fresh empty prompt
# — populates `_smarthistory_prediction_lines` so Down can keep moving
# one rank at a time through further candidates
# (`_smarthistory_prediction_next`) instead of stopping once the
# initial 3 are exhausted. 15 is a generous but bounded look-ahead:
# `smarthistory next` ranks by frequency, so candidates past the first
# dozen or so are rarely worth scrolling to, and an unbounded fetch
# would turn a quick "what usually comes next" glance into a full
# history browse — that's already what plain Up/Down real-history
# walking is for.
_smarthistory_fetch_prediction_pool() {
    _smarthistory_predict_raw 15
    _smarthistory_prediction_lines=("${(f)REPLY}")
    # `${(f)REPLY}` on an empty string yields one empty element, not
    # zero — drop it, same fix `_smarthistory_dropdown_render` already
    # applies to its own raw-lines split.
    if (( ${#_smarthistory_prediction_lines} == 1 )) && [[ -z "${_smarthistory_prediction_lines[1]}" ]]; then
        _smarthistory_prediction_lines=()
    fi
    _smarthistory_prediction_index=0
}

# Build the 3-item window containing the currently selected rank in
# `_smarthistory_prediction_lines` and paint it through the same box
# `_smarthistory_history_walk_paint` draws for real history, reusing
# its module-level state instead of a second rendering path.
#
# The pool is ranked most-probable-first, and the box shows rank
# increasing DOWNWARD: the most probable suggestion is the TOP row,
# the next most probable the middle, the next the bottom. Ranks are
# grouped into 3-row pages, and `_smarthistory_prediction_index` is
# the 1-based rank of the SELECTED row — so the highlight moves down
# one visible row per Down press (top -> middle -> bottom -> first row
# of the next page) and back up per Up press, rather than staying
# pinned to one edge of a sliding window.
#
# A short tail is left-aligned (the window's last row clamped to the
# final rank) so the last page still shows a full 3 rows when it can,
# with the selected rank always present and its row derived from the
# same window base. The previous layout appended the window
# furthest-rank-first, which put the MOST probable suggestion at the
# BOTTOM and the selected row permanently at the bottom edge — both
# the opposite of the rank order above and of how the highlight is
# expected to move.
_smarthistory_prediction_walk_paint() {
    _smarthistory_dropdown_candidates=()
    _smarthistory_dropdown_meta=()
    _smarthistory_dropdown_exit=()
    _smarthistory_dropdown_hl_spans=()
    _smarthistory_dropdown_kinds=()
    local n=${#_smarthistory_prediction_lines}
    # Rank shown at the TOP row of the box: the selected rank rounded
    # down to its 3-rank page boundary...
    local base=$(( _smarthistory_prediction_index - (_smarthistory_prediction_index - 1) % 3 ))
    # ...then clamped so the window ends exactly at the last rank when
    # fewer than three ranks remain (a partial tail page), which both
    # keeps `selected` in range and avoids showing two rows where the
    # selected one would otherwise fall off the end.
    if (( base + 2 > n )); then
        base=$(( n - 2 ))
        (( base < 1 )) && base=1
    fi
    local off idx
    for off in 0 1 2; do
        idx=$(( base + off ))
        (( idx <= n )) && _smarthistory_dropdown_candidates+=("${_smarthistory_prediction_lines[$idx]}")
    done
    _smarthistory_dropdown_selected=$(( _smarthistory_prediction_index - base ))
    _smarthistory_dropdown_chosen=1
    _smarthistory_dropdown_visible=1
    # Predictions now own the shared paint state, not real-history
    # walking — see `_smarthistory_walking_history`'s doc comment.
    _smarthistory_walking_history=0
    _smarthistory_dropdown_active_kind="predict"
    _smarthistory_dropdown_paint
}

# Move the highlight one rank down the prediction pool (Down). Never
# wraps: the pool holds up to 15 ranks, far more than the 3 visible at
# once, so wrapping back to the most probable suggestion after
# stepping past the least probable one would read as far more broken
# than simply stopping. At the end of the pool, stays put and warns —
# same convention as `_smarthistory_up_history`'s oldest-real-history
# entry boundary.
_smarthistory_prediction_next() {
    local n=${#_smarthistory_prediction_lines}
    if (( _smarthistory_prediction_index >= n )); then
        _smarthistory_prediction_walk_paint
        _smarthistory_prompt_box_flush; zle -M "no more suggestions"
        return
    fi
    _smarthistory_prediction_index=$(( _smarthistory_prediction_index + 1 ))
    _smarthistory_prediction_walk_paint
}

# Move the highlight one rank up the prediction pool (Up). The very
# top (rank 1, most probable) is handled by the caller
# (`_smarthistory_up_history`), which exits predictions entirely
# instead of calling this — the `> 1` guard here is defensive only.
_smarthistory_prediction_prev() {
    (( _smarthistory_prediction_index > 1 )) && _smarthistory_prediction_index=$(( _smarthistory_prediction_index - 1 ))
    _smarthistory_prediction_walk_paint
}

# Build the 3-item (or fewer, near the end of the match list) sliding
# window around the current real-history position and paint it through
# the exact same box `_smarthistory_dropdown_paint` already draws for
# the typed-search dropdown, reusing its module-level state
# (`_smarthistory_dropdown_candidates` etc.) instead of a second
# rendering path. Called by `_smarthistory_up_history`/
# `_smarthistory_down_history` right after they've already updated
# `_smarthistory_index`/`BUFFER` exactly as they always have — this only
# adds a read-only preview on top; it never feeds back into which
# command gets recalled.
#
# `_smarthistory_lines` is newest-first, so a larger index is an OLDER
# entry. The window is the current index plus the next two older
# entries, clamped to the end of the list. Candidates are appended
# oldest-first so `_smarthistory_dropdown_paint`'s plain top-to-bottom
# render puts the oldest of the three at the top and the current
# selection — always the last entry appended — at the bottom.
_smarthistory_history_walk_paint() {
    _smarthistory_dropdown_candidates=()
    # No exit-code / age / highlight-span columns for the real-history
    # box (v1): `smarthistory search`'s plain output (what
    # `_smarthistory_prime_cache` already calls for Up/Down) doesn't
    # carry those fields, unlike the typed-search dropdown's own richer
    # query. `_smarthistory_dropdown_paint` already degrades cleanly to
    # a plain list when these are empty (confirmed by reading it), so
    # resetting them here is all that's needed — no new query, no new
    # column logic.
    _smarthistory_dropdown_meta=()
    _smarthistory_dropdown_exit=()
    _smarthistory_dropdown_hl_spans=()
    _smarthistory_dropdown_kinds=()
    local n=${#_smarthistory_lines}
    local off idx
    for off in 2 1 0; do
        idx=$((_smarthistory_index + off))
        (( idx <= n )) && _smarthistory_dropdown_candidates+=("${_smarthistory_lines[$idx]}")
    done
    # The current selection (`off == 0`) is always appended last,
    # regardless of how many of the two older preview rows got clamped
    # away near the end of the list — so the last array slot is always
    # the right one to highlight.
    _smarthistory_dropdown_selected=$(( ${#_smarthistory_dropdown_candidates} - 1 ))
    _smarthistory_dropdown_chosen=1
    _smarthistory_dropdown_visible=1
    # Claim the shared paint state for real-history walking — see
    # `_smarthistory_walking_history`'s doc comment. Set every call
    # (not just the first), since `_smarthistory_dropdown_clear`
    # (called by the outer `else` branch below on some paths) would
    # otherwise leave it cleared right up until this same widget
    # invocation's own repaint.
    _smarthistory_walking_history=1
    _smarthistory_dropdown_active_kind="history"
    _smarthistory_dropdown_paint
}
_smarthistory_up_history() {
    # When the live dropdown is showing, Up navigates the candidate
    # list backward (`_smarthistory_dropdown_navigate_prev`) instead
    # of walking the (separate, keypress-only) Up/Down history cache
    # below. Selecting a dropdown candidate is exclusively a Up/Down
    # action now — Tab used to double as a forward-cycle key too; see
    # `_smarthistory_dropdown_accept`'s doc comment for why that
    # changed. Everything below this branch is completely unchanged
    # from before the dropdown feature existed.
    #
    # EXCEPT when `LBUFFER` is empty AND the dropdown hasn't been
    # explicitly navigated yet (`_smarthistory_dropdown_chosen == 0`):
    # `_smarthistory_dropdown_render` shows a dropdown on an empty
    # line only for `dropdown.predict` (a "what usually comes next"
    # hint — the normal typed-search dropdown never activates with
    # zero characters, even with `dropdown.minchars=0`). Routing Up
    # into that PASSIVELY-shown hint meant Up could never recall the
    # command you just ran — the most basic, universally-expected
    # shell keybinding there is — the instant `dropdown.predict`
    # happened to have a suggestion for it. An empty line with
    # nothing explicitly selected always means "walk real history."
    #
    # `chosen == 1` means the user (or `_smarthistory_down_history`'s
    # own fallthrough-into-predictions, below) has explicitly entered
    # the prediction list. There, Up is the exact inverse of Down:
    # the box ranks suggestions most-probable-first top-to-bottom and
    # Up moves the highlight one rank UP the list (bottom row -> middle
    # -> top, then the bottom row of the previous page), so pressing
    # Down then Up returns to the row you came from. At rank 1 — the
    # most probable suggestion, the box's top row — there is no higher
    # rank to move to, so one more Up EXITS predictions into the real
    # history box (the mirror image of Down's own "exhaust real
    # history, fall into predictions" transition): the youngest history
    # entry is recalled, shown at the bottom of its list exactly like
    # every other real-history walk, instead of wrapping around to the
    # least probable suggestion forever.
    if [[ "$_smarthistory_dropdown_enabled" = "1" && $_smarthistory_dropdown_visible -eq 1 \
        && $_smarthistory_walking_history -eq 0 \
        && ( -n "$LBUFFER" || $_smarthistory_dropdown_chosen -eq 1 ) ]]; then
        if [[ -z "$LBUFFER" && $_smarthistory_dropdown_chosen -eq 1 \
            && $_smarthistory_prediction_index -eq 1 ]]; then
            _smarthistory_dropdown_clear
            # Resume real-history walking at exactly the entry Down
            # couldn't get past (rather than skipping beyond it): the
            # shared logic below always increments `_smarthistory_index`
            # once before displaying, so pre-decrement it here first.
            # `_smarthistory_index` is left untouched by
            # `_smarthistory_down_history`'s boundary branch — it's
            # still whatever real-history position triggered the
            # transition into predictions (or 0, if Down was pressed
            # first with nothing navigated at all, in which case
            # there's nothing to "resume" and the increment below just
            # lands on the youngest entry).
            (( _smarthistory_index > 0 )) && _smarthistory_index=$((_smarthistory_index - 1))
            _smarthistory_debug_log "up: exiting predictions at rank 1, resuming real history"
            # Falls through to the shared real-history logic below —
            # no `return` here.
        elif [[ -z "$LBUFFER" ]]; then
            # Mid-list (not at rank 1): move the highlight one rank up
            # within `_smarthistory_prediction_lines` instead of the
            # generic wraparound cycle — see
            # `_smarthistory_prediction_prev`.
            _smarthistory_prediction_prev
            return
        else
            _smarthistory_dropdown_navigate_prev
            return
        fi
    else
        # Falling through to a real history recall on an empty line
        # supersedes any *passively*-shown prediction dropdown (it
        # was a hint for the now-abandoned empty line) — clear it so
        # its ghost text doesn't linger stale over the recalled
        # command.
        [[ $_smarthistory_dropdown_visible -eq 1 ]] && _smarthistory_dropdown_clear
    fi
    # Always use smarthistory, even with an empty LBUFFER (an empty
    # query means "give me the oldest command in the current scope").
    _smarthistory_prime_cache
    _smarthistory_load_older
    local n=${#_smarthistory_lines}
    if [ $n -eq 0 ]; then
        _smarthistory_prompt_box_flush; zle -M "no history matches"
        return
    fi
    if [ $_smarthistory_index -ge $n ]; then
        # Already at the newest entry; stay put. `_smarthistory_index`
        # doesn't change, so BUFFER doesn't either — but the box DOES
        # need an explicit repaint here despite nothing having moved:
        # `POSTDISPLAY` does not reliably survive the redisplay a `zle
        # -M` status message triggers unless something re-asserts it
        # within this same widget invocation (confirmed empirically —
        # without this call the box visibly vanishes on the press that
        # hits this boundary, which reads as "the whole preview just
        # broke" rather than "you're at the oldest entry").
        _smarthistory_history_walk_paint
        # The previous "no more history" was too generic — it looked
        # like the widget had broken, especially because the box
        # itself stays put at the boundary (index never advances),
        # which users reported as a "wrap to the first element." The
        # actual cause is just that the current scope (SESS / DIR /
        # GLOBAL) is exhausted; the fix is to widen the scope with
        # Ctrl-G. Spell it out so the next step is obvious.
        _smarthistory_prompt_box_flush; zle -M "oldest in ${(U)_smarthistory_mode}; Ctrl-G for broader scope"
        _smarthistory_debug_log "up: at end of list (index=$_smarthistory_index/$n), no-op"
        return
    fi
    _smarthistory_index=$((_smarthistory_index + 1))
    # The CLI escapes newlines in
    # multiline commands; un-escape
    # so the line editor renders
    # the command across multiple
    # physical lines (as the user
    # originally typed it).
    local raw_match=${_smarthistory_lines[$_smarthistory_index]}
    local match
    _smarthistory_unescape "$raw_match"
    match=$REPLY
    BUFFER="$match"
    CURSOR=${#BUFFER}
    # Store the un-escaped version
    # so the next Up/Down cycle
    # detection (`BUFFER ==
    # last_match`) compares apples
    # to apples — both contain real
    # newlines, not `\n` escapes.
    _smarthistory_last_match="$match"
    _smarthistory_debug_log "up: index=$_smarthistory_index/$n BUFFER=[$match]"
    # Preview the next couple of older entries alongside the one just
    # recalled into BUFFER above — purely additive, see
    # `_smarthistory_history_walk_paint`'s doc comment. The "already at
    # the oldest entry" no-op branch above calls this same helper
    # itself (to keep the box visible there too, see its own comment)
    # rather than falling through to here, since it returns early.
    _smarthistory_history_walk_paint
}
_smarthistory_down_history() {
    # When the live dropdown is showing, Down navigates the candidate
    # list forward (`_smarthistory_dropdown_navigate_next`) — see
    # `_smarthistory_up_history` above for the backward case, why
    # navigation lives here rather than in Tab, and why an empty
    # `LBUFFER` with nothing explicitly chosen yet (a passively-shown
    # `dropdown.predict` hint, never a normal search dropdown) falls
    # through to the real history walk below instead of being
    # intercepted here.
    if [[ "$_smarthistory_dropdown_enabled" = "1" && $_smarthistory_dropdown_visible -eq 1 \
        && $_smarthistory_walking_history -eq 0 \
        && ( -n "$LBUFFER" || $_smarthistory_dropdown_chosen -eq 1 ) ]]; then
        if [[ -z "$LBUFFER" ]]; then
            # Down is the exact inverse of Up inside the prediction
            # list: it moves the highlight one rank DOWN
            # (top row -> middle -> bottom, then the bottom row of the
            # next page) toward less probable suggestions, never
            # wrapping — see `_smarthistory_prediction_next`.
            _smarthistory_prediction_next
        else
            _smarthistory_dropdown_navigate_next
        fi
        return
    fi
    [[ $_smarthistory_dropdown_visible -eq 1 ]] && _smarthistory_dropdown_clear
    # Down walks the match list in the *opposite* direction of Up
    # (Up advances through the array from oldest to newest, Down
    # walks back from newest to oldest). At the very start of the
    # list (index 0 in zsh's 1-based array) there's nothing older
    # (more recent) to show walking forward — either because Down was
    # the very first key pressed, or because repeated Down presses
    # walked all the way back to "now."
    _smarthistory_prime_cache
    local n=${#_smarthistory_lines}
    if [ $n -eq 0 ]; then
        _smarthistory_prompt_box_flush; zle -M "no history matches"
        return
    fi
    # Boundary check is `-le 1`, not `-le 0`: valid array indices are
    # 1..n (zsh arrays are 1-based), so once the index is already 1,
    # decrementing would land on 0 — an invalid index that silently
    # reads as empty rather than erroring, which used to produce the
    # exact same visible "buffer cleared" result as this branch and
    # so masked the off-by-one. It matters now because it would skip
    # this branch (and therefore predictions) entirely on the press
    # that should have triggered it.
    if [ $_smarthistory_index -le 1 ]; then
        # Nothing more recent to show walking forward through real
        # history — rather than just clearing the line, continue past
        # "the most recent thing that happened" into "what usually
        # happens next" (`dropdown.predict`), if it's enabled and has
        # a suggestion. This is the ONLY place predictions become
        # reachable via Up/Down: never ambiently, only once real
        # history has been genuinely exhausted going forward (or Down
        # was pressed with nothing navigated at all yet, which is the
        # same "index <= 0" state).
        #
        # BUFFER must be cleared BEFORE attempting this: it may still
        # hold whatever the previous Up/Down press recalled (e.g. a
        # non-empty command), and `_smarthistory_try_activate_predictions`
        # (via `_smarthistory_dropdown_render`) only ever activates
        # predictions for a genuinely empty `LBUFFER` — otherwise
        # it'd run the normal typed-search branch instead (searching
        # for whatever stale text was still in BUFFER) and correctly
        # decline, silently skipping predictions on exactly the press
        # meant to reach them.
        BUFFER=""
        CURSOR=0
        _smarthistory_last_match=""
        # Unlike Up's "already at the oldest entry" no-op branch, this
        # boundary DOES change what's on screen (BUFFER just got
        # cleared above) even when nothing further happens below, so a
        # real-history preview box left over from the previous Up/Down
        # press would now be stale and must go. Safe to call
        # unconditionally even when predictions activate right after:
        # `_smarthistory_dropdown_render` (inside
        # `_smarthistory_try_activate_predictions`) rebuilds the same
        # candidate arrays from scratch for its own render, so this
        # clear is a harmless no-op in that case, not a double-paint.
        _smarthistory_dropdown_clear
        if _smarthistory_try_activate_predictions; then
            _smarthistory_debug_log "down: real history exhausted, activated predictions"
            return
        fi
        # No prediction available (disabled, or nothing to predict) —
        # buffer is already cleared, same as before predictions existed.
        # Mirror the Up boundary's Ctrl-G hint: the user just hit the
        # newest entry in the current scope, and "Ctrl-G for broader
        # scope" is the same way out as the top-of-list case.
        _smarthistory_prompt_box_flush; zle -M "newest in ${(U)_smarthistory_mode} (line cleared); Ctrl-G for broader scope"
        _smarthistory_debug_log "down: at start of list, cleared BUFFER"
        return
    fi
    _smarthistory_index=$((_smarthistory_index - 1))
    local raw_match=${_smarthistory_lines[$_smarthistory_index]}
    local match
    _smarthistory_unescape "$raw_match"
    match=$REPLY
    BUFFER="$match"
    CURSOR=${#BUFFER}
    _smarthistory_last_match="$match"
    _smarthistory_debug_log "down: index=$_smarthistory_index/$n BUFFER=[$match]"
    # Mirror image of the preview painted at the end of
    # `_smarthistory_up_history` — see its call site for why this isn't
    # needed in the boundary branch above (that path already handles
    # clearing the box itself).
    _smarthistory_history_walk_paint
}
# Reset bindings for accept-line and send-break are defined further
# down (next to the keybindings).
zle -N _smarthistory_up_history
zle -N _smarthistory_down_history
zle -N _smarthistory_cycle_mode
zle -N _smarthistory_cycle_matchmode
# Ctrl-S: insert the most probable next command that follows the
# last executed command in the global history. Each subsequent
# press cycles through the next candidates in order of decreasing
# probability. The cycle resets to the top candidate when a new
# command is actually executed (handled in the precmd hook).
_smarthistory_next_history() {
    if [ -z "$_smarthistory_last_cmd" ]; then
        _smarthistory_prompt_box_flush; zle -M "no previous command yet"
        return
    fi
    # Fetch the candidate list (freq<TAB>command, one per line,
    # sorted by descending frequency). We fetch on every press so
    # that newly-added commands are visible immediately. The awk
    # script extracts just the command field, one per line.
    #
    # Scoped to the current search mode (SESS/DIR/GLOBAL), same
    # `--session`/`--directory` mapping the dropdown's own
    # `smarthistory search` calls use — so Ctrl-S only ever suggests
    # a successor actually observed in this scope (this session, or
    # this directory), not one from an unrelated concurrently-active
    # pane or a different project entirely.
    local -a _sm_next_scope_args
    case "$_smarthistory_mode" in
        sess)   _sm_next_scope_args=(--session) ;;
        dir)    _sm_next_scope_args=(--directory "$PWD") ;;
        global) _sm_next_scope_args=() ;;
    esac
    local -a _smarthistory_candidates
    _smarthistory_candidates=("${(f)$(_smarthistory_run next "$_smarthistory_last_cmd" --limit 10 "${_sm_next_scope_args[@]}" 2>/dev/null | cut -f2)}")
    local n=${#_smarthistory_candidates}
    if [ $n -eq 0 ]; then
        _smarthistory_prompt_box_flush; zle -M "no suggestions after '$_smarthistory_last_cmd'"
        return
    fi
    # Cycle through candidates. Reset on each new command (precmd).
    if [ $_smarthistory_next_index -ge $n ]; then
        _smarthistory_next_index=0
    fi
    local raw_match=${_smarthistory_candidates[$((_smarthistory_next_index + 1))]}
    local match
    _smarthistory_unescape "$raw_match"
    match=$REPLY
    BUFFER="$match"
    CURSOR=${#BUFFER}
    _smarthistory_next_index=$((_smarthistory_next_index + 1))
    _smarthistory_debug_log "next_history: after=[$_smarthistory_last_cmd] picked=[$match] index=$_smarthistory_next_index/$n"
}
zle -N _smarthistory_next_history
# Use terminfo for robust Up/Down key bindings across terminals.
zmodload zsh/terminfo
bind_key_universal() {
    local key_name=$1
    local widget_name=$2
    if [[ -n "${terminfo[$key_name]}" ]]; then
        bindkey "${terminfo[$key_name]}" "$widget_name"
    fi
}
bind_key_universal kcuu1 _smarthistory_up_history
bind_key_universal kcud1 _smarthistory_down_history
# Fallback/alternative bindings
bindkey '<Up>' _smarthistory_up_history
bindkey '<Down>' _smarthistory_down_history
bindkey '^[[A' _smarthistory_up_history
bindkey '^[[B' _smarthistory_down_history
# Ctrl-N / Ctrl-P: mirror Down/Up exactly (same widgets), so the
# dropdown can also be navigated with emacs-style keys. Behavior is
# identical to the arrows in both states: dropdown visible → move the
# highlight (Ctrl-N next / Ctrl-P prev, wraparound); dropdown hidden
# → walk smarthistory's match list like the arrows do.
bindkey '^N' _smarthistory_down_history
bindkey '^P' _smarthistory_up_history
# zsh's own Tab menu (`menu select`) has its own keymap, with only the
# arrows bound. A key missing there leaves the menu and runs its normal
# widget, so with the two bindings above Ctrl-N / Ctrl-P would replace
# the line with a history entry. The keymap exists once `complist` is
# loaded, which zsh may otherwise do only at the first menu. Keys the
# user has already bound there are kept.
if zmodload -i zsh/complist 2>/dev/null; then
    [[ "$(bindkey -M menuselect '^N')" == *undefined-key ]] && bindkey -M menuselect '^N' down-line-or-history
    [[ "$(bindkey -M menuselect '^P')" == *undefined-key ]] && bindkey -M menuselect '^P' up-line-or-history
fi
# Same terminfo + symbolic + raw redundancy for the dropdown's
# Right/Left widgets (registered earlier, in the dropdown-enabled
# block above, via plain `zle -N` — only the actual key bindings live
# here). A single raw `bindkey '^[[C'` isn't enough: depending on
# whether the terminal is in "normal" vs "application" cursor-key
# mode (DECCKM — e.g. left toggled-on by a prior curses/ratatui
# program, like smarthistory's own TUI, not fully resetting it),
# Right/Left can send `^[[C`/`^[[D` OR `^[OC`/`^[OD` instead —
# exactly the ambiguity this same 4-fold pattern already exists to
# paper over for Up/Down.
if [[ "$_smarthistory_dropdown_enabled" = "1" ]]; then
    bind_key_universal kcuf1 _smarthistory_dropdown_select_end_arrow
    bind_key_universal kcub1 _smarthistory_dropdown_select_start_arrow
    bindkey '<Right>' _smarthistory_dropdown_select_end_arrow
    bindkey '<Left>' _smarthistory_dropdown_select_start_arrow
    bindkey '^[[C' _smarthistory_dropdown_select_end_arrow
    bindkey '^[[D' _smarthistory_dropdown_select_start_arrow
    bindkey '^[OC' _smarthistory_dropdown_select_end_arrow
    bindkey '^[OD' _smarthistory_dropdown_select_start_arrow
fi
# ---- Inline autosuggestions (`autosuggest.enabled=on`) ----
#
# Pick the autosuggestion from raw (still `\n`-escaped) candidate
# commands, newest first: the first single-line one that is longer
# than `$BUFFER` and starts with it. Sets `REPLY` to the suffix to
# show (the part not yet typed) and returns 0, or returns 1 with an
# empty `REPLY`. `"$BUFFER"*` is quoted so glob characters typed on
# the line match literally.
_smarthistory_autosuggest_pick() {
    local _sm_cand _sm_full
    for _sm_cand in "$@"; do
        _smarthistory_unescape "$_sm_cand"
        _sm_full=$REPLY
        [[ "$_sm_full" == *$'\n'* ]] && continue
        if (( $#_sm_full > $#BUFFER )) && [[ "$_sm_full" == "$BUFFER"* ]]; then
            REPLY=${_sm_full:$#BUFFER}
            return 0
        fi
    done
    REPLY=""
    return 1
}
# Standalone ghost text, for when the dropdown is off (with it on,
# `_smarthistory_dropdown_paint` draws the suggestion as part of the
# box). Hooked after the edit widgets, which run
# `_smarthistory_dropdown_clear` first, so this always starts from an
# empty POSTDISPLAY. Same guards as the dropdown: cursor at the end,
# non-empty line, no leading space (privacy convention). Always a
# `--prefix` search, whatever `_smarthistory_matchmode` says — a
# suggestion has to extend what was typed.
_smarthistory_autosuggest_render() {
    [[ "$_smarthistory_autosuggest_enabled" = "1" ]] || return
    [[ "$_smarthistory_dropdown_enabled" = "1" ]] && return
    _smarthistory_autosuggest_text=""
    (( CURSOR == $#BUFFER && $#BUFFER > 0 )) || return
    [[ "$BUFFER" == [[:space:]]* ]] && return
    local -a _sm_args _sm_lines
    _sm_args=("$BUFFER" --prefix --limit 5 --fields command --ansi=off)
    case "$_smarthistory_mode" in
        sess)   _sm_args+=(--session) ;;
        dir)    _sm_args+=(--directory "$PWD") ;;
    esac
    # Runs on every key, so a server that hangs must not hold it up.
    _smarthistory_server_nowait=1 _smarthistory_capture search "${_sm_args[@]}"
    _sm_lines=("${(f)REPLY}")
    _smarthistory_autosuggest_pick "${_sm_lines[@]}" || return
    _smarthistory_autosuggest_text=$REPLY
    _smarthistory_dropdown_hl_prune
    POSTDISPLAY=$REPLY
    if [[ -n "$_smarthistory_dropdown_hl_dim" ]]; then
        region_highlight+=("$#BUFFER $(( $#BUFFER + $#POSTDISPLAY )) $_smarthistory_dropdown_hl_dim")
    fi
}
# Redraw whichever ghost text is active after an accept changed the
# line — the dropdown (which paints the suggestion itself) or the
# standalone render.
_smarthistory_autosuggest_refresh() {
    if [[ "$_smarthistory_dropdown_enabled" = "1" ]]; then
        _smarthistory_dropdown_render
    else
        _smarthistory_autosuggest_render
    fi
}
# Accept the whole suggestion: append it, cursor to the end. Returns
# 1 (nothing done) when no suggestion is showing, so callers fall
# through to the key's normal action.
_smarthistory_autosuggest_accept() {
    [[ -n "$_smarthistory_autosuggest_text" ]] && (( CURSOR == $#BUFFER )) || return 1
    BUFFER+=$_smarthistory_autosuggest_text
    CURSOR=$#BUFFER
    _smarthistory_dropdown_clear
    _smarthistory_autosuggest_refresh
    return 0
}
# Accept the suggestion up to the end of its next word (any leading
# whitespace plus one word), leaving the rest shown as ghost text.
_smarthistory_autosuggest_accept_word() {
    [[ -n "$_smarthistory_autosuggest_text" ]] && (( CURSOR == $#BUFFER )) || return 1
    setopt localoptions extendedglob
    local _sm_word=${(M)_smarthistory_autosuggest_text##[[:space:]]#[^[:space:]]##}
    [[ -n "$_sm_word" ]] || _sm_word=$_smarthistory_autosuggest_text
    BUFFER+=$_sm_word
    CURSOR=$#BUFFER
    _smarthistory_dropdown_clear
    _smarthistory_autosuggest_refresh
    return 0
}
_smarthistory_autosuggest_right() {
    _smarthistory_autosuggest_accept || zle forward-char
}
_smarthistory_autosuggest_end() {
    _smarthistory_autosuggest_accept || zle end-of-line
}
_smarthistory_autosuggest_word() {
    _smarthistory_autosuggest_accept_word || zle forward-word
}
zle -N _smarthistory_autosuggest_right
zle -N _smarthistory_autosuggest_end
zle -N _smarthistory_autosuggest_word
if [[ "$_smarthistory_autosuggest_enabled" = "1" ]]; then
    if [[ "$_smarthistory_dropdown_enabled" != "1" ]]; then
        for _smarthistory_autosuggest_w in self-insert self-insert-unmeta \
            backward-delete-char vi-backward-delete-char delete-char backward-kill-word \
            kill-whole-line bracketed-paste; do
            _smarthistory_register_hook $_smarthistory_autosuggest_w _smarthistory_autosuggest_render
        done
        unset _smarthistory_autosuggest_w
        # Right / Ctrl-E: with the dropdown on, its own Right/Ctrl-E
        # widgets already fall back to the suggestion (see
        # `_smarthistory_dropdown_select_end[_arrow]`).
        bind_key_universal kcuf1 _smarthistory_autosuggest_right
        bindkey '^[[C' _smarthistory_autosuggest_right
        bindkey '^[OC' _smarthistory_autosuggest_right
        bindkey '^E' _smarthistory_autosuggest_end
    fi
    bind_key_universal kend _smarthistory_autosuggest_end
    bindkey '^[[F' _smarthistory_autosuggest_end
    bindkey '^[OF' _smarthistory_autosuggest_end
    bindkey '^[f' _smarthistory_autosuggest_word
    bindkey '^[[1;5C' _smarthistory_autosuggest_word
    bindkey '^[[5C' _smarthistory_autosuggest_word
fi
# Ctrl-g: cycle the search scope (SESS -> DIR -> GLOBAL -> SESS) and
# confirm the new scope via a transient `zle -M` message.
bindkey '^G' _smarthistory_cycle_mode
# Alt-t: toggle the dropdown's match mode (prefix <-> substring —
# see `_smarthistory_cycle_matchmode`). Unconditional, like Ctrl-g
# above, not gated behind the dropdown-enabled block — the state still
# changes (and is still confirmed via `zle -M`) even when the dropdown
# is off, it just has nothing to visibly re-render in that case.
# (Ctrl-t is the fzf-style file picker, `_smarthistory_file_picker`.)
bindkey '^[t' _smarthistory_cycle_matchmode
# Ctrl-f: filter the arguments in the dropdown by name or description (see
# `_smarthistory_filter_start`), and the keys while doing so.
if (( _smarthistory_complete_enabled )); then
    for _smarthistory_filter_w in start end insert paste backspace erase next prev accept select; do
        zle -N _smarthistory_filter_$_smarthistory_filter_w
    done
    unset _smarthistory_filter_w
    # Not with Alt: terminals on macOS don't send it unless told to.
    bindkey '^F' _smarthistory_filter_start
    bindkey -N _smarthistory_filter
    bindkey -M _smarthistory_filter -R ' '-'~' _smarthistory_filter_insert
    bindkey -M _smarthistory_filter -R '\M-^@'-'\M-^?' _smarthistory_filter_insert
    bindkey -M _smarthistory_filter \
        '^[[200~' _smarthistory_filter_paste \
        '^?' _smarthistory_filter_backspace '^H' _smarthistory_filter_backspace \
        '^U' _smarthistory_filter_erase '^W' _smarthistory_filter_erase \
        '^N' _smarthistory_filter_next '^P' _smarthistory_filter_prev \
        '^[[B' _smarthistory_filter_next '^[[A' _smarthistory_filter_prev \
        '^[OB' _smarthistory_filter_next '^[OA' _smarthistory_filter_prev \
        '^I' _smarthistory_filter_accept '^M' _smarthistory_filter_accept \
        '^J' _smarthistory_filter_accept \
        '^[' _smarthistory_filter_end '^F' _smarthistory_filter_end \
        '^G' _smarthistory_filter_end \
        '^R' _smarthistory_filter_select '^C' _smarthistory_reset_and_abort_line
fi
# Ctrl-S: insert the most probable next command (see the
# _smarthistory_next_history widget above). On most terminals
# Ctrl-S is the XOFF flow-control character; `stty -ixon` makes
# it available to zle.
stty -ixon 2>/dev/null
bindkey '^S' _smarthistory_next_history
# Reset the cached state whenever the line is accepted (Enter, Ctrl+J)
# or abandoned (Ctrl+C). Without this, the next Up press inherits
# _smarthistory_index from the previous walk and lands on an
# unexpected match.
_smarthistory_reset_and_accept() {
    # `?question<Enter>` at the raw prompt: ask the LLM directly
    # from the console -- no TUI. Checked first, before the
    # dropdown-commit / real accept-line path below, and returns
    # unconditionally on a match. A `?...` line is never a real
    # shell command and must not reach `preexec`/execution (unlike
    # a space-prefixed "don't record" command, which still runs
    # normally -- this one doesn't run at all). Requires non-blank
    # text after the prefix, same gate the TUI's own `?` mode uses
    # (`crate::tui::mode::question::matches`) -- a bare prefix falls
    # through to the normal accept-line path below and just fails
    # as an unknown command, same as today.
    if [[ "$BUFFER" == "${_smarthistory_question_prefix}"* ]]; then
        local question="${BUFFER#"$_smarthistory_question_prefix"}"
        if [[ -n "${question//[[:space:]]/}" ]]; then
            # Recall via Ctrl-P/Up, but don't execute -- `print -s`
            # adds a line to zsh's own interactive history without
            # running it, exactly what's needed here.
            print -s -- "$BUFFER"
            _smarthistory_reset_state
            BUFFER=""
            zle reset-prompt
            # `smarthistory ask` writes its colorized answer (and
            # any pick-list prompt) to stderr, so it lands on the
            # real terminal immediately; only a chosen command (if
            # any) comes back on stdout here, mirroring
            # `_smarthistory_select`'s TUI-draws-to-stderr /
            # chosen-command-on-stdout contract above. stdin is
            # still the real terminal even under this `$()`
            # capture -- same reason `smarthistory tui` can read
            # real keypresses while its own stdout is captured.
            local chosen
            chosen=$(smarthistory ask "$question")
            if [[ -n "$chosen" ]]; then
                BUFFER="$chosen"
                CURSOR=${#BUFFER}
            fi
            zle reset-prompt
            return
        fi
    fi
    # If a dropdown candidate is currently SELECTED (the user
    # explicitly navigated to it with Up/Down — `_smarthistory_dropdown_chosen
    # == 1`), Enter commits it into BUFFER and runs it immediately,
    # same as pressing Tab then Enter separately. This is a fast
    # path on top of Tab's own commit (`_smarthistory_dropdown_accept`);
    # it does NOT reintroduce the bug Tab's redesign fixed, because
    # it's gated on the exact same `chosen == 1` condition Tab uses —
    # Enter on a FRESH, not-yet-navigated dropdown (including the
    # single-candidate case) still just runs whatever's typed, same
    # as before this fast path existed. Must commit BEFORE
    # `_smarthistory_reset_state` below, which clears the dropdown
    # state (candidates, chosen, selected) this reads.
    if [[ "$_smarthistory_dropdown_enabled" = "1" \
        && $_smarthistory_dropdown_visible -eq 1 \
        && $_smarthistory_dropdown_chosen -eq 1 ]]; then
        # Something that needs a value or is dangerous is only inserted;
        # a second Enter runs it.
        if _smarthistory_dropdown_holds $(( _smarthistory_dropdown_selected + 1 )); then
            _smarthistory_dropdown_commit end
            return
        fi
        # `|| true`: `_smarthistory_dropdown_commit` signals its
        # navigate-first refusal with a nonzero return, but the gate
        # above already guarantees success here and the widget's own
        # return status must stay 0 so `zle .accept-line` below always
        # runs.
        _smarthistory_dropdown_commit end || true
    fi
    _smarthistory_debug_log "accept-line: resetting state, BUFFER=[$BUFFER]"
    _smarthistory_reset_state
    _smarthistory_prompt_box_flush
    zle .accept-line
}
_smarthistory_reset_and_break() {
    _smarthistory_debug_log "send-break: resetting state"
    _smarthistory_reset_state
    _smarthistory_prompt_box_flush
    zle .send-break
}
zle -N accept-line _smarthistory_reset_and_accept
zle -N send-break _smarthistory_reset_and_break
# Ctrl-C is undefined-key in vanilla zsh, so wire it to a widget
# that resets state and aborts the current line. This makes Ctrl-C
# behave like Ctrl-G plus a buffer-cancel.
_smarthistory_reset_and_abort_line() {
    _smarthistory_debug_log "ctrl-c: resetting state, BUFFER=[$BUFFER]"
    _smarthistory_reset_state
    _smarthistory_prompt_box_flush
    zle .kill-whole-line
    zle .send-break
}
zle -N _smarthistory_reset_and_abort_line
bindkey '^C' _smarthistory_reset_and_abort_line
