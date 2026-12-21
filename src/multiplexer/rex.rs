//! Rex backend: drives the Rex terminal through its `rex` CLI.
//!
//! Rex's model maps onto the trait like this:
//!
//! | trait            | tmux    | Rex     |
//! |------------------|---------|---------|
//! | session          | session | session |
//! | tab / window     | window  | window  |
//! | pane             | pane    | block   |
//!
//! Every read goes through one `rex do` Lua script ([`SNAPSHOT_LUA`])
//! that walks every session, window and terminal block and asks each
//! block for its `process` (cwd + foreground program). That is one
//! subprocess for the whole snapshot instead of one per block.
//!
//! Switching what the Rex app shows is a *client* action
//! (`session.select`), which needs real session and window ids. The
//! staged commands therefore go through small `smarthistory rex ...`
//! helpers ([`rex_focus_pane`], [`rex_focus_session`], [`rex_new`])
//! that resolve the ids first, the same way herdr's pane focus goes
//! through `smarthistory herdr focus-pane`.
//!
//! ## Remote hosts
//!
//! With `rex.hosts=all` (or a list of host labels) the `*` panes view
//! also lists the sessions of the user's other Rex hosts (`rex hosts`):
//! the same snapshot script runs once per host through `rex -S HOST`,
//! in parallel. The shell server's monitor polls each host in a thread
//! of its own and keeps the last good result ([`start_remote_refresher`]);
//! the TUI takes the remote rows from the monitor's cache instead of
//! waiting on ssh. Ids from a remote host carry the host's label in front
//! (`lphar/block:…`, see [`qualify`]), so every staged command and
//! `smarthistory rex ...` helper knows where to send its `rex` calls
//! without any extra state. Only the panes list goes remote: the
//! directory-mode snapshot and the session list used to reuse a session
//! for a directory stay local, since their paths are this machine's.

use super::{ActiveContext, CurrentPaneInfo, MultiplexerBackend, MultiplexerKind, MuxSession};
use std::path::Path;

/// Walks every session -> window -> terminal block and prints one JSON
/// object per block, newline-separated. Rows are encoded one by one so
/// an empty result is just an empty string: Lua can't tell an empty
/// array from an empty object, and a whole-table encode would make
/// "no blocks" ambiguous.
///
/// Sessions other than the caller's must be attached before their view
/// is available; the attach lasts only as long as this short-lived
/// `rex do` connection.
///
/// It takes the view from `session.attach` rather than calling
/// `session.view`, because the server records a focus-history entry for
/// whatever session a read lands in: polling every session with
/// `session.view` made the last session in `session.list` order look
/// like the newest one, which broke `smarthistory last-session` (it
/// jumped to that session instead of the previous one). `attach`
/// reports the same view and records nothing, so polling leaves the
/// history alone. `block.method` does not record either.
const SNAPSHOT_LUA: &str = r#"
local rows = {}
local listed = rex.call("session.list", {}) or {}
for _, s in ipairs(listed.sessions or {}) do
  local ok, attached = pcall(rex.call, "session.attach", {session_id = s.session_id})
  local view = ok and attached and attached.view
  if view then
    for _, w in ipairs(view.windows or {}) do
      for _, layer in ipairs(w.layers or {}) do
        for _, b in ipairs(layer.blocks or {}) do
          local ok, p = pcall(rex.call, "block.method",
            {session_id = s.session_id, block_id = b.block_id, method = "process"})
          if ok and p then
            local fg = p.foreground or {}
            local cwd = fg.cwd or ""
            if cwd == "" then
              for _, a in ipairs(p.ancestors or {}) do
                if a.cwd and a.cwd ~= "" then cwd = a.cwd break end
              end
            end
            -- Status records (OSC 7501) the foreground program itself
            -- reported: an agent like Claude Code says working / idle /
            -- blocked. Records from programs that already exited
            -- (owner pid differs) are stale and skipped.
            local states = {}
            local okst, st = pcall(rex.call, "block.method",
              {session_id = s.session_id, block_id = b.block_id, method = "program_status"})
            if okst and st and fg.pid then
              for _, r in ipairs(st.records or {}) do
                if r.owner and r.owner.pid == fg.pid and r.state then
                  table.insert(states, r.state)
                end
              end
            end
            table.insert(rows, rex.json.encode({
              session_id = s.session_id,
              session_label = s.label or "",
              session_active_window = (view.active_window_id == w.window_id),
              window_id = w.window_id,
              block_id = b.block_id,
              focused = (w.focused_block_id == b.block_id),
              cwd = cwd,
              command = fg.argv0 or fg.name or "",
              agent_states = table.concat(states, ","),
            }))
          end
        end
      end
    end
  end
end
return table.concat(rows, "\n")
"#;

/// How much of a block's output a preview reads, in bytes. Plenty for
/// the last 50 lines without sending a long scrollback over ssh.
const READ_TAIL_BYTES: usize = 32 * 1024;

/// Prints the end of block `@BLOCK@`'s output (at most `@TAIL@` bytes
/// or so). It asks session `@SESSION@` first when one is given, and
/// only searches every session when the block isn't there (no session
/// known, or the block moved). Each session searched costs two RPCs,
/// which adds up over `rex -S HOST` within `REX_PROBE_TIMEOUT_MS`.
///
/// Not `rex capture`: like `session.view` (see [`SNAPSHOT_LUA`]) it
/// records a focus-history entry, so moving through the `*` view's
/// previews made `smarthistory last-session` jump to whatever was
/// previewed. `session.attach` and `block.method` record nothing.
const READ_LUA: &str = r#"
local tail = @TAIL@
local hint = "@SESSION@"
local function read_in(session_id)
  local function ask(method, args)
    local ok, reply = pcall(rex.call, "block.method",
      {session_id = session_id, block_id = "@BLOCK@", method = method, args = args})
    return ok and reply or nil
  end
  pcall(rex.call, "session.attach", {session_id = session_id})
  local first = ask("format", {trim = true, max_bytes = tail})
  if not first then return nil end
  if not first.id then return first.content or "" end
  local last = ask("blob_read", {id = first.id, offset = math.max(0, (first.total or 0) - tail)})
  return last and last.data or nil
end
if hint ~= "" then
  local text = read_in(hint)
  if text ~= nil then return text end
end
for _, s in ipairs((rex.call("session.list", {}) or {}).sessions or {}) do
  if s.session_id ~= hint then
    local text = read_in(s.session_id)
    if text ~= nil then return text end
  end
end
return nil
"#;

/// [`READ_LUA`] for one block, asking `session_id` first when given.
/// `None` when `block_id` (or a given `session_id`) isn't a plain Rex
/// id: it goes into a script, and a remote server supplied it.
fn read_script(block_id: &str, session_id: Option<&str>) -> Option<String> {
    let plain = |id: &str| {
        !id.is_empty()
            && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '-' | '_'))
    };
    if !plain(block_id) || session_id.is_some_and(|s| !plain(s)) {
        return None;
    }
    Some(
        READ_LUA
            .replace("@TAIL@", &READ_TAIL_BYTES.to_string())
            .replace("@BLOCK@", block_id)
            .replace("@SESSION@", session_id.unwrap_or("")),
    )
}

/// The last `lines` lines of [`READ_LUA`]'s JSON-encoded reply, without
/// the blank rows below the prompt. `None` when the block wasn't found.
fn parse_read(stdout: &str, lines: usize) -> Option<String> {
    let text = serde_json::from_str::<String>(stdout.trim()).ok()?;
    let all: Vec<&str> = text.trim_end().lines().collect();
    Some(all[all.len().saturating_sub(lines)..].join("\n"))
}

/// One terminal block, as [`SNAPSHOT_LUA`] reports it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub(crate) struct RexBlock {
    pub session_id: String,
    #[serde(default)]
    pub session_label: String,
    #[serde(default)]
    pub session_active_window: bool,
    pub window_id: String,
    pub block_id: String,
    #[serde(default)]
    pub focused: bool,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub command: String,
    /// Comma-separated `program_status` states the foreground program
    /// reported (e.g. `working`, `idle`). Empty when it reported none.
    #[serde(default)]
    pub agent_states: String,
    /// The `rex hosts` label this block lives on; empty on this
    /// machine. Not part of the script's output: set after parsing.
    #[serde(default)]
    pub host: String,
}

impl RexBlock {
    /// The foreground program reported a status and none of its
    /// records is still busy: it waits for the user. A `blocked`
    /// record (permission / question) always counts.
    pub(crate) fn agent_waiting(&self) -> bool {
        let states: Vec<&str> = self
            .agent_states
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        states.contains(&"blocked")
            || (!states.is_empty()
                && states.iter().all(|s| super::agent_state_is_waiting(s)))
    }
}

/// Parse `rex do`'s output for [`SNAPSHOT_LUA`]: the script returns a
/// string, which `rex do` prints JSON-encoded, so decode that string
/// first, then one JSON object per line. Malformed lines are skipped.
pub(crate) fn parse_snapshot(stdout: &str) -> Vec<RexBlock> {
    let Ok(text) = serde_json::from_str::<String>(stdout.trim()) else {
        return Vec::new();
    };
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str::<RexBlock>(l).ok())
        .map(|mut b| {
            // A login shell's argv0 is `-zsh`; show it as `zsh`.
            if let Some(rest) = b.command.strip_prefix('-') {
                b.command = rest.to_string();
            }
            b
        })
        .collect()
}

/// Run `rex` with a bounded wait. `None` on spawn failure, timeout or
/// a non-zero exit.
fn rex_run(args: &[&str]) -> Option<String> {
    rex_run_on(None, args)
}

/// [`rex_run`] against `host` (`rex -S HOST ...`), or this machine.
fn rex_run_on(host: Option<&str>, args: &[&str]) -> Option<String> {
    rex_run_within(host, args, env_ms("REX_PROBE_TIMEOUT_MS", 2000))
}

/// [`rex_run_on`] with an explicit timeout.
///
/// These are read-only probes that name their targets themselves, so
/// they run without `$REX_BLOCK` / `$REX_SESSION`. A long-lived process
/// (the shell server's monitor) keeps the values of the terminal it was
/// started from; once that terminal is closed, every `rex` call that
/// inherits them fails with "block target default is ambiguous".
fn rex_run_within(host: Option<&str>, args: &[&str], timeout_ms: u64) -> Option<String> {
    let out = super::run_bounded_without(
        "rex",
        &on_host(host, args),
        timeout_ms,
        &["REX_BLOCK", "REX_SESSION"],
    )?;
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// A millisecond setting from the environment, or `default`.
fn env_ms(var: &str, default: u64) -> u64 {
    std::env::var(var)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// `args` with `-S HOST` in front when `host` is given. Rex wants the
/// server flag before the command.
fn on_host<'a>(host: Option<&'a str>, args: &[&'a str]) -> Vec<&'a str> {
    let mut all = Vec::with_capacity(args.len() + 2);
    if let Some(h) = host {
        all.extend(["-S", h]);
    }
    all.extend_from_slice(args);
    all
}

/// Every block on `host` (`None`: this machine), with raw Rex ids.
fn snapshot_host(host: Option<&str>) -> Vec<RexBlock> {
    fetch_host(host, env_ms("REX_PROBE_TIMEOUT_MS", 2000)).unwrap_or_default()
}

/// [`snapshot_host`] with an explicit timeout. `None` when the host
/// didn't answer, so a caller can tell "no blocks" from "unreachable".
fn fetch_host(host: Option<&str>, timeout_ms: u64) -> Option<Vec<RexBlock>> {
    let output = rex_run_within(host, &["do", "-e", SNAPSHOT_LUA], timeout_ms)?;
    let mut blocks = parse_snapshot(&output);
    // An empty server returns the JSON string "". An invalid response
    // must not erase the monitor's last good snapshot.
    if blocks.is_empty() && output.trim() != "\"\"" {
        return None;
    }
    if let Some(h) = host {
        for b in &mut blocks {
            b.host = h.to_string();
        }
    }
    Some(blocks)
}

/// This machine's blocks.
fn snapshot_blocks() -> Vec<RexBlock> {
    snapshot_host(None)
}

/// Every remote host [`remote_hosts`] picks, asked live and in
/// parallel, so a host that doesn't answer costs one probe timeout,
/// not one per host; its blocks are simply missing.
fn fetch_remote_blocks_now() -> Vec<RexBlock> {
    let hosts = remote_hosts();
    std::thread::scope(|scope| {
        let handles: Vec<_> = hosts
            .iter()
            .map(|h| scope.spawn(move || snapshot_host(Some(h))))
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    })
}

/// The panes of the remote hosts, from the cheapest source that has
/// them:
///
/// 1. In the shell server's monitor: the [`remote_refresher`]'s
///    snapshots, which poll each host in the background.
/// 2. Elsewhere (the TUI), the monitor's cache file when it is fresh:
///    its rows with a host in their id. Asking every host again here
///    would cost an ssh round trip (seconds) on every refresh.
/// 3. Without a running monitor: every host, live.
fn remote_panes() -> Vec<CurrentPaneInfo> {
    if let Some(state) = REMOTE.get() {
        let state = state.lock().unwrap_or_else(|e| e.into_inner());
        return state.panes();
    }
    if let Some(cache) = crate::mux_state::read_fresh_panes(MultiplexerKind::Rex) {
        return cache
            .panes
            .into_iter()
            .filter(|p| split_target(&p.pane_id).0.is_some())
            .collect();
    }
    fetch_remote_blocks_now().into_iter().map(block_to_pane).collect()
}

/// How long the refresher waits for one remote snapshot. Over ssh a
/// fresh connection alone can take a second or two.
fn remote_timeout_ms() -> u64 {
    env_ms("REX_REMOTE_TIMEOUT_MS", 10_000)
}

/// Pause between two snapshots of one reachable host.
const REMOTE_POLL: std::time::Duration = std::time::Duration::from_secs(3);
/// Longest pause after failed snapshots (the pause doubles per failure).
const REMOTE_BACKOFF_MAX: std::time::Duration = std::time::Duration::from_secs(60);
/// A host's last good snapshot is shown this long after it stops
/// answering, so one slow poll doesn't make its sessions blink out.
const REMOTE_STALE: std::time::Duration = std::time::Duration::from_secs(60);
/// How often the refresher re-reads `rex.hosts` and `rex hosts`.
const REMOTE_HOSTS_RELOAD: std::time::Duration = std::time::Duration::from_secs(30);

/// The refresher's results: per host, the last good snapshot.
#[derive(Default)]
struct RemoteState {
    /// The hosts currently asked for, in [`remote_hosts`] order.
    hosts: Vec<String>,
    /// Host label -> (when it answered, its blocks).
    snapshots: std::collections::HashMap<String, (std::time::Instant, Vec<RexBlock>)>,
}

impl RemoteState {
    fn panes(&self) -> Vec<CurrentPaneInfo> {
        self.hosts
            .iter()
            .filter_map(|h| self.snapshots.get(h))
            .filter(|(at, _)| at.elapsed() <= REMOTE_STALE)
            .flat_map(|(_, blocks)| blocks.iter().cloned().map(block_to_pane))
            .collect()
    }
}

static REMOTE: std::sync::OnceLock<std::sync::Mutex<RemoteState>> = std::sync::OnceLock::new();

/// Start polling the remote hosts in the background, once per process.
/// Called by the shell server's monitor, which then writes the result
/// into the panes cache with every snapshot it takes; the TUI reads
/// the remote rows from there (see [`remote_panes`]).
///
/// One thread per host, so an unreachable host (waiting out its
/// timeout, then backing off) never delays the others.
pub(crate) fn start_remote_refresher() {
    let mut first = false;
    REMOTE.get_or_init(|| {
        first = true;
        std::sync::Mutex::new(RemoteState::default())
    });
    if first {
        std::thread::spawn(remote_refresher);
    }
}

fn remote_refresher() {
    let Some(state) = REMOTE.get() else { return };
    loop {
        let hosts = remote_hosts();
        {
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            for h in &hosts {
                if !s.hosts.contains(h) {
                    let host = h.clone();
                    std::thread::spawn(move || poll_host(&host));
                }
            }
            s.snapshots.retain(|h, _| hosts.contains(h));
            s.hosts = hosts;
        }
        std::thread::sleep(REMOTE_HOSTS_RELOAD);
    }
}

/// Snapshot `host` until it is no longer asked for.
fn poll_host(host: &str) {
    let Some(state) = REMOTE.get() else { return };
    let mut pause = REMOTE_POLL;
    loop {
        let fetched = fetch_host(Some(host), remote_timeout_ms());
        {
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            if !s.hosts.iter().any(|h| h == host) {
                s.snapshots.remove(host);
                return;
            }
            match fetched {
                Some(blocks) => {
                    s.snapshots
                        .insert(host.to_string(), (std::time::Instant::now(), blocks));
                    pause = REMOTE_POLL;
                }
                None => pause = (pause * 2).min(REMOTE_BACKOFF_MAX),
            }
        }
        std::thread::sleep(pause);
    }
}

/// Put a remote host's label in front of a Rex id: `lphar/block:…`.
/// Local ids (empty `host`) stay as they are.
pub(crate) fn qualify(host: &str, id: &str) -> String {
    if host.is_empty() || id.is_empty() {
        id.to_string()
    } else {
        format!("{host}/{id}")
    }
}

/// Undo [`qualify`]: the host (if any) and the raw Rex id. Only a
/// suffix that looks like a Rex id counts, so a plain session label
/// with a `/` in it stays a label.
pub(crate) fn split_target(target: &str) -> (Option<&str>, &str) {
    if let Some((host, id)) = target.rsplit_once('/')
        && !host.is_empty()
        && ["session:", "block:", "window:"].iter().any(|p| id.starts_with(p))
    {
        return (Some(host), id);
    }
    (None, target)
}

/// Which remote hosts `rex.hosts` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HostSelection {
    /// This machine only (the default).
    Off,
    /// Every host `rex hosts` knows.
    All,
    /// Only these host labels.
    Only(Vec<String>),
}

/// Parse a `rex.hosts` value: `off` (default), `all`, or a
/// comma-separated list of `rex hosts` labels.
pub(crate) fn parse_host_selection(raw: &str) -> HostSelection {
    let raw = raw.trim();
    match raw.to_ascii_lowercase().as_str() {
        "" | "off" | "none" | "no" | "false" | "0" => HostSelection::Off,
        "all" | "on" | "yes" | "true" | "1" => HostSelection::All,
        _ => {
            let labels: Vec<String> = raw
                .split(',')
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect();
            if labels.is_empty() {
                HostSelection::Off
            } else {
                HostSelection::Only(labels)
            }
        }
    }
}

/// The machine part of an endpoint such as `ssh://har@lphar:22`,
/// lowercased and cut at the first dot: `lphar`.
fn endpoint_machine(endpoint: &str) -> String {
    let rest = endpoint.split_once("://").map(|(_, r)| r).unwrap_or(endpoint);
    let rest = rest.rsplit_once('@').map(|(_, r)| r).unwrap_or(rest);
    let rest = rest.split(['/', ':']).next().unwrap_or_default();
    short_machine(rest)
}

fn short_machine(name: &str) -> String {
    name.split('.').next().unwrap_or_default().to_ascii_lowercase()
}

/// Pick the host labels to snapshot from `rex hosts --json`.
///
/// Several labels often name one machine (`lphar` and `har@lphar`,
/// both `ssh://har@lphar`): hosts are grouped by their endpoints and
/// each machine is asked once, under its shortest label (or the label
/// the user listed). Hosts whose endpoint is `this_machine` (its short
/// hostname) are left out: their sessions are already the local ones.
pub(crate) fn pick_hosts(reply: &str, selection: &HostSelection, this_machine: &str) -> Vec<String> {
    #[derive(serde::Deserialize)]
    struct Reply {
        #[serde(default)]
        hosts: Vec<Entry>,
    }
    #[derive(serde::Deserialize)]
    struct Entry {
        host: Host,
    }
    #[derive(serde::Deserialize)]
    struct Host {
        #[serde(default)]
        label: String,
        #[serde(default)]
        endpoints: Vec<String>,
    }
    if *selection == HostSelection::Off {
        return Vec::new();
    }
    let Ok(reply) = serde_json::from_str::<Reply>(reply.trim()) else {
        return Vec::new();
    };
    let me = short_machine(this_machine);
    // (endpoint key, chosen label), first-seen order.
    let mut picked: Vec<(String, String)> = Vec::new();
    for entry in reply.hosts {
        let Host { label, mut endpoints } = entry.host;
        if label.is_empty() {
            continue;
        }
        if let HostSelection::Only(wanted) = selection
            && !wanted.contains(&label)
        {
            continue;
        }
        if !me.is_empty()
            && (short_machine(&label) == me
                || endpoints.iter().any(|e| endpoint_machine(e) == me))
        {
            continue;
        }
        endpoints.sort();
        let key = if endpoints.is_empty() { label.clone() } else { endpoints.join(" ") };
        match picked.iter_mut().find(|(k, _)| *k == key) {
            Some((_, chosen)) => {
                if label.len() < chosen.len() {
                    *chosen = label;
                }
            }
            None => picked.push((key, label)),
        }
    }
    picked.into_iter().map(|(_, label)| label).collect()
}

/// The remote hosts to include, from `rex.hosts` and `rex hosts --json`.
fn remote_hosts() -> Vec<String> {
    selected_hosts(&parse_host_selection(&crate::Config::load().rex_hosts()))
}

fn selected_hosts(selection: &HostSelection) -> Vec<String> {
    if *selection == HostSelection::Off {
        return Vec::new();
    }
    rex_run_within(None, &["hosts", "--json"], remote_timeout_ms())
        .map(|reply| pick_hosts(&reply, selection, &crate::util::local_hostname()))
        .unwrap_or_default()
}

/// The monitor publishes local data before its SSH workers finish. Use
/// what it has now and fetch only the missing hosts, once per picker.
pub(crate) fn picker_panes(
    cache: Option<Vec<CurrentPaneInfo>>,
    tx: std::sync::mpsc::Sender<super::PaneUpdate>,
) -> Vec<CurrentPaneInfo> {
    let selection = parse_host_selection(&crate::Config::load().rex_hosts());
    let refresh_local = cache.is_some();
    let mut rows = cache.unwrap_or_else(|| snapshot_blocks().into_iter().map(block_to_pane).collect());
    let mut covered = std::collections::HashSet::new();
    rows.retain(|p| {
        let Some(host) = split_target(&p.pane_id).0 else { return true };
        let include = match &selection {
            HostSelection::Off => false,
            HostSelection::All => true,
            HostSelection::Only(labels) => labels.iter().any(|label| label == host),
        };
        if include && !covered.contains(host) {
            covered.insert(host.to_string());
        }
        include
    });
    let probe = move |host: Option<String>, timeout| {
        if let Some(blocks) = fetch_host(host.as_deref(), timeout) {
            let panes = blocks.into_iter().map(block_to_pane).collect();
            let _ = tx.send(super::PaneUpdate::RexHost { host, panes });
        }
    };
    if refresh_local {
        let local = probe.clone();
        std::thread::spawn(move || local(None, env_ms("REX_PROBE_TIMEOUT_MS", 2000)));
    }
    if selection != HostSelection::Off {
        std::thread::spawn(move || {
            for host in selected_hosts(&selection) {
                if covered.contains(&host) {
                    continue;
                }
                let remote = probe.clone();
                std::thread::spawn(move || remote(Some(host), remote_timeout_ms()));
            }
        });
    }
    rows
}

fn block_to_pane(b: RexBlock) -> CurrentPaneInfo {
    let agent_waiting = b.agent_waiting();
    let active = b.session_active_window && b.focused;
    // A remote session is shown as `host:label`, so it gets its own
    // group in the panes view even when a local session has the same
    // label.
    let session_label = if b.host.is_empty() {
        b.session_label
    } else if b.session_label.is_empty() {
        b.host.clone()
    } else {
        format!("{}:{}", b.host, b.session_label)
    };
    CurrentPaneInfo {
        pane_id: qualify(&b.host, &b.block_id),
        // The workspace-row focus target (see `focus_session`): the
        // session id, which `session.select` needs.
        window_id: qualify(&b.host, &b.session_id),
        tab_id: qualify(&b.host, &b.window_id),
        session_label,
        path: b.cwd,
        current_command: b.command,
        is_last: false,
        agent_waiting,
        active,
    }
}

fn block_to_context(b: RexBlock) -> ActiveContext {
    ActiveContext {
        pane_id: b.block_id,
        window_id: b.window_id,
        path: b.cwd,
        current_command: b.command,
        workspace_label: b.session_label,
    }
}

/// Group blocks into sessions; each session's roots are its blocks'
/// cwds (Rex sessions carry no directory of their own, like herdr
/// workspaces).
pub(crate) fn sessions_from_blocks(blocks: &[RexBlock]) -> Vec<MuxSession> {
    let mut out: Vec<MuxSession> = Vec::new();
    for b in blocks {
        let idx = match out.iter().position(|s| s.id == b.session_id) {
            Some(i) => i,
            None => {
                out.push(MuxSession {
                    id: b.session_id.clone(),
                    name: b.session_label.clone(),
                    roots: Vec::new(),
                });
                out.len() - 1
            }
        };
        if !b.cwd.is_empty() && !out[idx].roots.contains(&b.cwd) {
            out[idx].roots.push(b.cwd.clone());
        }
    }
    out
}

pub(crate) struct RexBackend;

impl MultiplexerBackend for RexBackend {
    fn kind(&self) -> Option<MultiplexerKind> {
        Some(MultiplexerKind::Rex)
    }

    fn snapshot(&self) -> Vec<ActiveContext> {
        snapshot_blocks().into_iter().map(block_to_context).collect()
    }

    fn snapshot_current_panes(&self, current_pane: &str) -> Vec<CurrentPaneInfo> {
        super::panes_for_caller(MultiplexerKind::Rex, self.snapshot_all_panes(), current_pane)
    }

    fn snapshot_all_panes(&self) -> Vec<CurrentPaneInfo> {
        let mut panes: Vec<CurrentPaneInfo> =
            snapshot_blocks().into_iter().map(block_to_pane).collect();
        panes.extend(remote_panes());
        panes
    }

    fn focus_command(&self, pane_id: &str) -> Option<String> {
        self.focus_pane(pane_id, "")
    }

    fn focus_session(&self, session: &str) -> Option<String> {
        if session.is_empty() {
            return None;
        }
        Some(format!(
            "smarthistory rex focus-session {}",
            crate::util::shell_quote(session)
        ))
    }

    fn focus_pane(&self, pane_id: &str, tab_id: &str) -> Option<String> {
        self.focus_pane_in(pane_id, None, tab_id)
    }

    fn focus_pane_in(
        &self,
        pane_id: &str,
        session_id: Option<&str>,
        _tab_id: &str,
    ) -> Option<String> {
        if pane_id.is_empty() {
            return None;
        }
        let mut command =
            format!("smarthistory rex focus-pane {}", crate::util::shell_quote(pane_id));
        if let Some(session) = session_id {
            command.push_str(" --session ");
            command.push_str(&crate::util::shell_quote(split_target(session).1));
        }
        Some(command)
    }

    fn create_command(&self, dir: &Path, label: &str) -> Option<String> {
        let path = crate::util::expand_home_to_absolute(
            &dir.to_string_lossy(),
            &[std::env::var("HOME").unwrap_or_default()],
        )
        .into_owned();
        Some(format!(
            "smarthistory rex new {} {}",
            crate::util::shell_quote(label),
            crate::util::shell_quote(&path)
        ))
    }

    fn create_running_command(&self, dir: &Path, label: &str, lines: &[&str]) -> Option<String> {
        let mut cmd = self.create_command(dir, label)?;
        for line in lines {
            cmd.push_str(" --send ");
            cmd.push_str(&crate::util::shell_quote(line));
        }
        Some(cmd)
    }

    /// This machine's sessions only: the caller reuses one for a local
    /// directory, and a remote session's roots are the remote's paths.
    fn list_sessions(&self) -> Option<Vec<MuxSession>> {
        let out = rex_run(&["do", "-e", SNAPSHOT_LUA])?;
        Some(sessions_from_blocks(&parse_snapshot(&out)))
    }

    fn send_in_pane_command(&self, pane_id: &str, body: &str) -> Option<String> {
        if pane_id.is_empty() {
            return None;
        }
        // `rex send -b BLOCK` finds a block only in the caller's own
        // session, so the helper looks the block's session up first.
        Some(format!(
            "smarthistory rex send {} {}",
            crate::util::shell_quote(pane_id),
            crate::util::shell_quote(body)
        ))
    }

    fn read_pane(&self, pane_id: &str, lines: usize) -> Option<String> {
        self.read_pane_in(pane_id, None, lines)
    }

    /// `session_id` is qualified like `pane_id` (see [`qualify`]); a
    /// session on a different host than the block is ignored.
    fn read_pane_in(&self, pane_id: &str, session_id: Option<&str>, lines: usize) -> Option<String> {
        let (host, raw) = split_target(pane_id);
        let session = session_id
            .map(split_target)
            .filter(|(session_host, _)| *session_host == host)
            .map(|(_, s)| s);
        parse_read(&rex_run_on(host, &["do", "-e", &read_script(raw, session)?])?, lines)
    }

    fn name(&self) -> &'static str {
        "rex"
    }
}

/// Run `rex`, returning stdout or an error naming the failed command.
fn rex_checked(args: &[&str]) -> Result<String, String> {
    rex_checked_on(None, args)
}

/// [`rex_checked`] against `host` (`rex -S HOST ...`), or this machine.
fn rex_checked_on(host: Option<&str>, args: &[&str]) -> Result<String, String> {
    let args = on_host(host, args);
    let out = std::process::Command::new("rex")
        .args(&args)
        .output()
        .map_err(|e| format!("could not run rex: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!("rex {} failed: {}", args.join(" "), err.trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Focuses a block and makes the app show its session, all in one
/// script: every `rex -S HOST` call opens its own ssh connection, which
/// costs far more than the calls made over it.
///
/// `target` holds what to show (see [`Target`]), `app` which client to
/// drive (see [`Caller`]). `rex.call` reports a failure by returning
/// `nil` and a message; it doesn't raise.
///
/// The app refuses client actions while the person is typing, and the
/// Enter that picks a row in the `*` view is typing, so that refusal is
/// retried after each of `delays` (seconds). `session.select` goes to a
/// named client because with several apps connected Rex won't guess.
///
/// Like [`READ_LUA`], the search uses only reads that record no
/// focus-history entry.
const SWITCH_LUA: &str = r#"
local target, app, delays = @TARGET@, @APP@, @DELAYS@

local function call(method, args)
  local ok, reply, err = pcall(rex.call, method, args)
  if not ok then return nil, tostring(reply) end
  return reply, tostring(err)
end
local function sessions()
  local reply, err = call("session.list", {})
  if not reply then error(err, 0) end
  return reply.sessions or {}
end
local function view_of(session)
  local reply = call("session.attach", {session_id = session})
  return reply and reply.view or {}
end
local function holds_block(session)
  for _, w in ipairs(view_of(session).windows or {}) do
    for _, layer in ipairs(w.layers or {}) do
      for _, b in ipairs(layer.blocks or {}) do
        if b.block_id == target.block then return true end
      end
    end
  end
  return false
end

local session, window = target.session, target.window
if target.block then
  local function focus(id)
    return call("session.focus_block", {session_id = id, block_id = target.block})
  end
  -- The known session may be out of date: the block can have moved.
  if not (session and focus(session)) then
    session = nil
    for _, s in ipairs(sessions()) do
      if holds_block(s.session_id) then session = s.session_id break end
    end
    if not session then error("rex block " .. target.block .. " not found", 0) end
    local ok, err = focus(session)
    if not ok then error(err, 0) end
  end
  if session == target.shown then return end
  -- Focusing made the block's window the active one.
  window = view_of(session).active_window_id
elseif target.label then
  for _, s in ipairs(sessions()) do
    if s.label == target.label then session = s.session_id break end
  end
  if not session then error("rex session " .. target.label .. " not found", 0) end
end

local listed, err = call("client.list", {kinds = {"app"}})
if not listed then error(err, 0) end
local apps = listed.clients or {}
local client
for _, c in ipairs(apps) do
  local label = c.info and c.info.label
  if app.id and (c.client_id == app.id or label == app.id) or app.label and label == app.label then
    client = c.client_id
    break
  end
end
if not client and not app.id and #apps == 1 then client = apps[1].client_id end
if not client then
  error("can't tell which of " .. #apps .. " connected Rex apps to switch", 0)
end

for attempt = 1, #delays + 1 do
  local done, err = call("client.perform", {
    client_id = client,
    action = "session.select",
    args = {session_id = session, window_id = window},
    origin = "cli",
  })
  if done then return end
  local reason = err:lower()
  local typing = reason:find("is typing", 1, true) and reason:find("try again", 1, true)
  if not typing or attempt > #delays then error(err, 0) end
  rex.sleep(delays[attempt])
end
"#;

/// What [`show`] makes the app display. Ids are raw Rex ids.
#[derive(Debug, Clone, Copy)]
enum Target<'a> {
    /// A terminal block, and the session it was last seen in.
    Block { id: &'a str, session: Option<&'a str> },
    /// A session, optionally at one of its windows.
    Session { id: &'a str, window: Option<&'a str> },
    /// The session with this label.
    Label(&'a str),
}

/// `text` as a Lua string literal. Everything unusual is written as a
/// byte escape: labels and ids come from the user or a remote server
/// and must not be able to end the string.
fn lua_string(text: &str) -> String {
    let mut out = String::from("\"");
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b" :-_./".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("\\{b:03}"));
        }
    }
    out.push('"');
    out
}

/// A Lua table of the fields that have a value.
fn lua_table(fields: &[(&str, Option<&str>)]) -> String {
    let set: Vec<String> = fields
        .iter()
        .filter_map(|(name, value)| Some(format!("{name} = {}", lua_string((*value)?))))
        .collect();
    format!("{{{}}}", set.join(", "))
}

/// [`SWITCH_LUA`] for `target`. On a remote host the caller's client id
/// means nothing: the app has a client of its own there, under the same
/// label. For the same reason only a local session can be `shown`
/// already.
fn switch_script(remote: bool, target: Target, caller: &Caller) -> String {
    let shown = caller.session.as_deref().filter(|_| !remote);
    let target = match target {
        Target::Block { id, session } => {
            lua_table(&[("block", Some(id)), ("session", session), ("shown", shown)])
        }
        Target::Session { id, window } => {
            lua_table(&[("session", Some(id)), ("window", window.filter(|w| !w.is_empty()))])
        }
        Target::Label(label) => lua_table(&[("label", Some(label))]),
    };
    let app = if remote {
        lua_table(&[("label", caller.label.as_deref())])
    } else {
        lua_table(&[("id", caller.client.as_deref())])
    };
    let delays: Vec<String> =
        typing_retry_delays_ms().iter().map(|ms| format!("{}", *ms as f64 / 1000.0)).collect();
    // The values can't contain a placeholder: `@` is always escaped.
    SWITCH_LUA
        .replace("@TARGET@", &target)
        .replace("@APP@", &app)
        .replace("@DELAYS@", &format!("{{{}}}", delays.join(", ")))
}

/// Make the Rex app the user types into show `target` on `host`
/// (`None`: this machine).
fn show(host: Option<&str>, target: Target, caller: &Caller) -> Result<(), String> {
    let script = switch_script(host.is_some(), target, caller);
    rex_checked_on(host, &["do", "-e", &script]).map(|_| ()).map_err(|e| {
        // The message starts with the command, here the whole script.
        let reason = e.split_once(" failed: ").map_or(e.as_str(), |(_, reason)| reason);
        let reason = reason.strip_prefix("Error: ").unwrap_or(reason);
        host.map_or_else(|| reason.to_string(), |h| format!("{h}: {reason}"))
    })
}

/// Pauses between retries of a typing-refused `session.select`: short
/// at first, so a switch follows soon after the app's typing window
/// ends, and about four seconds in all, so a popup that cannot switch
/// still closes promptly.
pub(crate) fn typing_retry_delays_ms() -> Vec<u64> {
    vec![100, 150, 250, 400, 600, 900, 1_000, 1_100]
}

/// The label of client `id` (its full id, or the label itself) in a
/// `rex client ls --json` reply.
pub(crate) fn client_label(reply: &str, id: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(reply.trim()).ok()?;
    v.get("clients")?.as_array()?.iter().find_map(|c| {
        let label = c.get("info")?.get("label")?.as_str()?;
        let cid = c.get("client_id").and_then(|i| i.as_str()).unwrap_or_default();
        (cid == id || label == id).then(|| label.to_string())
    })
}

/// `smarthistory rex focus-pane <block> [--session SESSION]`: focus the
/// block inside its session, then make the app show that session and
/// window. A block on a remote host comes as `HOST/block:…` (see
/// [`qualify`]). `session` saves searching for the block.
pub fn rex_focus_pane(target: &str, session: Option<&str>) -> Result<(), String> {
    if target.is_empty() {
        return Err("no block id given".to_string());
    }
    let (host, id) = split_target(target);
    let session = session.map(|s| split_target(s).1);
    show(host, Target::Block { id, session }, &Caller::read())
}

/// `smarthistory rex focus-session <session>`: show a session, given
/// by id or label. A remote session comes as `HOST/session:…`.
pub fn rex_focus_session(target: &str) -> Result<(), String> {
    if target.is_empty() {
        return Err("no session given".to_string());
    }
    let (host, session) = split_target(target);
    let target = if session.starts_with("session:") {
        Target::Session { id: session, window: None }
    } else {
        Target::Label(session)
    };
    show(host, target, &Caller::read())
}

/// What `rex new --json` reports about the session it created.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NewSession {
    pub session_id: String,
    /// The terminal in its first window, where `--send` types.
    pub first_block: Option<String>,
}

/// Parse `rex new --json`.
pub(crate) fn parse_new_session(reply: &str) -> Result<NewSession, String> {
    let created: serde_json::Value = serde_json::from_str(reply.trim())
        .map_err(|e| format!("could not parse `rex new --json`: {e}"))?;
    let session_id = created
        .get("session_id")
        .and_then(|s| s.as_str())
        .ok_or_else(|| "`rex new --json` returned no session_id".to_string())?
        .to_string();
    let first_block = created
        .get("initial_windows")
        .and_then(|w| w.get(0))
        .and_then(|w| w.get("block_ids"))
        .and_then(|b| b.get(0))
        .and_then(|b| b.as_str())
        .map(str::to_string);
    Ok(NewSession { session_id, first_block })
}

/// `smarthistory rex new <label> <dir> [--send TEXT]...`: create a
/// session rooted at `dir`, type each `send` line (and Enter) into its
/// terminal, and show it. Typing into the shell rather than running the
/// line as the terminal's command keeps the shell around when it ends,
/// the way a tmux or herdr host connection behaves.
pub fn rex_new(label: &str, dir: &str, send: &[String]) -> Result<(), String> {
    let created = parse_new_session(&rex_checked(&["new", label, "-c", dir, "--json"])?)?;
    if !send.is_empty() {
        let block = created
            .first_block
            .as_deref()
            .ok_or_else(|| "`rex new --json` returned no terminal to type into".to_string())?;
        for line in send {
            type_line(None, &created.session_id, block, line)?;
        }
    }
    show(None, Target::Session { id: &created.session_id, window: None }, &Caller::read())
}

/// Type `line` into `block` (in `session`) and press Enter. `rex send
/// -b` resolves a block only in the caller's session unless `-s` names
/// the session it lives in.
fn type_line(host: Option<&str>, session: &str, block: &str, line: &str) -> Result<(), String> {
    rex_checked_on(host, &["send", "-s", session, "-b", block, line])?;
    rex_checked_on(host, &["send-key", "-s", session, "-b", block, "enter"])?;
    Ok(())
}

/// `smarthistory rex send <block> <text>`: type `text` into a block in
/// any session and press Enter. A remote block comes as `HOST/block:…`.
pub fn rex_send(target: &str, text: &str) -> Result<(), String> {
    let (host, block_id) = split_target(target);
    let blocks = snapshot_host(host);
    let block = blocks
        .iter()
        .find(|b| b.block_id == block_id)
        .ok_or_else(|| format!("rex block {target} not found"))?;
    type_line(host, &block.session_id, block_id, text)
}

/// `rex block inspect $REX_BLOCK --json` (the terminal this runs in),
/// if it runs inside Rex.
fn inspect_caller_block() -> Option<serde_json::Value> {
    let block = std::env::var("REX_BLOCK").ok().filter(|b| !b.is_empty())?;
    let out = rex_checked(&["block", "inspect", &block, "--json"]).ok()?;
    serde_json::from_str(&out).ok()
}

/// Who is switching: the app the user types into, and where they are.
#[derive(Debug, Default)]
struct Caller {
    /// The client that client actions should go to.
    ///
    /// `$REX_CLIENT` answers it exactly; Rex sets it in every terminal
    /// it opens, next to `$REX_BLOCK`. Without it the owner of
    /// `$REX_BLOCK` is the app the user came from, but only when that
    /// owner is this machine's app: with several hosts connected, an app
    /// on another host is a client of this server too (over the
    /// network), while the switch this server performs has to reach the
    /// screen in front of the user here. A `session.select` sent to the
    /// other host's client fails with "Remote control is off" and leaves
    /// the app where it was.
    client: Option<String>,
    /// That app's label (`arrakis`), the same on every host it connects
    /// to while its client id differs.
    label: Option<String>,
    /// The session holding `$REX_BLOCK`.
    ///
    /// `$REX_BLOCK` is looked up on this machine's server. A pane is
    /// sometimes shown here while its block lives on another host (the
    /// app connects to several servers, each with its own ids), and then
    /// the local lookup finds nothing. Rex injects `$REX_SESSION` beside
    /// it, so the session is still known and `last-session` can skip it
    /// instead of asking for "the previous session" with no filter.
    session: Option<String>,
}

impl Caller {
    fn read() -> Self {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        // Two `rex` calls that don't depend on each other.
        let (clients, block) = std::thread::scope(|scope| {
            let clients = scope.spawn(|| rex_checked(&["client", "ls", "--json"]).ok());
            let block = inspect_caller_block();
            (clients.join().ok().flatten().unwrap_or_default(), block)
        });
        let client = var("REX_CLIENT").or_else(|| {
            let local_app = pick_caller_app_client(&clients, current_uid());
            // Prefer this machine's app over an owner that is another
            // host's; without one, use what there is.
            local_app.or_else(|| block.as_ref().and_then(parse_block_owner))
        });
        Caller {
            label: client.as_deref().and_then(|c| client_label(&clients, c)),
            client,
            session: block
                .as_ref()
                .and_then(|v| v.get("session_id")?.as_str().map(str::to_string))
                .or_else(|| var("REX_SESSION")),
        }
    }
}

/// This process's Unix user ID, to tell this machine's app client from
/// the ones other devices connect with.
fn current_uid() -> Option<u32> {
    Some(unsafe { libc::getuid() })
}

/// The app client to address when the caller's own block names none:
/// the one that connected over this machine's socket as this user,
/// and only when exactly one app client qualifies. With several hosts
/// connected, each contributes an app client, and `rex do` refuses to
/// guess among them. A client of this machine authenticates over a Unix
/// socket (`principal.kind` `peer`), while the others arrive over the
/// network.
pub(crate) fn pick_caller_app_client(reply: &str, uid: Option<u32>) -> Option<String> {
    let uid = u64::from(uid?);
    let v: serde_json::Value = serde_json::from_str(reply.trim()).ok()?;
    let is_local_app = |c: &&serde_json::Value| {
        c.get("info").and_then(|i| i.get("kind")).and_then(|k| k.as_str()) == Some("app")
            && c.get("principal").and_then(|p| p.get("kind")).and_then(|k| k.as_str())
                == Some("peer")
            && c.get("principal").and_then(|p| p.get("uid")).and_then(|u| u.as_u64()) == Some(uid)
    };
    let mut apps = v.get("clients")?.as_array()?.iter().filter(is_local_app);
    let only = apps.next()?;
    if apps.next().is_some() {
        return None;
    }
    only.get("client_id")?.as_str().map(str::to_string)
}

/// The owning client id from a `rex block inspect --json` reply.
pub(crate) fn parse_block_owner(v: &serde_json::Value) -> Option<String> {
    v.get("block")?
        .get("owner")?
        .as_str()
        .filter(|o| !o.is_empty())
        .map(str::to_string)
}

/// What `focus_history.reverse` answered, when it moved focus.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Reversed {
    pub session_id: String,
    pub window_id: String,
}

/// Parse a `focus_history.reverse` reply. `None` when it didn't move
/// focus (`reversed: false`: nothing left to go back to).
pub(crate) fn parse_reversed(reply: &str) -> Option<Reversed> {
    let v: serde_json::Value = serde_json::from_str(reply.trim()).ok()?;
    if v.get("reversed").and_then(|r| r.as_bool()) != Some(true) {
        return None;
    }
    Some(Reversed {
        session_id: v.get("session_id")?.as_str()?.to_string(),
        window_id: v
            .get("window_id")
            .and_then(|w| w.as_str())
            .unwrap_or_default()
            .to_string(),
    })
}

/// `smarthistory last-session` for Rex: show the session focus was in
/// before the current one. Rex's server keeps a focus history itself
/// (`focus_history.reverse`), so nothing needs recording, and asking
/// it to skip the current session makes a second run toggle back.
///
/// `--print` only names the session, but the server has no way to
/// peek at the history: the call still moves that session's own focus
/// to its last block. The app keeps showing the current session.
pub(crate) fn rex_last_session(print: bool) -> Result<(), String> {
    let caller = Caller::read();
    let args = match &caller.session {
        Some(current) => serde_json::json!({ "not_session_id": current }).to_string(),
        None => "{}".to_string(),
    };
    let reply = rex_checked(&["api", "call", "focus_history.reverse", &args])?;
    let target =
        parse_reversed(&reply).ok_or_else(|| "no previous rex session recorded yet".to_string())?;
    if print {
        let listed: serde_json::Value =
            serde_json::from_str(&rex_checked(&["ls", "--json"])?).unwrap_or_default();
        let label = listed
            .get("sessions")
            .and_then(|s| s.as_array())
            .and_then(|all| {
                all.iter()
                    .find(|s| s.get("session_id").and_then(|i| i.as_str()) == Some(&target.session_id))
            })
            .and_then(|s| s.get("label")?.as_str())
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| target.session_id.clone());
        println!("{label}");
        return Ok(());
    }
    let shown = Target::Session { id: &target.session_id, window: Some(&target.window_id) };
    show(None, shown, &caller)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(session: &str, label: &str, window: &str, id: &str, cwd: &str) -> RexBlock {
        RexBlock {
            session_id: session.into(),
            session_label: label.into(),
            session_active_window: false,
            window_id: window.into(),
            block_id: id.into(),
            focused: false,
            cwd: cwd.into(),
            command: "zsh".into(),
            agent_states: String::new(),
            host: String::new(),
        }
    }

    #[test]
    fn agent_waiting_follows_program_status() {
        let mut b = block("session:a", "work", "window:1", "block:x", "/tmp");
        assert!(!b.agent_waiting(), "no status reported: plain shell");
        b.agent_states = "working".into();
        assert!(!b.agent_waiting());
        b.agent_states = "idle".into();
        assert!(b.agent_waiting());
        b.agent_states = "done".into();
        assert!(b.agent_waiting());
        b.agent_states = "working,blocked".into();
        assert!(b.agent_waiting(), "blocked always waits on the user");
        b.agent_states = "idle,working".into();
        assert!(!b.agent_waiting(), "a busy child record keeps it working");
        b.agent_states = "error".into();
        assert!(!b.agent_waiting());
    }

    #[test]
    fn parse_snapshot_reads_agent_states() {
        let row = r#"{"session_id":"session:a","window_id":"window:1","block_id":"block:x","command":"claude","agent_states":"idle"}"#;
        let rows = parse_snapshot(&serde_json::to_string(row).unwrap());
        assert_eq!(rows[0].agent_states, "idle");
        assert!(block_to_pane(rows[0].clone()).agent_waiting);
    }

    #[test]
    fn parse_snapshot_decodes_rows() {
        let row = r#"{"session_id":"session:a","session_label":"work","window_id":"window:1","block_id":"block:x","focused":true,"cwd":"/tmp","command":"nvim"}"#;
        let login = r#"{"session_id":"session:a","window_id":"window:1","block_id":"block:y","command":"-zsh"}"#;
        let rows = parse_snapshot(&serde_json::to_string(login).unwrap());
        assert_eq!(rows[0].command, "zsh");
        let stdout = serde_json::to_string(&format!("{row}\n{row}")).unwrap();
        let rows = parse_snapshot(&stdout);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].block_id, "block:x");
        assert_eq!(rows[0].cwd, "/tmp");
        assert_eq!(rows[0].command, "nvim");
        assert!(rows[0].focused);
    }

    #[test]
    fn parse_block_owner_reads_owning_client() {
        let v = serde_json::json!({
            "session_id": "session:a",
            "block": {"block_id": "block:x", "owner": "client:laptop"}
        });
        assert_eq!(parse_block_owner(&v).as_deref(), Some("client:laptop"));
        let unowned = serde_json::json!({"block": {"block_id": "block:x"}});
        assert_eq!(parse_block_owner(&unowned), None);
        let empty = serde_json::json!({"block": {"owner": ""}});
        assert_eq!(parse_block_owner(&empty), None);
    }

    #[test]
    fn parse_reversed_reads_target_or_nothing() {
        let moved = r#"{"reversed":true,"cursor":26,"session_id":"session:a","window_id":"window:1","block_id":"block:x"}"#;
        assert_eq!(
            parse_reversed(moved),
            Some(Reversed { session_id: "session:a".into(), window_id: "window:1".into() })
        );
        assert_eq!(parse_reversed(r#"{"reversed":false}"#), None);
        assert_eq!(parse_reversed("garbage"), None);
    }

    #[test]
    fn config_value_rex_selects_the_rex_backend() {
        assert_eq!(MultiplexerKind::parse(" Rex "), Some(MultiplexerKind::Rex));
        assert_eq!(MultiplexerKind::Rex.as_str(), "rex");
        assert_eq!(super::super::backend_for(MultiplexerKind::Rex).name(), "rex");
    }

    /// The snapshot runs on every `*` refresh, in the caller's
    /// principal. `session.view` (and `session.list_blocks`,
    /// `session.describe_block`, `block inspect`) makes the server
    /// record that session as the newest in the principal's focus
    /// history, so polling every session with it made `last-session`
    /// jump to the last session in `session.list` order instead of the
    /// previous one. The script must only use reads that record
    /// nothing: `session.list`, `session.attach` (whose reply carries
    /// the view) and `block.method`.
    #[test]
    fn snapshot_script_only_uses_reads_that_record_no_focus() {
        for script in [SNAPSHOT_LUA, READ_LUA, SWITCH_LUA] {
            for quiet in ["session.list", "session.attach"] {
                assert!(script.contains(quiet), "script should use {quiet}");
            }
            for recording in ["session.view", "session.list_blocks", "session.describe_block"] {
                assert!(
                    !script.contains(&format!("\"{recording}\"")),
                    "script must not call {recording}: it records focus history"
                );
            }
        }
    }

    #[test]
    fn read_script_takes_only_plain_block_ids() {
        let script = read_script("block:01a2-ff", None).unwrap();
        assert!(script.contains("block_id = \"block:01a2-ff\"") && !script.contains('@'));
        assert!(script.contains("local hint = \"\""));
        assert_eq!(read_script("", None), None);
        assert_eq!(read_script("block:x\"}) os.exit() --", None), None);
    }

    /// A known session is asked first, so a hit costs two RPCs instead
    /// of two per session listed before it. It is checked like the
    /// block id, since it goes into the script too.
    #[test]
    fn read_script_asks_the_known_session_first() {
        let script = read_script("block:x", Some("session:a-1")).unwrap();
        assert!(script.contains("local hint = \"session:a-1\"") && !script.contains('@'));
        assert_eq!(read_script("block:x", Some("session:a\" os.exit() --")), None);
        assert_eq!(read_script("block:x", Some("")), None);
    }

    #[test]
    fn parse_read_keeps_the_last_lines_above_the_blank_screen_rows() {
        assert_eq!(parse_read("\"a\\nb\\nc\\n\\n  \\n\"", 2).as_deref(), Some("b\nc"));
        assert_eq!(parse_read("\"\"", 2).as_deref(), Some(""));
        assert_eq!(parse_read("", 2), None, "block not found prints nothing");
    }

    #[test]
    fn only_the_focused_block_of_the_active_window_is_active() {
        for (window, focused) in [(true, true), (true, false), (false, true)] {
            let mut b = block("session:a", "work", "window:1", "block:x", "/tmp");
            b.session_active_window = window;
            b.focused = focused;
            assert_eq!(block_to_pane(b).active, window && focused);
        }
    }

    #[test]
    fn parse_snapshot_tolerates_empty_and_garbage() {
        assert!(parse_snapshot("\"\"").is_empty());
        assert!(parse_snapshot("").is_empty());
        assert!(parse_snapshot("not json").is_empty());
        let stdout = serde_json::to_string("garbage\n{\"nope\":1}").unwrap();
        assert!(parse_snapshot(&stdout).is_empty());
    }

    #[test]
    fn block_maps_to_pane_with_session_as_focus_target() {
        let p = block_to_pane(block("session:a", "work", "window:1", "block:x", "/tmp"));
        assert_eq!(p.pane_id, "block:x");
        assert_eq!(p.window_id, "session:a");
        assert_eq!(p.tab_id, "window:1");
        assert_eq!(p.session_label, "work");
        assert_eq!(p.path, "/tmp");
    }

    #[test]
    fn sessions_group_blocks_and_dedupe_roots() {
        let blocks = vec![
            block("session:a", "work", "window:1", "block:1", "/src"),
            block("session:b", "play", "window:2", "block:2", "/tmp"),
            block("session:a", "work", "window:1", "block:3", "/src"),
            block("session:a", "work", "window:3", "block:4", "/etc"),
        ];
        let s = sessions_from_blocks(&blocks);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].id, "session:a");
        assert_eq!(s[0].name, "work");
        assert_eq!(s[0].roots, ["/src", "/etc"]);
        assert_eq!(s[1].roots, ["/tmp"]);
    }

    #[test]
    fn qualified_ids_round_trip() {
        assert_eq!(qualify("", "block:x"), "block:x");
        assert_eq!(qualify("lphar", "block:x"), "lphar/block:x");
        assert_eq!(split_target("lphar/block:x"), (Some("lphar"), "block:x"));
        assert_eq!(split_target("har@lphar/session:a"), (Some("har@lphar"), "session:a"));
        assert_eq!(split_target("block:x"), (None, "block:x"));
        // A plain label with a slash is not a remote target.
        assert_eq!(split_target("api/v2"), (None, "api/v2"));
        assert_eq!(split_target("/session:a"), (None, "/session:a"));
    }

    #[test]
    fn host_selection_parses() {
        assert_eq!(parse_host_selection(""), HostSelection::Off);
        assert_eq!(parse_host_selection(" OFF "), HostSelection::Off);
        assert_eq!(parse_host_selection("all"), HostSelection::All);
        assert_eq!(
            parse_host_selection("lphar, PROXMOX ,"),
            HostSelection::Only(vec!["lphar".into(), "PROXMOX".into()])
        );
        assert_eq!(parse_host_selection(" , "), HostSelection::Off);
    }

    const HOSTS: &str = r#"{
      "home": {"label": "", "endpoint": "unix:///tmp/rex.sock", "this_machine": true},
      "hosts": [
        {"host": {"label": "har@lphar", "endpoints": ["ssh:\/\/har@lphar"]}},
        {"host": {"label": "lphar", "endpoints": ["ssh://har@lphar"]}},
        {"host": {"label": "PROXMOX", "endpoints": ["ssh://root@pve-1.fritz.box"]}},
        {"host": {"label": "pve-1.fritz.box", "endpoints": ["ssh://root@pve-1.fritz.box"]}},
        {"host": {"label": "arrakis", "endpoints": ["ssh://har@arrakis.fritz.box:22"]}}
      ]
    }"#;

    #[test]
    fn pick_hosts_dedupes_machines_and_skips_this_one() {
        assert!(pick_hosts(HOSTS, &HostSelection::Off, "arrakis").is_empty());
        assert_eq!(
            pick_hosts(HOSTS, &HostSelection::All, "arrakis.fritz.box"),
            ["lphar", "PROXMOX"]
        );
        assert_eq!(
            pick_hosts(HOSTS, &HostSelection::All, ""),
            ["lphar", "PROXMOX", "arrakis"]
        );
        let only = HostSelection::Only(vec!["har@lphar".into()]);
        assert_eq!(pick_hosts(HOSTS, &only, "arrakis"), ["har@lphar"]);
        assert!(pick_hosts("garbage", &HostSelection::All, "").is_empty());
    }

    #[test]
    fn remote_block_maps_to_qualified_pane() {
        let mut b = block("session:a", "work", "window:1", "block:x", "/home/har");
        b.host = "lphar".into();
        let p = block_to_pane(b.clone());
        assert_eq!(p.pane_id, "lphar/block:x");
        assert_eq!(p.window_id, "lphar/session:a");
        assert_eq!(p.tab_id, "lphar/window:1");
        assert_eq!(p.session_label, "lphar:work");
        b.session_label.clear();
        assert_eq!(block_to_pane(b).session_label, "lphar");
    }

    const CLIENTS: &str = r#"{"clients": [
      {"client_id": "client:app1", "info": {"kind": "app", "label": "arrakis"}},
      {"client_id": "client:cli", "info": {"kind": "cli"}},
      {"client_id": "client:app2", "info": {"kind": "app", "label": "laptop"}}
    ]}"#;

    /// The clients a machine with other hosts connected sees: this
    /// Mac's app over the local socket as uid 501, and another host's
    /// app over the network. The block a script created has no owner,
    /// so [`Caller::read`] has to fall back to this Mac's app; picking
    /// the other host's app fails (it lives on a server it isn't
    /// connected to here) or sends the selection to the wrong screen.
    #[test]
    fn caller_app_client_skips_the_apps_of_other_hosts() {
        let mixed = r#"{"clients": [
          {"client_id": "client:here", "info": {"kind": "app", "label": "arrakis"},
           "principal": {"kind": "peer", "uid": 501}},
          {"client_id": "client:elsewhere", "info": {"kind": "app", "label": "lphar"},
           "principal": {"kind": "tailscale"}},
          {"client_id": "client:cli", "info": {"kind": "cli"},
           "principal": {"kind": "peer", "uid": 501}}
        ]}"#;
        assert_eq!(pick_caller_app_client(mixed, Some(501)).as_deref(), Some("client:here"));
        // Another user's app on this machine is not the caller's.
        assert_eq!(pick_caller_app_client(mixed, Some(1000)), None);
        // No uid (not a Unix peer) leaves it to rex rather than guessing.
        assert_eq!(pick_caller_app_client(mixed, None), None);
        // Two local app clients: ambiguous, let rex complain rather
        // than drive one of them.
        let two_local = r#"{"clients": [
          {"client_id": "client:a", "info": {"kind": "app"}, "principal": {"kind": "peer", "uid": 501}},
          {"client_id": "client:b", "info": {"kind": "app"}, "principal": {"kind": "peer", "uid": 501}}
        ]}"#;
        assert_eq!(pick_caller_app_client(two_local, Some(501)), None);
        // An app whose principal is unknown is treated as not local.
        let unknown = r#"{"clients": [
          {"client_id": "client:a", "info": {"kind": "app"}}
        ]}"#;
        assert_eq!(pick_caller_app_client(unknown, Some(501)), None);
    }

    #[test]
    fn client_label_is_found_by_id_or_label() {
        assert_eq!(client_label(CLIENTS, "client:app1").as_deref(), Some("arrakis"));
        assert_eq!(client_label(CLIENTS, "laptop").as_deref(), Some("laptop"));
        assert_eq!(client_label(CLIENTS, "client:nope"), None);
    }

    fn caller() -> Caller {
        Caller {
            client: Some("client:here".into()),
            label: Some("arrakis".into()),
            session: Some("session:mine".into()),
        }
    }

    /// A client id is only valid on the server that issued it; the
    /// app's label is the same everywhere.
    #[test]
    fn switch_script_names_the_app_by_id_here_and_by_label_elsewhere() {
        let block = Target::Block { id: "block:x", session: Some("session:a") };
        let local = switch_script(false, block, &caller());
        assert!(
            local.contains(
                r#"local target, app, delays = {block = "block:x", session = "session:a", shown = "session:mine"}, {id = "client:here"}, {0.1, "#
            ),
            "{local}"
        );
        let remote = switch_script(true, block, &caller());
        assert!(
            remote.contains(
                r#"= {block = "block:x", session = "session:a"}, {label = "arrakis"}, {0.1, "#
            ),
            "{remote}"
        );
        assert!(!remote.contains('@'));
    }

    #[test]
    fn switch_script_escapes_labels() {
        let script = switch_script(false, Target::Label("a\"} os.exit() --@APP@\n"), &caller());
        assert!(
            script.contains(r#"{label = "a\034\125 os.exit\040\041 --\064APP\064\010"}, {id = "#),
            "{script}"
        );
        let windowless = Target::Session { id: "session:a", window: Some("") };
        assert!(switch_script(false, windowless, &caller()).contains(r#"{session = "session:a"}"#));
    }

    #[test]
    fn focus_command_passes_the_known_session() {
        assert_eq!(
            RexBackend.focus_pane_in("lphar/block:x", Some("lphar/session:a"), "").unwrap(),
            "smarthistory rex focus-pane lphar/block:x --session session:a"
        );
    }

    #[test]
    fn remote_staged_commands_name_the_host() {
        let b = RexBackend;
        assert_eq!(
            b.focus_pane("lphar/block:x", "").unwrap(),
            "smarthistory rex focus-pane lphar/block:x"
        );
        assert_eq!(
            b.send_in_pane_command("har@lphar/block:x", "ls").unwrap(),
            "smarthistory rex send har@lphar/block:x ls"
        );
    }

    #[test]
    fn remote_state_shows_listed_fresh_hosts_in_order() {
        let now = std::time::Instant::now();
        let mut b = block("session:a", "work", "window:1", "block:x", "/home/har");
        b.host = "lphar".into();
        let mut c = block("session:b", "ops", "window:2", "block:y", "/root");
        c.host = "PROXMOX".into();
        let mut state = RemoteState {
            hosts: vec!["PROXMOX".into(), "lphar".into()],
            ..Default::default()
        };
        state.snapshots.insert("lphar".into(), (now, vec![b]));
        state.snapshots.insert("PROXMOX".into(), (now, vec![c]));
        let ids: Vec<String> = state.panes().into_iter().map(|p| p.pane_id).collect();
        assert_eq!(ids, ["PROXMOX/block:y", "lphar/block:x"]);
        // A host no longer asked for is not shown.
        state.hosts = vec!["lphar".into()];
        assert_eq!(state.panes().len(), 1);
        // Nor is a snapshot past REMOTE_STALE.
        if let Some(old) = now.checked_sub(REMOTE_STALE + std::time::Duration::from_secs(1)) {
            state.snapshots.get_mut("lphar").unwrap().0 = old;
            assert!(state.panes().is_empty());
        }
    }

    #[test]
    fn staged_commands_quote_their_arguments() {
        let b = RexBackend;
        assert_eq!(
            b.focus_pane("block:x", "").unwrap(),
            "smarthistory rex focus-pane block:x"
        );
        assert!(b.focus_pane("", "").is_none());
        assert_eq!(
            b.focus_session("session:a").unwrap(),
            "smarthistory rex focus-session session:a"
        );
        assert!(b.focus_session("").is_none());
        let create = b
            .create_command(Path::new("/var/tmp/My Work"), "work")
            .unwrap();
        assert_eq!(create, "smarthistory rex new work '/var/tmp/My Work'");
        let send = b.send_in_pane_command("block:x", "sh .command /tmp").unwrap();
        assert_eq!(
            send,
            "smarthistory rex send block:x 'sh .command /tmp'"
        );
    }
}
