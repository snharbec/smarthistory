//! Shared formatting helpers used by both the CLI (`main.rs`) and the
//! TUI (`tui.rs`). Keeping them in one place avoids drift when the
//! format string or the "N/A" sentinel changes.

use chrono::Datelike;

/// Parse a boolean config/session value. Accepts "on", "true", "1",
/// "yes" (case-insensitive) as true; "off", "false", "0", "no" as
/// false. Anything else falls back to `default` rather than failing.
pub fn parse_bool(s: &str, default: bool) -> bool {
    match s.trim().to_ascii_lowercase().as_str() {
        "on" | "true" | "1" | "yes" => true,
        "off" | "false" | "0" | "no" => false,
        _ => default,
    }
}

/// Turn a free-text display name into a config-file-safe key
/// fragment: lowercased, runs of anything that isn't
/// ASCII-alphanumeric/`-`/`_` collapsed to a single `-`, leading/
/// trailing `-` trimmed. Used to derive `session.<key>`/`host.<key>`
/// keys from a session/host's display name (e.g. "⛩️ Home " →
/// "home", "SmartHistory" → "smarthistory") — see
/// `Config::write_new_entry_to_config`'s use via `unique_slug` and
/// the SSH-config auto-append merge in `Config::parse`. Falls back to
/// `fallback` (e.g. `"session"`/`"host"`) when nothing alphanumeric
/// survives (an all-emoji name, an empty string).
pub fn slugify(name: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut last_was_sep = true; // swallow a leading separator
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
            last_was_sep = false;
        } else if !last_was_sep {
            out.push('-');
            last_was_sep = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        fallback.to_string()
    } else {
        out
    }
}

/// [`slugify`] `name`, then disambiguate against `existing` keys by
/// appending `-2`, `-3`, … until the result doesn't collide — e.g. a
/// second host named "paperless" becomes `paperless-2`. Used
/// whenever a new `session.<key>`/`host.<key>` entry is about to be
/// created (the F5/F6 "add entry" dialogs, the zoxide save prompt,
/// and the SSH-config auto-append merge), so two entries can never
/// silently clobber each other the way two `session.<id>` lines with
/// the same numeric id used to.
pub fn unique_slug<'a>(existing: impl Iterator<Item = &'a str>, name: &str, fallback: &str) -> String {
    let base = slugify(name, fallback);
    let existing: std::collections::HashSet<&str> = existing.collect();
    if !existing.contains(base.as_str()) {
        return base;
    }
    let mut n = 2u32;
    loop {
        let candidate = format!("{base}-{n}");
        if !existing.contains(candidate.as_str()) {
            return candidate;
        }
        n += 1;
    }
}

/// Format a Unix epoch (seconds) as "dd.Mon.YYYY HH:MM:SS" in UTC, e.g.
/// "03.Jun.2026 17:43:01". Returns a placeholder string for invalid
/// timestamps so that history items with no valid time stamp can still
/// be displayed and treated as very old.
pub fn format_time(epoch: i64) -> String {
    use chrono::TimeZone;
    match chrono::Local.timestamp_opt(epoch, 0).single() {
        Some(dt) => dt.format("%d.%b.%Y %H:%M:%S").to_string(),
        None => "(unknown)".to_string(),
    }
}

/// Human-readable file size. Ladder:
///   < 1 KiB  -> "N B"
///   < 1 MiB  -> "N.N KiB"
///   else     -> "N.N MiB"
/// Negative or zero returns "0 B". The
/// caller is expected to have already
/// handled directories (which have
/// empty size strings).
pub fn format_size(len: u64) -> String {
    if len < 1024 {
        format!("{} B", len)
    } else if len < 1024 * 1024 {
        format!("{:.1} KiB", len as f64 / 1024.0)
    } else {
        format!("{:.1} MiB", len as f64 / (1024.0 * 1024.0))
    }
}

/// Escape newlines (and carriage
/// returns) in a field value for
/// safe line-based output. The CLI
/// prints one row per line; fields
/// like `command` and `output` can
/// contain newlines which would
/// otherwise split a single row into
/// multiple lines (and break the
/// zsh-widget's `(f)`-parameter
/// record splitter). The zsh widget
/// reverses the escape in shell
/// before assigning to `BUFFER`.
///
/// The escape sequences chosen
/// (`\n` and `\r`) are the standard
/// C-style backslash escapes. They
/// are unambiguous because zsh's
/// shell parser never produces literal
/// `\` + `n` / `r` in a command
/// typed at the prompt.
pub fn escape_field_for_output(s: &str) -> String {
    s.replace('\n', "\\n").replace('\r', "\\r")
}

/// How long a command ran: `340ms`, `3.2s`, `45s`, `2m05s`, `1h10m`.
pub fn format_duration_ms(ms: i64) -> String {
    let ms = ms.max(0);
    let secs = ms / 1000;
    match secs {
        0 => format!("{ms}ms"),
        1..=9 => format!("{secs}.{}s", ms % 1000 / 100),
        10..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m{:02}s", secs / 60, secs % 60),
        _ => format!("{}h{:02}m", secs / 3600, secs % 3600 / 60),
    }
}

/// Human-readable difference between `epoch` and now, using the largest
/// non-zero unit. Ladder (with short unit suffixes):
///   year   -> "1y", 2y, ...
///   month  -> "1mo", 2mo, ...
///   day    -> "1d", 2d, ...
///   hour   -> "1h", 2h, ...
///   minute -> "1m", 2m, ...
///   second -> "1s", 2s, ...
/// Returns a placeholder "999y" for non-positive or out-of-range
/// timestamps so they sort as the oldest possible entries.
pub fn format_diff(epoch: i64) -> String {
    let now = chrono::Utc::now().naive_utc();
    let Some(then) = chrono::DateTime::from_timestamp(epoch, 0).map(|dt| dt.naive_utc()) else {
        return "999y".to_string();
    };
    if epoch <= 0 {
        return "999y".to_string();
    }

    // Calendar-month diff first, since it's non-uniform in seconds.
    // A raw `year*12 + month` difference overcounts by one whenever
    // `now`'s day-of-month hasn't yet reached `then`'s: e.g. Aug 1
    // minus Jul 27 (5 days ago) gives month=8 - month=7 = 1, even
    // though a full calendar month hasn't actually elapsed. Subtract
    // 1 in that case — the same "hasn't had its monthiversary yet"
    // adjustment used for age-in-years calculations — so a small
    // gap that merely crosses a month boundary still falls through
    // to the day/hour/minute/second ladder below instead of being
    // misreported as "1M".
    let mut months = (now.year() - then.year()) * 12 + (now.month() as i32 - then.month() as i32);
    if now.day() < then.day() {
        months -= 1;
    }
    // `mo`, not `M`: a lone `M` next to `m` (minutes) read as
    // "1 minute" at a glance.
    if months >= 12 {
        return format!("{}y", months / 12);
    }
    if months > 0 {
        return format!("{}mo", months);
    }

    let delta = now - then;
    let secs = delta.num_seconds();
    if secs < 60 {
        return format!("{}s", secs.max(0));
    }
    let mins = delta.num_minutes();
    if mins < 60 {
        return format!("{}m", mins);
    }
    let hours = delta.num_hours();
    if hours < 24 {
        return format!("{}h", hours);
    }
    let days = delta.num_days();
    format!("{}d", days)
}

/// Escape the SQLite `LIKE` wildcards (`%` and `_`) in a user-supplied
/// search string. Without this, a query like `100%` would match anything
/// containing `100` followed by anything. The `\` is also escaped so
/// users can search for a literal backslash.
pub fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch == '%' || ch == '_' || ch == '\\' {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Escape `*`, `?`, and `[` in a
/// GLOB pattern so the user's
/// literal text is matched.
/// SQLite's `GLOB` operator uses
/// `*` (any sequence), `?` (any
/// single char), and `[...]` (char
/// class) as wildcards — these
/// must be escaped (by wrapping
/// with `[...]`) so the user's
/// query text is treated
/// literally.
pub fn escape_glob(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch == '*' || ch == '?' || ch == '[' {
            out.push('[');
            out.push(ch);
            out.push(']');
        } else {
            out.push(ch);
        }
    }
    out
}

/// Whether `pattern` matches the whole `text`; `*` stands for any text and
/// `?` for one character.
pub(crate) fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    // Where to go on when a character doesn't fit: after the last `*`,
    // which then takes one more. Earlier ones never need to change.
    let mut star = None;
    while ti < t.len() {
        if p.get(pi) == Some(&'*') {
            star = Some((pi + 1, ti));
            pi += 1;
        } else if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if let Some((after, taken)) = star {
            star = Some((after, taken + 1));
            pi = after;
            ti = taken + 1;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// Canonicalize a directory path the
/// way the rest of smarthistory
/// expects it to be stored and
/// compared.
///
/// The problem this solves: on
/// macOS the user's home directory
/// and other paths are exposed
/// under `/Users/...` (the
/// "synthetic" path the user
/// types) but the kernel sees the
/// same physical directory at
/// `/Volumes/HUGE/...` (the real
/// path on the mounted volume).
/// The shell's `$PWD` is the
/// synthetic path; `env::current_dir()`
/// (which `preexec` triggers when
/// our binary runs) is the real
/// path. If we store one and
/// compare against the other in
/// DIR mode, the filter returns
/// no rows even though the user
/// has been running commands in
/// that directory.
///
/// The fix: canonicalize on both
/// sides. `std::fs::canonicalize`
/// follows symlinks and resolves
/// volume mounts, so both
/// `/Users/har` and
/// `/Volumes/HUGE/har` collapse
/// to the same absolute path
/// (whichever one is the real
/// mount). When the path doesn't
/// exist anymore (deleted
/// directory, unmounted volume)
/// the syscall fails and we fall
/// back to the input string so
/// insert doesn't crash.
///
/// Returns the canonical path as
/// a String. Empty input returns
/// empty (we don't want to store
/// an empty `directory` column;
/// the schema treats it as "no
/// filter").
/// Expand a leading `~` (or a
/// `$HOME` / configured
/// `homemap` prefix on an
/// absolute path) to the
/// `~`-shorthand form.
///
/// `path` semantics:
/// - `~` (alone) → matches
///   against the first home in
///   `homes`; the canonical
///   `/` form. With the default
///   `[$HOME]` and a missing
///   `$HOME`, returns the
///   empty string.
/// - `~/x` → matched-home + `x`.
/// - `/x` absolute, with `/x`
///   starting with one of
///   `homes` → `~/x` (or `~`
///   if `x` is empty).
/// - `/x` absolute, NOT under
///   any home → unchanged.
/// - `x` (relative) → unchanged.
/// - `~user/...` → unchanged
///   (we deliberately don't
///   support `~other_user`
///   expansion).
/// - empty → unchanged.
///
/// **`homes` ordering**:
/// most-specific prefix wins.
/// We try the longest home
/// first, so `/Volumes/HUGE/har/foo`
/// matches `/Volumes/HUGE/har` over
/// `/Users/har` (if both are in
/// `homes`).
///
/// Returns a `Cow<str>` so
/// callers that pass an
/// already-short path don't
/// pay for an allocation.
///
/// **Why this exists**: tmux
/// (and most C programs) do
/// NOT do `~` expansion —
/// `tmux new-session -d -c
/// '~/work'` silently creates a
/// session in the user's home
/// directory, not `~/work`.
/// The shell snippets that
/// source this binary *do*
/// expand `~` in `BUFFER=...`
/// before submit, but our
/// staged command runs through
/// the snippet verbatim, so we
/// have to expand `~` ourselves
/// before passing the path to
/// `tmux new-session -c`.
pub fn shorten_home_path<'a>(path: &'a str, homes: &[String]) -> std::borrow::Cow<'a, str> {
    use std::borrow::Cow;
    // Sort homes longest-first so
    // the most-specific match
    // wins. e.g. if `homes =
    // ["/Users/har",
    // "/Volumes/HUGE/har"]`,
    // `/Volumes/HUGE/har/foo`
    // matches `/Volumes/HUGE/har`
    // — the `~/foo` form, not
    // `~/Volumes/HUGE/har/foo`.
    let mut sorted: Vec<&str> = homes
        .iter()
        .filter(|h| !h.is_empty())
        .map(String::as_str)
        .collect();
    sorted.sort_by_key(|s| std::cmp::Reverse(s.len()));
    // Bare `~` is left alone.
    // Originally this arm
    // expanded to the longest
    // home (e.g. `/Volumes/HUGE/har`),
    // but that made the
    // `smarthistory update`
    // subcommand non-idempotent:
    // a previously-shortened
    // row's `~` would re-expand
    // to the home on the second
    // pass, then re-shorten on
    // the third, oscillating.
    // Pass-through is the
    // idempotent answer: the
    // function is a one-way
    // shortener (absolute →
    // `~/x`), and `~` is
    // already in the target
    // form. (Callers that
    // actually want the
    // absolute `$HOME` from a
    // user-typed `~` can read
    // `env::var("HOME")` directly;
    // that's not this
    // function's job.)
    if path == "~" {
        return Cow::Borrowed(path);
    }
    // `~/x` is already the
    // short form — pass
    // through unchanged.
    // (Don't re-expand it back
    // to `$HOME/x`; the caller
    // already chose the short
    // form. This is the
    // idempotence contract:
    // running the function on
    // an already-short path is
    // a no-op. Without it, the
    // `smarthistory update`
    // subcommand's second
    // invocation would
    // un-shorten everything.)
    if path.starts_with("~/") {
        return Cow::Borrowed(path);
    }
    // Absolute paths under any
    // home in `homes` get the
    // `~/...` shortening. The
    // path-segment boundary
    // check (the remainder
    // starts with `/` or is
    // empty) prevents
    // `/Users/harry/...` from
    // matching a `/Users/har`
    // home prefix.
    for home in &sorted {
        if path == *home {
            return Cow::Borrowed("~");
        }
        if let Some(rest) = path
            .strip_prefix(*home)
            .filter(|r| r.is_empty() || r.starts_with('/'))
        {
            return Cow::Owned(format!("~{}", rest));
        }
    }
    // No allocation for the
    // common cases (relative
    // paths, absolute paths
    // outside any home, empty
    // input, or unsupported
    // `~user/...` form).
    Cow::Borrowed(path)
}

/// Shorten every directory component of `path` down to its first
/// character (two characters for a dotfile-style directory, e.g.
/// `.config` -> `.c`, so it doesn't collapse to a bare `.` and read
/// as "current directory") while leaving the FINAL component (the
/// filename) fully intact — the classic shell-prompt path-shortening
/// convention (`~/w/p/src/main.rs` for
/// `~/work/project/src/main.rs`). `homes` is passed straight through
/// to [`shorten_home_path`] first, so an absolute path under any
/// configured home collapses to `~/...` before the per-component
/// abbreviation runs; `~` itself is left as `~`, never abbreviated
/// further. Used by ag (`,`) mode to show a content match's file
/// path up front, as compactly as possible, without ever truncating
/// the filename the user actually needs to recognize.
///
/// A path with no directory component (a bare filename, or an
/// already-shortened one-segment string) is returned unchanged.
pub fn shorten_path_dirs(path: &str, homes: &[String]) -> String {
    let home_shortened = shorten_home_path(path, homes);
    let mut parts: Vec<&str> = home_shortened.split('/').collect();
    let Some(filename) = parts.pop() else {
        return home_shortened.into_owned();
    };
    let mut out: Vec<String> = parts
        .into_iter()
        .map(|segment| {
            if segment.is_empty() || segment == "~" {
                // Empty means a leading `/` (root) or a doubled
                // separator — preserve as-is so the join below still
                // produces a leading slash. `~` is already as short
                // as it gets.
                segment.to_string()
            } else if segment.starts_with('.') && segment.len() > 1 {
                segment.chars().take(2).collect()
            } else {
                segment.chars().take(1).collect()
            }
        })
        .collect();
    out.push(filename.to_string());
    out.join("/")
}

/// Convenience: shorten `path`
/// using `$HOME` only.
/// Equivalent to
/// `shorten_home_path(path, &[$HOME])`
/// but reads `$HOME` itself, so
/// callers don't have to. The
/// "expand" name is historical
/// (the function does NOT
/// expand `~/x` to `$HOME/x`).
pub fn expand_home(path: &str) -> std::borrow::Cow<'_, str> {
    let home = std::env::var("HOME").unwrap_or_default();
    shorten_home_path(path, &[home])
}

/// Like `expand_home` but accepts a
/// user-configured `home_map`
/// (in addition to `$HOME`).
/// Used by the TUI's render and
/// action layer when a `Config`
/// is in scope; the `smarthistory
/// update` subcommand uses the
/// same helper to rewrite the DB.
pub fn expand_home_with_config<'a>(
    path: &'a str,
    home_map: &[std::path::PathBuf],
) -> std::borrow::Cow<'a, str> {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut homes: Vec<String> = Vec::with_capacity(home_map.len() + 1);
    // `home_map` last so `$HOME`
    // wins in a tie (both are
    // present, both the same
    // length). For length-
    // distinct prefixes,
    // most-specific still wins
    // via the `sort_by_key(Reverse)`
    // inside `expand_home_with`.
    if !home.is_empty() {
        homes.push(home);
    }
    for h in home_map {
        // Skip empties. Don't
        // canonicalize here —
        // the user-supplied path
        // is already the form
        // they want to match
        // against. The DB-stored
        // paths are canonical
        // (per `current_directory_for_storage`'s
        // contract) and the
        // user-supplied `homemap`
        // is a real path on disk,
        // so they should match
        // without further
        // normalization.
        if let Some(s) = h.to_str()
            && !s.is_empty()
        {
            homes.push(s.to_string());
        }
    }
    shorten_home_path(path, &homes)
}

/// Expand a leading `~/x`
/// using the home list.
/// This is the *opposite*
/// of `shorten_home_path`:
/// the function takes a
/// path that may be in
/// short form (`~/x`) or
/// already absolute
/// (`/Users/har/x`,
/// `/Volumes/HUGE/har/x`),
/// and returns the
/// absolute form using
/// the **longest** home
/// in the list (so
/// `/Volumes/HUGE/har/x`
/// wins over
/// `/Users/har/x` when
/// the homemap is set).
///
/// Used by
/// `normalize_for_compare`
/// to put both the
/// DB-side and the
/// tmux-side paths in
/// the same absolute
/// form before
/// canonicalization. The
/// previous behaviour
/// was to call
/// `shorten_home_path`
/// (which is idempotent
/// in the short
/// direction) and then
/// `canonicalize_directory`,
/// but that left DB
/// rows in `~/x` form
/// unresolved on the
/// canonicalize step
/// (no real path
/// `~/x` exists), so
/// the tmux lookup
/// never matched.
///
/// `~/x` (no path) is
/// expanded to the
/// first home. Absolute
/// paths are returned
/// unchanged. Other
/// inputs (relative
/// paths, paths outside
/// any home) are
/// returned verbatim.
pub fn expand_home_to_absolute<'a>(path: &'a str, homes: &[String]) -> std::borrow::Cow<'a, str> {
    use std::borrow::Cow;
    if path.is_empty() {
        return Cow::Borrowed(path);
    }
    // `~/` expands to the
    // longest home in the
    // sorted list (most-
    // specific wins).
    if let Some(rest) = path.strip_prefix("~/") {
        // Sort homes longest-
        // first to match the
        // convention used by
        // `shorten_home_path`.
        let mut sorted: Vec<&str> = homes
            .iter()
            .filter(|h| !h.is_empty())
            .map(String::as_str)
            .collect();
        sorted.sort_by_key(|s| std::cmp::Reverse(s.len()));
        if let Some(home) = sorted.first() {
            return Cow::Owned(format!("{}/{}", home, rest));
        }
        return Cow::Borrowed(path);
    }
    // Bare `~` expands to
    // the longest home.
    if path == "~" {
        let mut sorted: Vec<&str> = homes
            .iter()
            .filter(|h| !h.is_empty())
            .map(String::as_str)
            .collect();
        sorted.sort_by_key(|s| std::cmp::Reverse(s.len()));
        if let Some(home) = sorted.first() {
            return Cow::Owned(home.to_string());
        }
        return Cow::Borrowed(path);
    }
    // Already absolute —
    // pass through. The
    // caller will
    // `canonicalize_directory`
    // it next, which
    // handles macOS
    // volume mounts.
    Cow::Borrowed(path)
}

/// Normalize a path for
/// equivalence comparisons
/// across different sources
/// (DB rows vs tmux-reported
/// panes). The transformation
/// is:
/// 1. Expand a leading `~/`
///    using the home list
///    (so the DB's
///    `~/Sources/foo` becomes
///    `/Users/har/Sources/foo`
///    or the homemap form).
///    This step is what was
///    missing before: a
///    `~/x` DB row would
///    fail
///    `std::fs::canonicalize`
///    (the path doesn't
///    exist as `~/x`) and
///    fall back to the
///    un-resolved input,
///    which never matches
///    the tmux side.
/// 2. Run
///    `std::fs::canonicalize`
///    to resolve any macOS
///    volume mounts (so
///    `/Users/har/x` and
///    `/Volumes/HUGE/har/x`
///    collapse to the same
///    physical path on the
///    user's setup).
/// 3. If canonicalize fails
///    (e.g. the directory
///    was unmounted between
///    insert and query),
///    return the home-
///    expanded form
///    verbatim so the
///    comparison still has
///    a string to compare.
///
/// Two paths that refer to
/// the same physical
/// directory always
/// normalize to the same
/// string, so this is
/// safe to use as a key in
/// `tmux_windows.iter().find(...)`.
pub fn normalize_for_compare(path: &str, homes: &[String]) -> String {
    if path.is_empty() {
        return String::new();
    }
    // Step 1: expand a
    // leading `~/` if the
    // path uses the short
    // form. We do this with
    // `expand_home_to_absolute`
    // so a
    // `homemap=/Volumes/HUGE/har`
    // config still wins in
    // length-tie cases. The
    // helper returns
    // `Cow<'_, str>` so the
    // allocation is avoided
    // for paths that don't
    // need expansion (e.g.
    // tmux-reported absolute
    // paths).
    let expanded = expand_home_to_absolute(path, homes);
    // Step 2: resolve any
    // macOS volume mounts /
    // symlinks. tmux reports
    // a real absolute path
    // so this typically
    // succeeds.
    let canonical = canonicalize_directory(&expanded);
    if canonical.is_empty() {
        // Canonicalize failed
        // AND the input was
        // empty (the
        // canonicalize helper
        // returns empty on
        // empty input).
        return String::new();
    }
    canonical
}

pub fn canonicalize_directory(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    // Never stat a network / automount path here. `std::fs::canonicalize`
    // issues one `readlink()` per path component, and on a dead CIFS/NFS
    // share (or an `autofs` entry whose trigger hangs) each of those
    // blocks for the mount's timeout — tens of seconds per component.
    // That froze the whole TUI on startup in the `*` panes view, which
    // canonicalizes every live pane's cwd. Skipping is the documented
    // fallback anyway: the `Err(_)` arm below returns the input
    // verbatim, so both the stored and the queried side still compare
    // equal.
    if path.starts_with('/') && is_on_network_mount(path) {
        return path.to_string();
    }
    match std::fs::canonicalize(path) {
        Ok(p) => p.to_string_lossy().into_owned(),
        // Fall back to the input
        // verbatim. This is the same
        // value the query side will
        // canonicalize too, so if
        // canonicalize fails for both
        // (e.g. the volume was
        // unmounted between insert
        // and query) the two strings
        // are still equal and the
        // filter works.
        Err(_) => path.to_string(),
    }
}

/// Filesystem types whose path lookups can block for a long time when
/// the backing store is unreachable: a CIFS/NFS server that went away,
/// an sshfs/rclone/gvfs mount over a dead link, or an `autofs` entry
/// whose trigger never answers. `canonicalize_directory` refuses to
/// touch paths under these.
fn is_network_fs_type(fstype: &str) -> bool {
    matches!(
        fstype,
        "nfs"
            | "nfs4"
            | "cifs"
            | "smb3"
            | "smbfs"
            | "afs"
            | "9p"
            | "ceph"
            | "glusterfs"
            | "davfs"
            | "davfs2"
            | "lustre"
            | "beegfs"
            | "ncpfs"
            | "ocfs2"
            | "gfs2"
            | "autofs"
    ) || fstype.starts_with("fuse.")
}

/// True when `path` lives under a mount point whose filesystem type is
/// network/remote (see [`is_network_fs_type`]). Purely a string test
/// against the cached mount table — it never touches the path itself,
/// which is the point: it must be safe to call on a path whose stat
/// calls would hang.
pub fn is_on_network_mount(path: &str) -> bool {
    if path.is_empty() {
        return false;
    }
    let p = std::path::Path::new(path);
    mount_table()
        .iter()
        .any(|(mount_point, fstype)| is_network_fs_type(fstype) && p.starts_with(mount_point))
}

/// Cached mount table plus the instant it was read: see [`mount_table`].
type MountTableCache =
    std::sync::Mutex<Option<(std::time::Instant, Vec<(String, String)>)>>;

/// `(mount point, fstype)` pairs from the kernel's mount table, cached
/// for a couple of seconds. The TUI calls `canonicalize_directory` in
/// hot loops (once per pane / directory row), so re-parsing
/// `/proc/self/mountinfo` on every call would be wasteful; a short TTL
/// keeps up with shares that get mounted or unmounted while the TUI
/// runs.
fn mount_table() -> Vec<(String, String)> {
    use std::sync::LazyLock;
    use std::time::{Duration, Instant};

    const TTL: Duration = Duration::from_secs(2);
    static CACHE: LazyLock<MountTableCache> = LazyLock::new(|| std::sync::Mutex::new(None));
    if let Ok(guard) = CACHE.lock()
        && let Some((read_at, table)) = guard.as_ref()
        && read_at.elapsed() < TTL
    {
        return table.clone();
    }
    let table = read_mount_table();
    if let Ok(mut guard) = CACHE.lock() {
        *guard = Some((Instant::now(), table.clone()));
    }
    table
}

#[cfg(target_os = "linux")]
fn read_mount_table() -> Vec<(String, String)> {
    match std::fs::read_to_string("/proc/self/mountinfo") {
        Ok(text) => parse_mountinfo(&text),
        Err(_) => Vec::new(),
    }
}

#[cfg(not(target_os = "linux"))]
fn read_mount_table() -> Vec<(String, String)> {
    // No portable mount table to consult: never claim a path is remote,
    // so behaviour there is exactly the pre-existing one.
    Vec::new()
}

/// Parse `/proc/self/mountinfo` text into `(mount point, fstype)`
/// pairs. A line looks like
/// `36 35 98:0 /mnt1 /mnt2 rw,noatime master:1 - ext3 /dev/root rw`,
/// i.e. field 5 is the mount point and the field right after the ` - `
/// separator is the filesystem type. Whitespace inside a field is
/// octal-escaped (`\040` for a space).
#[cfg(any(target_os = "linux", test))]
fn parse_mountinfo(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        let Some(sep) = fields.iter().position(|f| *f == "-") else {
            continue;
        };
        // The mount point is field 5 (index 4) and must precede the
        // separator; the fstype is the field right after it.
        if sep < 5 || sep + 1 >= fields.len() {
            continue;
        }
        out.push((unescape_mountinfo(fields[4]), fields[sep + 1].to_string()));
    }
    out
}

/// Decode the octal escapes `/proc/self/mountinfo` uses for whitespace
/// and backslashes in a field (e.g. `\040` for a space).
#[cfg(any(target_os = "linux", test))]
fn unescape_mountinfo(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = String::with_capacity(field.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && i + 3 < bytes.len()
            && bytes[i + 1..i + 4].iter().all(u8::is_ascii_digit)
            && let Ok(code) = u8::from_str_radix(&field[i + 1..i + 4], 8)
        {
            out.push(code as char);
            i += 4;
            continue;
        }
        let ch = field[i..].chars().next().unwrap_or('\\');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Read the current working
/// directory for storage, the way
/// the rest of smarthistory
/// expects it.
///
/// `env::current_dir()` returns
/// the kernel's view of the cwd,
/// which is the canonical path
/// (resolves symlinks, volume
/// mounts, etc.). On macOS this
/// is `/Volumes/HUGE/...` for
/// files on the user's external
/// volume, while the shell's
/// `$PWD` is `/Users/...` (the
/// synthetic path the user
/// types). We want the canonical
/// form because both insert and
/// query sides run the same
/// canonicalization; without it,
/// the directory stored in a row
/// from the `preexec` hook may
/// not match the directory the
/// user later filters on in DIR
/// mode.
///
/// If the canonicalize syscall
/// fails (rare: deleted dir,
/// offline volume) we fall back
/// to `env::current_dir()`'s raw
/// output — that's the value the
/// caller already had, and it's
/// still better than crashing.
pub fn current_directory_for_storage() -> String {
    let cwd = std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    canonicalize_directory(&cwd)
}

/// Quote a string for use as a
/// single argument to a shell
/// command. The result is a
/// `String` suitable for
/// splicing into a `tmux
/// send-keys` payload or any
/// other context that runs
/// the result through a shell
/// later.
///
/// The rules are POSIX-shell
/// compatible:
///
/// - Empty input becomes
///   `''` (otherwise the
///   argument would
///   disappear entirely).
/// - A string that is
///   already "shell-clean"
///   (alphanumeric, `_`,
///   `-`, `.`, `/`, `~`,
///   `:`, `,`, `=`, `+`,
///   `@`) is returned
///   verbatim — no
///   allocation, no
///   allocation, no
///   overhead in the
///   common case.
/// - Otherwise, wrap in
///   single quotes and
///   replace every
///   internal `'` with
///   `'\''` (the standard
///   "close-quote, escape,
///   reopen" pattern).
///
/// Used by the directory
/// `.command` chain in
/// `select_for_run` to wrap
/// the script body before
/// passing it to `tmux
/// send-keys` (which would
/// otherwise mis-interpret
/// spaces, semicolons, etc.
/// as keystrokes).
pub fn shell_quote(s: &str) -> String {
    if s.is_empty() {
        return "''".to_string();
    }
    if s.chars().all(|c| {
        c.is_ascii_alphanumeric()
            || matches!(c, '_' | '-' | '.' | '/' | '~' | ':' | ',' | '=' | '+' | '@')
    }) {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        if c == '\'' {
            // POSIX: close the
            // current quoted
            // string, emit an
            // escaped single
            // quote, reopen.
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// Recursively walk `root` and
/// return every directory
/// found underneath it
/// (excluding `root` itself).
///
/// The walk is depth-first,
/// post-order: a parent's
/// directories come before
/// the children's, so the
/// returned list is in a
/// stable, predictable order
/// that matches what the
/// user would type if they
/// ran `find <root> -type d
/// -mindepth 1`.
///
/// The walk skips:
///
/// - **Non-directory entries**
///   (regular files, symlinks
///   to files, etc.). We
///   only return directories.
/// - **Symlinks** that point
///   back to a parent (loops).
///   The walk tracks a
///   "seen canonical paths"
///   set so a symlink loop
///   can't spin forever.
///   Symlinks to *other*
///   directories are
///   followed (and
///   canonicalised) so a
///   symlinked project tree
///   shows up like a real
///   one. (This matches
///   `find -type d -L`.)
/// - **Permission errors.**
///   A directory the user
///   can't read is silently
///   skipped — the walk
///   continues into the
///   rest of the tree.
///   Better to under-report
///   than to crash the TUI
///   on startup.
///
/// The function never panics
/// or returns an `Err`: a
/// missing root returns an
/// empty `Vec`, matching the
/// "sessiondirs that don't
/// exist are silently
/// skipped" contract
/// (see `Config::session_dirs`).
pub fn walk_subdirectories(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    use std::collections::HashSet;
    use std::path::PathBuf;

    let mut out: Vec<PathBuf> = Vec::new();
    // `seen` tracks canonical
    // paths so a symlink loop
    // (e.g. `a -> b` and
    // `b -> a`) doesn't
    // recurse forever. The
    // set is intentionally
    // unbounded: a real
    // directory tree is
    // typically <10k entries,
    // which is well within
    // memory budget for a
    // single TUI startup.
    let mut seen: HashSet<String> = HashSet::new();
    walk_subdir_recurse(root, &mut out, &mut seen);
    out
}

fn walk_subdir_recurse(
    dir: &std::path::Path,
    out: &mut Vec<std::path::PathBuf>,
    seen: &mut std::collections::HashSet<String>,
) {
    // If we can't canonicalise
    // the directory (e.g.
    // permission denied,
    // symlink loop, missing
    // dir between two
    // `read_dir` calls), skip
    // it silently. The
    // walker's contract is
    // "best effort, never
    // panic".
    let canonical = match std::fs::canonicalize(dir) {
        Ok(c) => c,
        Err(_) => return,
    };
    let canonical_str = canonical.to_string_lossy().into_owned();
    if !seen.insert(canonical_str) {
        // Already visited (a
        // symlink brought us
        // back to an earlier
        // node). Skip the
        // recurse to avoid an
        // infinite loop.
        return;
    }
    // `read_dir` returns an
    // iterator that yields
    // entries in
    // implementation-defined
    // order. Sort by path for
    // stable output (matches
    // `find` on most
    // filesystems).
    let mut entries: Vec<std::path::PathBuf> = match std::fs::read_dir(dir) {
        Ok(rd) => rd.filter_map(|e| e.ok()).map(|e| e.path()).collect(),
        Err(_) => return,
    };
    entries.sort();
    for entry in entries {
        // Only follow real
        // directories. A
        // symlink that points
        // to a directory will
        // be canonicalised by
        // the recursive call's
        // own `canonicalize`,
        // so we don't need to
        // resolve it here.
        match std::fs::metadata(&entry) {
            Ok(md) if md.is_dir() => {
                // Skip hidden
                // directories by
                // default? No — the
                // user might have
                // legitimate
                // hidden
                // subdirectories
                // (e.g. `.claude`,
                // `.config`). We
                // include them.
                // The cost is a
                // slightly longer
                // list, which the
                // user can filter
                // with the `#`
                // query.
                out.push(entry.clone());
                walk_subdir_recurse(&entry, out, seen);
            }
            _ => {
                // Not a
                // directory (file,
                // symlink to file,
                // socket, etc.).
                // Skip.
            }
        }
    }
}

/// Find a `.command` file in
/// the ancestor chain
/// starting at `start`. The
/// first match wins. Returns
/// `Some(path)` if `start`
/// itself has a `.command`
/// (or any ancestor up to
/// the filesystem root).
/// Returns `None` if no
/// ancestor has a
/// `.command`.
///
/// "First match wins" means
/// the closest one in the
/// walk: if both
/// `/a/.command` and
/// `/a/b/.command` exist
/// and the user picks
/// `/a/b/c`, we return
/// `/a/b/.command`. This
/// is the standard
/// "project-overrides-
/// workspace" convention
/// used by similar tools
/// (e.g. the `.envrc` /
/// `.env.local` pattern).
///
/// Symlinks are not
/// resolved (the comparison
/// is on the *path* as
/// given). This is the
/// right behaviour: the
/// user types a real
/// directory path, and the
/// `.command` lookup should
/// follow the same path
/// the user sees, not the
/// canonicalised one.
pub fn find_command_file(start: &std::path::Path) -> Option<std::path::PathBuf> {
    // Start at the leaf
    // (the directory the user
    // picked) and walk up. If
    // even the leaf doesn't
    // have a `.command`, try
    // the parent, then the
    // grandparent, and so on.
    let mut current: Option<&std::path::Path> = Some(start);
    while let Some(dir) = current {
        let candidate = dir.join(".command");
        if candidate.is_file() {
            return Some(candidate);
        }
        // `parent()` returns
        // `None` for the root
        // (or for relative paths
        // with no parent
        // component). The
        // `unwrap_or` keeps the
        // walk bounded at the
        // filesystem root.
        current = dir.parent();
    }
    None
}

/// Best-effort ICMP reachability check for `target` (a hostname or IP),
/// used by the `*`-mode panes view's `# hosts` section to color each
/// configured host green (reachable) or red (unreachable). Shells out to
/// the system `ping` binary rather than opening a raw ICMP socket — a raw
/// socket needs root/`CAP_NET_RAW` on Linux and a codesigned entitlement
/// on macOS, neither of which this binary should require just to render a
/// status dot. A single packet with a short timeout keeps one stalled host
/// from blocking the background monitor loop for long.
pub fn ping_reachable(target: &str) -> bool {
    if target.trim().is_empty() {
        return false;
    }
    let mut cmd = std::process::Command::new("ping");
    if cfg!(target_os = "macos") {
        // BSD ping: `-t` is a total timeout in seconds (not a TTL).
        cmd.args(["-c", "1", "-t", "1"]);
    } else {
        // GNU ping: `-W` is the per-reply timeout in seconds.
        cmd.args(["-c", "1", "-W", "1"]);
    }
    cmd.arg(target);
    cmd.stdout(std::process::Stdio::null());
    cmd.stderr(std::process::Stdio::null());
    matches!(cmd.status(), Ok(status) if status.success())
}

/// Test helpers for the
/// `walk_subdirectories` /
/// `find_command_file` /
/// `shell_quote` regression
/// suite. The tests need a
/// sandboxed directory tree
/// they can build and
/// dispose of cleanly,
/// without polluting the
/// real filesystem. We use
/// a tempdir under
/// `std::env::temp_dir()`
/// with a per-test
/// counter + process-id
/// suffix to avoid
/// collisions when
/// `cargo test` runs in
/// parallel.
#[cfg(test)]
mod walker_tests;

#[cfg(test)]
mod tests;

/// This machine's hostname, or empty when it can't be read.
pub(crate) fn local_hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: `buf` is a valid, writable buffer of the length passed.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return String::new();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// Normalize a hostname to the label stored in `history.host`: the
/// first DNS label, lowercased. macOS reports `name` or `name.local`
/// depending on the network, so the full name isn't stable enough to
/// recognize this machine's own rows when they come back from a peer.
pub(crate) fn host_label(hostname: &str) -> String {
    hostname
        .trim()
        .split('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// [`host_label`] of this machine: of `$SMARTHISTORY_HOST` when set
/// (for machines whose hostname isn't stable or isn't unique),
/// otherwise of the system hostname.
pub(crate) fn local_host_label() -> String {
    match std::env::var("SMARTHISTORY_HOST") {
        Ok(name) if !name.trim().is_empty() => host_label(&name),
        _ => host_label(&local_hostname()),
    }
}
