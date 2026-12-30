//! Draws the zsh dropdown for real: evaluates `smarthistory init zsh` in
//! a `zsh -f` with its own `HOME`, calls the paint function on a fixed set
//! of candidates and checks the text and highlights it hands to zle.
//! Skipped where zsh isn't installed.
#![cfg(unix)]

use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

struct Drawn {
    /// The list, without the first line (the text after the cursor).
    lines: Vec<String>,
    /// Display width of each line, as zsh counts it.
    widths: Vec<usize>,
    ghost: String,
    /// `region_highlight` as (highlighted text, spec).
    spans: Vec<(String, String)>,
}

struct Paint<'a> {
    config: &'a str,
    size: (usize, usize),
    kind: &'a str,
    selected: Option<usize>,
    /// (command, age, exit status)
    rows: &'a [(&'a str, &'a str, &'a str)],
}

const ROWS: &[(&str, &str, &str)] = &[
    ("git status", "5m", "0"),
    ("git commit -m \"日本語のメッセージ\"", "12h", "0"),
    ("echo a\\nprintf git", "3d", ""),
    ("git log --oneline --graph --decorate --all --since=yesterday -- src/very/long", "4d", "0"),
    ("gti stash", "10d", "127"),
];

fn paint(name: &str, p: &Paint) -> Option<Drawn> {
    paint_with(name, p, "")
}

/// Run `script` in a `zsh -f` after the init snippet, with its own `HOME`.
fn zsh(name: &str, config: &str, script: &str) -> Option<Output> {
    if Command::new("zsh").arg("--version").output().is_err() {
        eprintln!("zsh not found, skipping");
        return None;
    }
    let home = PathBuf::from("/tmp").join(format!("sh-zsh-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".config/smarthistory")).unwrap();
    std::fs::write(
        home.join(".config/smarthistory/config"),
        format!("shellserver.enabled=off\ndropdown.enabled=on\ntheme.dark=luna\n{config}"),
    )
    .unwrap();
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_smarthistory"));
    let path = format!("{}:{}", bin.parent().unwrap().display(), std::env::var("PATH").unwrap_or_default());
    let out = Command::new("zsh")
        .args(["-f", "-c", &format!("eval \"$(smarthistory init zsh)\"\n{script}")])
        .env("HOME", &home)
        .env("PATH", path)
        .env("COLORTERM", "truecolor")
        .env("LC_ALL", "C.UTF-8")
        .env_remove("TMUX")
        .env_remove("HERDR_PANE_ID")
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&home);
    Some(out)
}

/// `extra` is run right before painting.
fn paint_with(name: &str, p: &Paint, extra: &str) -> Option<Drawn> {
    let list = |f: fn(&(&str, &str, &str)) -> String| {
        p.rows.iter().map(|r| format!("'{}'", f(r).replace('\'', "'\\''"))).collect::<Vec<_>>().join(" ")
    };
    let script = format!(
        r#"COLUMNS={} LINES={} BUFFER=git LBUFFER=git
        _smarthistory_dropdown_candidates=({}) _smarthistory_dropdown_meta=({}) _smarthistory_dropdown_exit=({})
        _smarthistory_dropdown_active_kind={} _smarthistory_dropdown_chosen={} _smarthistory_dropdown_selected={}
        {extra}
        _smarthistory_dropdown_paint
        for l in "${{(@f)POSTDISPLAY}}"; do print -r -- "L${{(m)#l}} $l"; done
        all=$BUFFER$POSTDISPLAY
        for h in "${{region_highlight[@]}}"; do
            f=(${{=h}}); t=${{all[f[1]+1,f[2]]}}; print -r -- "H$f[3] ${{t//$'\n'/}}"
        done"#,
        p.size.0,
        p.size.1,
        list(|r| r.0.to_string()),
        list(|r| r.1.to_string()),
        list(|r| r.2.to_string()),
        p.kind,
        u8::from(p.selected.is_some()),
        p.selected.unwrap_or(0),
    );
    let out = zsh(name, p.config, &script)?;
    let text = String::from_utf8(out.stdout).unwrap();
    let mut lines = Vec::new();
    let mut widths = Vec::new();
    let mut spans = Vec::new();
    for line in text.lines() {
        if let Some((width, rest)) = line.strip_prefix('L').and_then(|l| l.split_once(' ')) {
            widths.push(width.parse().unwrap());
            lines.push(rest.to_string());
        } else if let Some((spec, rest)) = line.strip_prefix('H').and_then(|l| l.split_once(' ')) {
            spans.push((rest.to_string(), spec.to_string()));
        }
    }
    assert!(!lines.is_empty(), "nothing drawn: {}", String::from_utf8_lossy(&out.stderr));
    widths.remove(0);
    Some(Drawn { ghost: lines.remove(0), lines, widths, spans })
}

fn has_span(d: &Drawn, text: &str, spec: &str) -> bool {
    d.spans.iter().any(|(t, s)| t == text && s == spec)
}

#[test]
fn every_look_fills_the_same_width() {
    // The box counts characters, not columns, so no wide ones for it.
    let narrow: Vec<_> = ROWS.iter().filter(|r| r.0.is_ascii()).copied().collect();
    for (look, rows, extra) in [("box", &narrow[..], 2), ("plain", ROWS, 1), ("card", ROWS, 2)] {
        for columns in [24, 64, 200] {
            let config = format!("dropdown.look={look}\ndropdown.icons=unicode\ndropdown.boxchars=unicode\n");
            let Some(d) = paint(
                &format!("width-{look}-{columns}"),
                &Paint { config: &config, size: (columns, 24), kind: "search", selected: None, rows },
            ) else {
                return;
            };
            assert_eq!(d.lines.len(), rows.len() + extra, "{look}: {:#?}", d.lines);
            let skip = usize::from(look == "plain");
            assert!(d.widths.iter().skip(skip).all(|w| *w == columns - 1), "{look} {columns}: {:?}\n{:#?}", d.widths, d.lines);
        }
    }
}

#[test]
fn plain_rows_have_icon_text_and_age() {
    let Some(d) = paint(
        "plain",
        &Paint { config: "dropdown.look=plain\n", size: (40, 24), kind: "search", selected: None, rows: ROWS },
    ) else {
        return;
    };
    assert_eq!(d.lines[0], "", "space above the list");
    assert_eq!(d.lines[1], "    +  git status                   5m ");
    // A line break is shown as `; `, a long command is cut.
    assert!(d.lines[3].starts_with("       echo a; printf git  "), "{}", d.lines[3]);
    assert!(d.lines[4].contains("~   4d "), "{}", d.lines[4]);
    assert!(d.lines[5].starts_with("    x  gti stash"));
    // Bold on the match only, wherever it is in the row.
    assert_eq!(d.spans.iter().filter(|(t, s)| t == "git" && s.ends_with("bold")).count(), 4);
}

#[test]
fn selected_row_is_a_band_with_ghost_text() {
    let Some(d) = paint(
        "band",
        &Paint {
            config: "dropdown.look=plain\ndropdown.panel=tint\ndropdown.hints=on\n",
            size: (60, 24),
            kind: "search",
            selected: Some(0),
            rows: ROWS,
        },
    ) else {
        return;
    };
    assert_eq!(d.ghost, " status");
    let band = &d.spans.iter().find(|(t, _)| *t == d.lines[1]).expect("a span over the whole row").1;
    assert!(band.contains("bg=") && band.contains("fg="), "{band}");
    let other = &d.spans.iter().find(|(t, _)| *t == d.lines[2]).expect("the panel behind the row").1;
    assert!(other.starts_with("bg=#") && !band.contains(other.as_str()), "{other}");
    // Every color on the panel brings the panel's background along.
    let icon = d.spans.iter().find(|(t, _)| t == "x").unwrap();
    assert!(icon.1.ends_with(other.as_str()), "{icon:?}");
    // Space above, before the footer, and at the end of a panel.
    let blank: Vec<bool> = d.lines.iter().map(|l| l.trim().is_empty()).collect();
    assert_eq!(blank, [true, false, false, false, false, false, true, false, true]);
    assert!(d.widths.iter().all(|w| *w == 59), "the panel has no gaps: {:?}", d.widths);
    // The row says what Enter does, the footer then doesn't.
    assert!(d.lines[1].ends_with(" 5m  Enter run  "), "{:?}", d.lines[1]);
    let marker = &d.spans.iter().find(|(t, _)| t == " Enter run ").expect("a marker").1;
    assert!(marker.contains("bg=#") && marker.ends_with(",bold") && !marker.contains(band.split(',').next().unwrap()), "{marker}");
    let footer = &d.lines[7];
    assert!(footer.starts_with("    Up/Down move   Tab insert   Esc close"), "{footer}");
    assert!(footer.ends_with(" 1/5 "), "{footer}");
}

#[test]
fn long_list_scrolls_to_the_selection() {
    let Some(d) = paint(
        "scroll",
        &Paint {
            config: "dropdown.look=card\ndropdown.icons=none\n",
            size: (50, 9),
            kind: "search",
            selected: Some(4),
            rows: ROWS,
        },
    ) else {
        return;
    };
    assert_eq!(d.lines.len(), 5, "{:#?}", d.lines);
    assert!(d.lines[0].starts_with("+- History (sess) -") && d.lines[0].ends_with(" 5/5 -+"), "{}", d.lines[0]);
    assert!(d.lines[1].starts_with("|     echo a; printf git"), "{}", d.lines[1]);
    assert!(d.lines[3].starts_with("|     gti stash"), "{}", d.lines[3]);
}

#[test]
fn suggestions_show_name_and_description() {
    // Set in the script before painting, next to the two history rows.
    let args = r#"
        _smarthistory_dropdown_candidates+=('git checkout ' 'git clean')
        _smarthistory_dropdown_kinds=('' '' command command)
        _smarthistory_dropdown_flags=('' '' + '!')
        _smarthistory_dropdown_labels=('' '' 'checkout, co' clean)
        _smarthistory_dropdown_abouts=('' '' 'Switch branches' 'Remove untracked files from the working tree')
        _smarthistory_dropdown_typed=c"#;
    for look in ["box", "plain", "card"] {
        let config = format!("dropdown.look={look}\n");
        let Some(d) = paint_with(
            &format!("args-{look}"),
            &Paint { config: &config, size: (56, 24), kind: "search", selected: None, rows: &ROWS[..1] },
            args.replace("('' '' ", "('' ").as_str(),
        ) else {
            return;
        };
        assert!(d.widths.iter().skip(usize::from(look == "plain")).all(|w| *w == 55), "{look}: {:?}\n{:#?}", d.widths, d.lines);
        if look == "plain" {
            assert_eq!(d.lines[2], "    >  checkout, co   Switch branches                  ");
            assert!(d.lines[3].starts_with("    >  clean          Remove untracked files from"), "{}", d.lines[3]);
            assert!(d.lines[3].ends_with("~     "), "{:?}", d.lines[3]);
            assert!(has_span(&d, "clean", "fg=#e08585"), "dangerous: {:#?}", d.spans);
        }
    }
}

#[test]
fn predictions_have_their_own_title_and_color() {
    let config = "dropdown.look=card\ndropdown.boxchars=unicode\ntuicolor.warning=magenta\n";
    let Some(d) = paint(
        "predict",
        &Paint { config, size: (50, 24), kind: "predict", selected: None, rows: &[("make", "", ""), ("ls", "", "")] },
    ) else {
        return;
    };
    assert!(d.lines[0].starts_with("╭─ Next ─") && d.lines[0].ends_with(" 2 ─╮"), "{}", d.lines[0]);
    assert!(has_span(&d, &d.lines[0], "fg=5"), "{:#?}", d.spans);
}

#[test]
fn marker_says_what_enter_does() {
    let args = r#"
        _smarthistory_dropdown_candidates+=('git checkout ' 'git clean')
        _smarthistory_dropdown_kinds=('' command command) _smarthistory_dropdown_flags=('' + '!')
        _smarthistory_dropdown_labels=('' 'checkout, co' clean)
        _smarthistory_dropdown_abouts=('' 'Switch branches' 'Remove untracked files from the working tree')"#;
    let draw = |name: &str, look: &str, width: usize, selected: usize, rows: &[(&str, &str, &str)]| {
        let config = format!("dropdown.look={look}\ndropdown.boxchars=unicode\ndropdown.hints=on\n");
        let p = Paint { config: &config, size: (width, 24), kind: "search", selected: Some(selected), rows };
        paint_with(name, &p, if rows.len() == 1 { args } else { "" })
    };
    let Some(d) = draw("marker-value", "card", 70, 1, &ROWS[..1]) else { return };
    assert!(d.lines[2].ends_with(" ↵ insert  │"), "needs a value: {}", d.lines[2]);
    assert!(d.lines[2].contains("checkout, co   Switch branches  "), "{}", d.lines[2]);
    let usual = d.spans.iter().find(|(t, _)| t == " ↵ insert ").unwrap().1.clone();
    assert!(d.lines.last().unwrap().starts_with("╰─ ↑↓ move   esc close   Alt-R filter ─"), "{:?}", d.lines.last());

    let d = draw("marker-danger", "card", 70, 2, &ROWS[..1]).unwrap();
    assert!(d.lines[3].contains("…") && d.lines[3].ends_with(" ↵ insert  │"), "{}", d.lines[3]);
    assert_ne!(d.spans.iter().find(|(t, _)| t == " ↵ insert ").unwrap().1, usual, "in another color");
    assert!(d.widths.iter().all(|w| *w == 69), "{:?}", d.widths);

    // A long command keeps its space, and the footer says it instead.
    let d = draw("marker-long", "plain", 70, 3, ROWS).unwrap();
    assert!(d.lines[4].ends_with("…   4d "), "{:?}", d.lines[4]);
    assert!(d.lines.last().unwrap().contains("↵ run"), "{:?}", d.lines.last());
}

#[test]
fn low_windows_have_no_space_to_spare() {
    let config = "dropdown.look=plain\ndropdown.hints=on\n";
    let p = |lines| Paint { config, size: (60, lines), kind: "search", selected: None, rows: ROWS };
    let Some(d) = paint("low", &p(9)) else { return };
    assert_eq!(d.lines.len(), 5, "four rows and the footer: {:#?}", d.lines);
    let d = paint("low-enough", &p(10)).unwrap();
    assert_eq!(d.lines.len(), 6, "three rows, the footer and space: {:#?}", d.lines);
}

#[test]
fn card_title_is_the_whole_command() {
    let config = "dropdown.look=card\n";
    for (line, title) in [("git ", "+- git -"), ("git ch", "+- git -"), ("kubectl get ", "+- kubectl -")] {
        let extra = format!("BUFFER='{line}' LBUFFER='{line}' _smarthistory_dropdown_kinds=(command)");
        let p = Paint { config, size: (50, 24), kind: "search", selected: None, rows: &[("git checkout", "", "")] };
        let Some(d) = paint_with("title", &p, &extra) else { return };
        assert!(d.lines[0].starts_with(title), "{line:?}: {}", d.lines[0]);
    }
}

/// A shell server that sends `reply` to every request, or never answers.
/// Returns the zsh code that connects to it.
fn fake_server(name: &str, reply: Option<&'static str>) -> (PathBuf, String) {
    let socket = PathBuf::from("/tmp").join(format!("sh-fake-{}-{name}", std::process::id()));
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).unwrap();
    std::thread::spawn(move || {
        let mut open = Vec::new();
        for mut stream in listener.incoming().flatten() {
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\0\0") && stream.read_exact(&mut byte).is_ok() {
                request.push(byte[0]);
            }
            match reply {
                Some(reply) => drop(stream.write_all(reply.as_bytes())),
                None => open.push(stream),
            }
        }
    });
    let connect = format!(
        "zmodload zsh/net/socket zsh/system; zmodload -F zsh/datetime p:EPOCHSECONDS
        _smarthistory_server_socket={} _smarthistory_server_ok=1\n",
        socket.display()
    );
    (socket, connect)
}

#[test]
fn captures_keep_their_warnings_to_themselves() {
    let (socket, connect) = fake_server("warns", Some("SH1 0 0 7\nWARNING"));
    // Two commands: what the first one's record says comes with the second.
    let run = |name: &str, setup: &str| {
        let script = format!(
            "{connect}{setup}
            mkdir -p ~/.cache/tmux-history; : > ~/.cache/tmux-history/output-%1.log
            for c in one two; do _smarthistory_preexec $c; _smarthistory_precmd; done"
        );
        zsh(name, "", &script).map(|out| String::from_utf8(out.stderr).unwrap())
    };
    let Some(plain) = run("warn-add", "") else { return };
    assert_eq!(plain.trim(), "WARNING", "`add` has something to say");
    assert_eq!(run("warn-tmux", "TMUX=x TMUX_PANE=%1").unwrap(), "");
    assert_eq!(run("warn-herdr", "HERDR_PANE_ID=1").unwrap(), "");
    let _ = std::fs::remove_file(socket);
}

#[test]
fn ghost_text_doesnt_wait_for_a_server_that_hangs() {
    let (socket, connect) = fake_server("hangs", None);
    let script = format!(
        "{connect}for BUFFER in g gi git; do CURSOR=$#BUFFER; _smarthistory_autosuggest_render; done; print done"
    );
    let started = Instant::now();
    let Some(out) = zsh("hangs", "autosuggest.enabled=on\ndropdown.enabled=off\n", &script) else { return };
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "done", "{}", String::from_utf8_lossy(&out.stderr));
    let took = started.elapsed();
    // It did ask, and gave up once for all three keys.
    assert!(took > Duration::from_millis(900) && took < Duration::from_secs(5), "{took:?}");
    let _ = std::fs::remove_file(socket);
}

#[test]
fn ctrl_n_and_ctrl_p_move_in_the_tab_menu() {
    let show = "bindkey -M menuselect '^N'; bindkey -M menuselect '^P'";
    let Some(out) = zsh("menuselect", "", show) else { return };
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "\"^N\" down-line-or-history\n\"^P\" up-line-or-history"
    );
    // The user's own bindings stay, also when the snippet is read again.
    let own = format!(
        "bindkey -M menuselect '^N' forward-char; eval \"$(smarthistory init zsh)\"\n{show}"
    );
    let out = zsh("menuselect-own", "", &own).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "\"^N\" forward-char\n\"^P\" up-line-or-history"
    );
}

/// The rows and the drawn list for a filter, with a fixed set of arguments.
fn filtered(name: &str, look: &str, filter: &str) -> Option<String> {
    let script = format!(
        r#"_smarthistory_complete_fetch() {{
            _smarthistory_dropdown_candidates=('git commit --fixup ' 'git commit --amend' 'git commit --author ')
            _smarthistory_dropdown_kinds=(option option option) _smarthistory_dropdown_flags=(+ . +)
            _smarthistory_dropdown_labels=(--fixup --amend --author)
            _smarthistory_dropdown_abouts=('Fix up or amend a commit' 'Replace the last commit' 'Set who wrote it')
        }}
        COLUMNS=70 LINES=24 BUFFER='git commit ' LBUFFER='git commit '
        _smarthistory_filtering=1 _smarthistory_filter='{filter}'
        _smarthistory_filter_render
        print -r -- "${{(j:|:)_smarthistory_dropdown_candidates}}"
        print -r -- "$_smarthistory_dropdown_chosen"
        print -r -- "$POSTDISPLAY""#
    );
    let out = zsh(name, &format!("dropdown.look={look}\n"), &script)?;
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    Some(String::from_utf8(out.stdout).unwrap())
}

#[test]
fn filter_finds_names_first_and_then_descriptions() {
    for look in ["box", "plain", "card"] {
        let Some(out) = filtered(&format!("filter-{look}"), look, "AMEND") else { return };
        let lines: Vec<_> = out.lines().collect();
        assert_eq!(lines[0], "git commit --amend|git commit --fixup ", "{look}");
        assert_eq!(lines[1], "1", "the first match is selected");
        assert_eq!(lines[2], "--amend", "the ghost text: {out}");
        assert_eq!(lines[3], "   filter: AMEND ", "{look}");
        assert!(!out.contains("--author"), "{out}");
    }
}

#[test]
fn filter_without_text_or_matches() {
    let Some(out) = filtered("filter-empty", "plain", "") else { return };
    let lines: Vec<_> = out.lines().collect();
    assert_eq!(lines[0].split('|').count(), 3);
    assert_eq!(lines[1], "0");
    // Taken literally, not as a pattern.
    for look in ["box", "plain"] {
        let out = filtered(&format!("filter-none-{look}"), look, "a*d").unwrap();
        assert_eq!(out, "\n0\n\n   filter: a*d   no match\n", "{look}");
    }
}

#[test]
fn filter_keys_are_in_the_footer() {
    let look = "plain\ndropdown.hints=on";
    for (filter, keys) in [
        ("amend", "Up/Down move   Ctrl-U clear   Esc back   Ctrl-R search"),
        ("", "Up/Down select   Esc back   Ctrl-R search"),
        ("zzz", "Ctrl-U clear   Esc back   Ctrl-R search"),
    ] {
        let Some(out) = filtered(&format!("filter-footer-{filter}"), look, filter) else { return };
        assert!(out.lines().last().unwrap().starts_with(&format!("    {keys}")), "{filter:?}: {out}");
    }
}

#[test]
fn ctrl_r_still_opens_the_tui_search() {
    let config = "complete.enabled=on\n";
    let show = "bindkey '^R'; bindkey '^[r'; bindkey -M _smarthistory_filter '^R'";
    let Some(out) = zsh("filter-keys", config, show) else { return };
    let out = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        out.lines().collect::<Vec<_>>(),
        [
            "\"^R\" _smarthistory_select",
            "\"^[r\" _smarthistory_filter_start",
            "\"^R\" _smarthistory_filter_select"
        ]
    );
}
