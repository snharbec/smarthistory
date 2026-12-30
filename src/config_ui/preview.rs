//! Shows what the settings of the live list and of the theme look like.
//! The list follows `_smarthistory_list_paint` in `init.zsh`.

use super::App;
use crate::Config;
use crate::tui::theme::{ColorScheme, resolve_color, rgb_to_256, supports_truecolor};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

/// A color for this terminal.
pub(super) fn color(css: &str) -> Color {
    match resolve_color(css) {
        Color::Rgb(r, g, b) if !supports_truecolor() => Color::Indexed(rgb_to_256(r, g, b)),
        color => color,
    }
}

/// The resolved colors of a config.
pub(super) struct Palette(Vec<(&'static str, String)>);

impl Palette {
    pub(super) fn new(config: &Config, scheme: ColorScheme) -> Palette {
        Palette(config.resolved_palette(scheme))
    }
    pub(super) fn get(&self, name: &str) -> Color {
        self.0.iter().find(|(key, _)| *key == name).map_or(Color::Reset, |(_, css)| color(css))
    }
    fn panel(&self) -> Option<Color> {
        Config::panel_css(&self.0).map(|css| color(&css))
    }
    fn marker(&self) -> Option<Color> {
        Config::marker_css(&self.0, false).map(|css| color(&css))
    }
}

struct Sample {
    exit: &'static str,
    kind: &'static str,
    text: &'static str,
    about: &'static str,
    age: &'static str,
}

const TYPED: &str = "git ch";
const HISTORY: &[Sample] = &[
    Sample { exit: "0", kind: "", text: "git checkout main", about: "", age: "5m" },
    Sample { exit: "1", kind: "", text: "git chekout dev", about: "", age: "2h" },
    Sample { exit: "0", kind: "", text: "git cherry-pick 4c1f", about: "", age: "3d" },
];
const ARGUMENTS: &[Sample] = &[
    Sample { exit: "", kind: "command", text: "checkout, co", about: "Switch branches", age: "" },
    Sample { exit: "", kind: "command", text: "cherry-pick", about: "Apply existing commits", age: "" },
];

fn icon(set: &str, row: &Sample) -> &'static str {
    match (set, row.kind, row.exit) {
        ("ascii", "command", _) => ">",
        ("unicode", "command", _) => "›",
        ("nerd", "command", _) => "\u{f120}",
        ("ascii", _, "0") => "+",
        ("ascii", ..) => "x",
        ("unicode", _, "0") => "✓",
        ("unicode", ..) => "✗",
        ("nerd", _, "0") => "\u{f00c}",
        ("nerd", ..) => "\u{f00d}",
        _ => "",
    }
}

/// `text` with the typed part marked.
fn mark(text: &str, typed: &str, base: Style, accent: Color) -> Vec<Span<'static>> {
    match text.find(typed) {
        Some(at) => vec![
            Span::styled(text[..at].to_string(), base),
            Span::styled(typed.to_string(), base.fg(accent).add_modifier(Modifier::BOLD)),
            Span::styled(text[at + typed.len()..].to_string(), base),
        ],
        None => vec![Span::styled(text.to_string(), base)],
    }
}

fn width(spans: &[Span]) -> usize {
    spans.iter().map(|s| s.content.width()).sum()
}

/// The list after typing `git ch`, with the first row selected.
pub(super) fn list(app: &App, room: usize) -> Vec<Line<'static>> {
    let get = |key: &str| app.find(key).map(|s| app.value(s)).unwrap_or_default();
    let on = |key: &str| crate::util::parse_bool(&get(key), false);
    let palette = Palette::new(&app.colors(), app.scheme);
    let (accent, dim) = (palette.get("accent"), palette.get("dim"));
    let prompt = |rest: &'static str| {
        Line::from(vec![Span::raw("% "), Span::raw(TYPED), Span::styled(rest, Style::new().fg(dim))])
    };
    if !on("dropdown.enabled") {
        let note = "The live list is off. Up and Down still open a list with this look.";
        return vec![prompt(""), Line::styled(note, Style::new().add_modifier(Modifier::DIM))];
    }
    let mut rows: Vec<&Sample> = HISTORY.iter().collect();
    if on("complete.enabled") {
        let history = get("complete.history").parse::<usize>().unwrap_or(3).min(1);
        rows = HISTORY[..history].iter().chain(ARGUMENTS).collect();
    }
    let total = rows.len();
    rows.truncate(get("dropdown.limit").parse::<usize>().unwrap_or(total));
    let selected_text = match rows.first() {
        Some(row) if row.kind.is_empty() => &row.text[TYPED.len()..],
        _ => "eckout ",
    };
    let mut out = vec![prompt(selected_text)];
    let look = get("dropdown.look");
    let unicode = get("dropdown.boxchars") == "unicode";
    let hints = on("dropdown.hints") && look != "box";
    let icons = if look == "box" { "ascii".to_string() } else { get("dropdown.icons") };
    let panel = palette.panel().filter(|_| get("dropdown.panel") == "tint" && look != "box");
    let ground = panel.map_or(Style::new(), |color| Style::new().bg(color));
    let frame = ground.fg(accent);
    let band = Style::new().fg(palette.get("fg")).bg(palette.get("selection"));
    let [tl, tr, bl, br, rule, side] =
        if unicode { ["╭", "╮", "╰", "╯", "─", "│"] } else { ["+", "+", "+", "+", "-", "|"] };
    let mut keys: Vec<(&str, &str)> = match (hints, unicode) {
        (false, _) => Vec::new(),
        (_, true) => vec![("↑↓", "move"), ("⇥", "insert"), ("esc", "close")],
        (_, false) => vec![("Up/Down", "move"), ("Tab", "insert"), ("Esc", "close")],
    };
    if hints && rows.last().is_some_and(|row| !row.kind.is_empty()) {
        keys.insert(1, ("Ctrl-F", "filter"));
    }
    // What Enter does is on the selected row. The first one never needs more.
    let marker = match (hints, unicode) {
        (false, _) => "",
        (_, true) => " ↵ run ",
        (_, false) => " Enter run ",
    };
    let blank = || Line::styled(" ".repeat(room), ground);
    let hint_spans = |base: Style| {
        let mut spans = Vec::new();
        for (i, (key, action)) in keys.iter().enumerate() {
            let gap = if i > 0 { "   " } else { "" };
            spans.push(Span::styled(gap, base));
            spans.push(Span::styled(key.to_string(), base.fg(palette.get("fg")).add_modifier(Modifier::BOLD)));
            spans.push(Span::styled(format!(" {action}"), base));
        }
        spans
    };
    // A frame line around what is in it.
    let edge = |left: &str, right: &str, inside: Vec<Span<'static>>, end: Vec<Span<'static>>| {
        let used = width(&inside) + width(&end) + 4;
        let mut spans = vec![Span::styled(format!("{left}{rule}"), frame)];
        spans.extend(inside);
        spans.push(Span::styled(rule.repeat(room.saturating_sub(used)), frame));
        spans.extend(end);
        spans.push(Span::styled(format!("{rule}{right}"), frame));
        Line::from(spans)
    };
    let framed = look != "plain";
    let count = format!("1/{total}");
    if framed {
        let (title, end) = if look == "card" {
            let title = if on("complete.enabled") { " git " } else { " History (sess) " };
            let style = ground.fg(palette.get("fg")).add_modifier(Modifier::BOLD);
            (vec![Span::styled(title, style)], vec![Span::styled(format!(" {count} "), ground.fg(dim))])
        } else {
            (Vec::new(), Vec::new())
        };
        out.push(edge(tl, tr, title, end));
    } else {
        out.push(blank());
    }
    let names = rows.iter().filter(|r| !r.kind.is_empty()).map(|r| r.text.width()).max().unwrap_or(0);
    for (i, row) in rows.iter().enumerate() {
        let base = if i == 0 { band } else { ground };
        let quiet = if i == 0 { base } else { base.fg(dim) };
        let mut spans = Vec::new();
        if look == "box" {
            spans.push(Span::styled(if i == 0 { " > " } else { "   " }, base));
        } else {
            spans.push(Span::styled("    ", base));
        }
        let symbol = icon(&icons, row);
        let tone = match (row.kind, row.exit) {
            ("", "0") => palette.get("success"),
            ("", _) => palette.get("error"),
            _ => accent,
        };
        let gap = if look == "box" { " " } else { "  " };
        if symbol.is_empty() {
            spans.push(Span::styled(" ", base));
        } else {
            spans.push(Span::styled(symbol, base.fg(tone)));
            spans.push(Span::styled(gap, base));
        }
        let text = if i == 0 { base.add_modifier(Modifier::BOLD) } else { base };
        spans.extend(mark(row.text, if row.kind.is_empty() { TYPED } else { "ch" }, text, accent));
        if !row.about.is_empty() {
            spans.push(Span::styled(" ".repeat(names - row.text.width() + 3), base));
            spans.push(Span::styled(row.about, quiet));
        }
        let inner = room.saturating_sub(if framed { 2 } else { 0 });
        let marker = if i == 0 { marker } else { "" };
        let gap = if marker.is_empty() { "" } else { " " };
        let pad = inner.saturating_sub(width(&spans) + row.age.width() + gap.len() + marker.width() + 1);
        spans.push(Span::styled(" ".repeat(pad), base));
        spans.push(Span::styled(format!("{}{gap}", row.age), quiet));
        spans.push(Span::styled(marker, base.bg(palette.marker().unwrap_or(palette.get("selection"))).bold()));
        spans.push(Span::styled(" ", base));
        if framed {
            spans.insert(0, Span::styled(side, frame));
            spans.push(Span::styled(side, frame));
        }
        out.push(Line::from(spans));
    }
    if framed {
        let mut inside = Vec::new();
        if hints {
            inside.push(Span::styled(" ", frame));
            inside.extend(hint_spans(frame));
            inside.push(Span::styled(" ", frame));
        }
        out.push(edge(bl, br, inside, Vec::new()));
    } else if hints {
        out.push(blank());
        let base = ground.fg(dim);
        let mut spans = vec![Span::styled("    ", base)];
        spans.extend(hint_spans(base));
        let pad = room.saturating_sub(width(&spans) + count.width() + 1);
        spans.push(Span::styled(format!("{}{count} ", " ".repeat(pad)), base));
        out.push(Line::from(spans));
    }
    if !framed && panel.is_some() {
        out.push(blank());
    }
    out
}

/// A few rows of the TUI in a theme. `slug` replaces the one that is set.
pub(super) fn theme(app: &App, scheme: ColorScheme, slug: Option<&str>, room: usize) -> Vec<Line<'static>> {
    let mut config = app.colors();
    if let Some(slug) = slug {
        let key = if scheme == ColorScheme::Light { "light" } else { "dark" };
        // With none here, the other one would count. Show no theme at all.
        let other = if slug.is_empty() { "theme.light=\ntheme.dark=\n" } else { "" };
        config.parse(&format!("{other}theme.{key}={slug}"));
    }
    let palette = Palette::new(&config, scheme);
    let bold = Modifier::BOLD;
    let base = Style::new().fg(palette.get("fg")).bg(palette.get("listbg"));
    let input = Style::new().fg(palette.get("fg")).bg(palette.get("inputbg"));
    let band = base.bg(palette.get("selection"));
    let bar = Style::new().fg(palette.get("dim")).bg(palette.get("statusbg"));
    let fg = |base: Style, name: &str| base.fg(palette.get(name));
    let badge = Style::new().fg(palette.get("badgefg")).add_modifier(bold);
    let row = |left: &'static str, base: Style, exit: &'static str, tone: &str, text: &'static str, age: &'static str| {
        let mut spans =
            vec![Span::styled(left, fg(base, "highlight")), Span::styled(exit, fg(base, tone)), Span::styled(" ", base)];
        spans.extend(mark(text, "git", base, palette.get("accent")));
        (spans, base, age)
    };
    let fill = |(mut spans, base, end): (Vec<Span<'static>>, Style, &'static str)| {
        let pad = room.saturating_sub(width(&spans) + end.width() + 1);
        spans.push(Span::styled(" ".repeat(pad), base));
        spans.push(Span::styled(format!("{end} "), base.fg(palette.get("dim"))));
        Line::from(spans)
    };
    let search = vec![
        Span::styled(" SESS ", badge.bg(palette.get("accent"))),
        Span::styled(" git", input.add_modifier(bold)),
    ];
    let words = [("accent", "accent"), ("success", "success"), ("warning", "warning"), ("error", "error"), ("info", "info")];
    let status = words.iter().flat_map(|(name, slot)| [Span::styled(format!(" {name}"), fg(bar, slot))]).collect();
    vec![
        fill((search, input, "3/214")),
        fill(row("▌", band, "+", "success", " git checkout main", "5m")),
        fill(row(" ", base, "x", "error", " git chekout dev", "2h")),
        fill(row(" ", base, "+", "success", " git push", "3d")),
        fill((status, bar, "")),
    ]
}
