//! Draws the settings: a title, one row per setting with its value and what
//! it does, a preview where there is one, and the keys that work.

use super::options::{Kind, Preview, Setting};
use super::preview::{self, Palette, color};
use super::{App, Item, Place, Row, Target, Tone, short};
use crate::tui::theme::{ColorScheme, SelectedTheme};
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// The characters of the screen itself.
struct Signs {
    logo: &'static str,
    crumb: &'static str,
    here: &'static str,
    left: &'static str,
    right: &'static str,
    more: &'static str,
    rule: &'static str,
    move_: &'static str,
    change: &'static str,
    enter: &'static str,
}

const UNICODE: Signs = Signs {
    logo: "❯≡",
    crumb: "›",
    here: "›",
    left: "‹",
    right: "›",
    more: "…",
    rule: "─",
    move_: "↑↓",
    change: "←→",
    enter: "↵",
};
const ASCII: Signs = Signs {
    logo: ">=",
    crumb: ">",
    here: ">",
    left: "<",
    right: ">",
    more: "~",
    rule: "-",
    move_: "Up/Down",
    change: "Left/Right",
    enter: "Enter",
};

const DIM: Style = Style::new().add_modifier(Modifier::DIM);
const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);

/// The first `room` columns of a text.
fn cut(text: &str, room: usize, more: &str) -> String {
    if text.width() <= room {
        return text.to_string();
    }
    let mut out = String::new();
    let mut used = more.width();
    for c in text.chars() {
        used += c.width().unwrap_or(0);
        if used > room {
            break;
        }
        out.push(c);
    }
    if room >= more.width() { out + more } else { String::new() }
}

fn pad(text: &str, room: usize) -> String {
    format!("{text}{}", " ".repeat(room.saturating_sub(text.width())))
}

/// How a value is shown.
pub(super) fn shown(app: &App, setting: &Setting) -> String {
    let count = |n: usize, one: &str| match n {
        0 => "None".to_string(),
        1 => format!("1 {one}"),
        n if one.ends_with('s') => format!("{n} {one}es"),
        n if one.ends_with("ch") => format!("{n} {one}es"),
        n => format!("{n} {one}s"),
    };
    let value = app.value(setting);
    match setting.kind {
        Kind::Group(group) => return count(app.names(group).len(), group.one),
        Kind::Lines => {
            return match app.lines(setting).as_slice() {
                [one] => one.clone(),
                all => count(all.len(), "path"),
            };
        }
        _ if value.is_empty() => return if setting.quoted && setting.kind == Kind::Text { "None" } else { "Not set" }.into(),
        _ => {}
    }
    match setting.kind {
        Kind::Switch => super::capital(if crate::util::parse_bool(&value, setting.default == "on") { "on" } else { "off" }),
        Kind::Choice(_) => super::capital(&value.to_lowercase()),
        Kind::Number { word: Some(word), .. } if value.eq_ignore_ascii_case(word) => super::capital(&word.to_lowercase()),
        Kind::Theme => match SelectedTheme::from_slug(&value) {
            SelectedTheme::None => value,
            theme => theme.display_name().to_string(),
        },
        Kind::Secret => "*".repeat(8),
        Kind::Color => value.replacen("0x", "#", 1),
        Kind::Keys(_) if value == "none" => "None".into(),
        _ if value == " " => "Space".into(),
        _ => value,
    }
}

fn summary(app: &App, page: &super::Page, dot: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (i, key) in page.summary.iter().enumerate() {
        if let Some(start) = key.strip_suffix('*') {
            let changed = page
                .settings
                .iter()
                .filter(|s| s.key.starts_with(start) && app.saved(s).is_some_and(|value| value != s.default))
                .count();
            match changed {
                0 if page.summary.len() == 1 => parts.push("Defaults".into()),
                0 => {}
                n if start == "tuicolor." => parts.push(format!("{n} own colors")),
                n => parts.push(format!("{n} changed")),
            }
            continue;
        }
        let Some(setting) = page.settings.iter().find(|s| s.key == *key) else { continue };
        let text = shown(app, setting);
        match setting.kind {
            Kind::Switch if i == 0 && page.settings[0].key == *key && page.preview == Preview::List => parts.push(text),
            Kind::Switch if text == "On" => parts.push(setting.label.clone()),
            Kind::Switch => {}
            _ if text == "None" || text == "Not set" => {}
            Kind::Number { .. } => parts.push(format!("{text} {}", setting.label.to_lowercase())),
            _ => parts.push(text),
        }
    }
    parts.dedup();
    if parts.is_empty() { "Nothing set".into() } else { parts.join(&format!(" {dot} ")) }
}

/// What a row does, next to its value.
fn about(app: &App, setting: &Setting) -> (String, Style) {
    if let Some(name) = setting.env.filter(|name| std::env::var_os(name).is_some()) {
        return (format!("${name} is set and wins"), Style::new().fg(Color::Yellow));
    }
    let value = app.value(setting);
    if matches!(setting.kind, Kind::Keys(_) | Kind::Char)
        && app.saved(setting).is_some()
        && let Some(doubt) = app.doubt(setting)
    {
        return (doubt, Style::new().fg(Color::Yellow));
    }
    let text = match setting.kind {
        Kind::Keys(_) if value != setting.default => format!("Default {}", setting.default),
        Kind::Theme if value.is_empty() => {
            let other = if setting.key == "theme.dark" { "theme.light" } else { "theme.dark" };
            match app.find(other).and_then(|other| app.saved(other)) {
                Some(_) => format!("{}, uses the other one", setting.about),
                None => format!("{}, plain colors without one", setting.about),
            }
        }
        _ => setting.about_value(&value).to_string(),
    };
    (text, DIM)
}

pub(super) fn draw(app: &mut App, frame: &mut Frame) {
    let area = frame.area();
    let width = area.width as usize;
    let palette = Palette::new(&app.colors(), app.scheme);
    let accent = palette.get("accent");
    let ascii = app.find("tui.glyphs").is_some_and(|s| app.value(s) == "ascii");
    let signs = if ascii { &ASCII } else { &UNICODE };
    let rows = app.rows();
    let selected = app.view().selected;

    // --- title ---
    let mut crumbs = vec!["Settings".to_string()];
    for view in &app.views[1..] {
        crumbs.push(match &view.place {
            Place::Home => continue,
            Place::Page(i) => app.pages[*i].title.to_string(),
            Place::Group(group) => {
                let all = app.pages.iter().flat_map(|page| &page.settings);
                let label = all.clone().find(|s| s.key == group.prefix && matches!(s.kind, Kind::Group(_)));
                label.map_or(group.one.to_string(), |s| s.label.clone())
            }
            Place::Entry(group, name) => {
                let title = app.value(&group.setting(name, &group.fields[0]));
                if group.titled && !title.is_empty() { title } else { name.clone() }
            }
            Place::Lines(setting) | Place::Themes(setting) => setting.label.clone(),
            Place::Search => "Search".into(),
        });
    }
    let mut title = vec![
        Span::styled(format!(" {} SMARTHISTORY ", signs.logo), BOLD.add_modifier(Modifier::REVERSED)),
        Span::raw("  "),
    ];
    let last = crumbs.len() - 1;
    for (i, crumb) in crumbs.into_iter().enumerate() {
        if i == last {
            title.push(Span::styled(crumb, BOLD.fg(accent)));
        } else {
            title.push(Span::styled(format!("{crumb} {} ", signs.crumb), DIM));
        }
    }
    let path = short(&app.files[0].path);
    let used: usize = title.iter().map(|s| s.content.width()).sum();
    if used + path.width() + 2 < width {
        title.push(Span::styled(" ".repeat(width - used - path.width() - 1) + &path, DIM));
    }
    let mut top = vec![Line::from(title)];
    let filter = &app.view().filter;
    let mut cursor = None;
    if matches!(app.view().place, Place::Search | Place::Themes(_)) {
        let label = " Search: ";
        top.push(Line::from(vec![Span::styled(label, DIM), Span::styled(filter.clone(), BOLD)]));
        cursor = Some((label.width() + filter.width(), 1));
    } else {
        top.push(Line::styled(" Changes save as you make them. New shells and the next TUI use them.", DIM));
    }
    top.push(Line::default());

    // --- rows ---
    let settings = rows.iter().filter_map(|row| match &row.item {
        Item::Setting(setting) => Some(setting),
        _ => None,
    });
    let labels = rows.iter().map(|row| match &row.item {
        Item::Page(i) => app.pages[*i].title.width(),
        Item::Setting(setting) => setting.label.width(),
        Item::Entry { title, .. } => title.width(),
        Item::Theme { name, .. } => name.width(),
        Item::Line(..) | Item::Add(_) => 0,
    });
    let label_width = labels.max().unwrap_or(0).clamp(12, (width * 2 / 5).max(12)) + 3;
    let value_width = settings.map(|s| shown(app, s).width() + 4).max().unwrap_or(0).clamp(14, 26) + 2;
    let mut body: Vec<Line> = Vec::new();
    let mut at_line = 0;
    for (i, row) in rows.iter().enumerate() {
        if let Some(heading) = &row.heading {
            if i > 0 {
                body.push(Line::default());
            }
            body.push(Line::styled(format!("   {heading}"), DIM));
        }
        if i == selected {
            at_line = body.len();
        }
        let line = line(app, row, i == selected, [label_width, value_width, width], accent, signs, &mut cursor, body.len());
        body.push(line);
    }
    if rows.is_empty() {
        body.push(Line::styled("  Nothing found", DIM));
    }

    // --- preview ---
    let room = width.saturating_sub(4).min(84);
    let sample = match app.preview() {
        _ if room < 30 => Vec::new(),
        Preview::None => Vec::new(),
        Preview::List => preview::list(app, room),
        Preview::Theme => {
            let key = match &app.view().place {
                Place::Themes(setting) => Some(setting.key.as_str()),
                _ => match rows.get(selected).map(|row| &row.item) {
                    Some(Item::Setting(setting)) => Some(setting.key.as_str()),
                    _ => None,
                },
            };
            let scheme = match key {
                Some("theme.light") => ColorScheme::Light,
                Some("theme.dark") => ColorScheme::Dark,
                _ => app.scheme,
            };
            let slug = match rows.get(selected).map(|row| &row.item) {
                Some(Item::Theme { slug, .. }) => Some(slug.as_str()),
                _ => None,
            };
            preview::theme(app, scheme, slug, room)
        }
    };
    let mut below: Vec<Line> = Vec::new();
    if !sample.is_empty() {
        let label = " Preview ";
        below.push(Line::default());
        below.push(Line::from(vec![
            Span::styled(format!(" {}", signs.rule), DIM),
            Span::styled(label, BOLD.add_modifier(Modifier::DIM)),
            Span::styled(signs.rule.repeat(room - label.width() + 1), DIM),
        ]));
        for mut line in sample {
            line.spans.insert(0, Span::raw("  "));
            below.push(line);
        }
        below.push(Line::styled(format!(" {}", signs.rule.repeat(room + 2)), DIM));
    }

    // --- message and keys ---
    let foot = vec![Line::default(), note(app, rows.get(selected), width, signs), keys(app, rows.get(selected), width, signs)];

    // --- put it together ---
    let height = area.height as usize;
    let free = height.saturating_sub(top.len() + foot.len());
    // Rather no preview than hardly any rows.
    if free < below.len() + body.len().min(8) {
        below.clear();
    }
    let view_height = free.saturating_sub(below.len()).max(1);
    let scroll = {
        let view = app.view_mut();
        // Keep a row of context, and the heading of the first one.
        let last = body.len().saturating_sub(view_height);
        let highest = at_line.saturating_sub(2.min(view_height / 3));
        let lowest = (at_line + 1 + 1.min(view_height / 3)).saturating_sub(view_height);
        view.scroll = view.scroll.clamp(lowest.min(highest), highest).min(last);
        view.scroll
    };
    let hidden = body.len() > view_height;
    let visible: Vec<Line> = body.into_iter().skip(scroll).take(view_height).collect();
    let first = top.len();
    let put = |frame: &mut Frame, lines: Vec<Line>, y: usize| {
        let rows = lines.len().min(height.saturating_sub(y));
        if rows > 0 {
            frame.render_widget(Paragraph::new(lines), Rect::new(area.x, area.y + y as u16, area.width, rows as u16));
        }
    };
    let after = first + visible.len();
    let (total, below_lines) = (rows.len(), below.len());
    put(frame, top, 0);
    put(frame, visible, first);
    put(frame, below, after);
    // Right below, or at the end of the screen.
    let foot_at = height.saturating_sub(foot.len()).min(after + below_lines);
    put(frame, foot, foot_at);
    if hidden {
        let text = format!("{}/{total} ", selected + 1);
        let x = width.saturating_sub(text.width());
        put_at(frame, area, x, foot_at + 1, Line::styled(text, DIM));
    }
    if let Some((x, y)) = cursor {
        // Rows scroll, the search line doesn't.
        let y = if app.input.is_some() { (first + y - 3).checked_sub(scroll) } else { Some(y) };
        if let Some(y) = y.filter(|y| *y < height && x < width) {
            frame.set_cursor_position(Position::new(area.x + x as u16, area.y + y as u16));
        }
    }
}

fn put_at(frame: &mut Frame, area: Rect, x: usize, y: usize, line: Line) {
    let (x, y) = (area.x + x as u16, area.y + y as u16);
    if x < area.right() && y < area.bottom() {
        frame.render_widget(Paragraph::new(line), Rect::new(x, y, area.right() - x, 1));
    }
}

#[allow(clippy::too_many_arguments)]
fn line(
    app: &App,
    row: &Row,
    here: bool,
    [label_width, value_width, width]: [usize; 3],
    accent: Color,
    signs: &Signs,
    cursor: &mut Option<(usize, usize)>,
    y: usize,
) -> Line<'static> {
    let mut spans = vec![if here {
        Span::styled(format!(" {} ", signs.here), BOLD.fg(accent))
    } else {
        Span::raw("   ")
    }];
    let label = |text: &str| Span::styled(pad(&cut(text, label_width - 2, signs.more), label_width), BOLD);
    let room = width.saturating_sub(4 + label_width);
    // The text being typed, scrolled so that the cursor is in it.
    let mut typing = |spans: &mut Vec<Span<'static>>| {
        let Some(input) = app.input.as_ref().filter(|_| here) else { return false };
        let start: usize = spans.iter().map(|s| s.content.width()).sum();
        let room = width.saturating_sub(start + 3).max(4);
        let size = |chars: &[char]| chars.iter().map(|c| c.width().unwrap_or(0)).sum::<usize>();
        let mut from = 0;
        while size(&input.text[from..input.cursor]) >= room {
            from += 1;
        }
        let mut to = input.cursor;
        while to < input.text.len() && size(&input.text[from..=to]) < room {
            to += 1;
        }
        let text: String = input.text[from..to].iter().collect();
        spans.push(Span::styled(format!("{} ", signs.left), BOLD.fg(accent)));
        spans.push(Span::styled(text, BOLD.add_modifier(Modifier::UNDERLINED)));
        // The caller adds the rows above.
        *cursor = Some((start + 2 + size(&input.text[from..input.cursor]), y + 3));
        true
    };
    match &row.item {
        Item::Page(i) => {
            let page = &app.pages[*i];
            spans.push(label(page.title));
            spans.push(Span::styled(cut(&summary(app, page, if signs.more == "~" { "-" } else { "·" }), room, signs.more), DIM));
        }
        Item::Entry { title, summary, .. } => {
            spans.push(label(title));
            spans.push(Span::styled(cut(summary, room, signs.more), DIM));
        }
        Item::Line(_, value) => {
            if !typing(&mut spans) {
                spans.push(Span::styled(cut(value, width.saturating_sub(4), signs.more), BOLD));
            }
        }
        Item::Add(text) => {
            let named = here && matches!(&app.input, Some(input) if !matches!(input.target, Target::Line(..)));
            if named {
                let text = match app.input.as_ref().map(|input| &input.target) {
                    Some(Target::Name(group)) => group.ask.to_string(),
                    Some(Target::Setting(setting)) => setting.label.clone(),
                    _ => String::new(),
                };
                spans.push(Span::styled(format!("{text}  "), BOLD));
            }
            if !typing(&mut spans) {
                spans.push(Span::styled(format!("+ {text}"), Style::new().fg(accent)));
            }
        }
        Item::Theme { slug, name, light } => {
            spans.push(label(name));
            let palette = crate::tui::theme::BuiltinTheme::all().into_iter().find(|t| t.slug() == slug).map(|t| t.palette());
            if let Some(p) = palette {
                for c in [p.bg, p.fg, p.accent, p.success, p.warning, p.error] {
                    let c = color(&crate::tui::theme::color_to_css(c));
                    spans.push(Span::styled("  ", Style::new().bg(c)));
                }
                spans.push(Span::raw("  "));
            }
            let text = match light {
                Some(true) => "Light",
                Some(false) => "Dark",
                None => "Plain colors, or the theme for the other terminal",
            };
            spans.push(Span::styled(cut(text, room.saturating_sub(14), signs.more), DIM));
        }
        Item::Setting(setting) => {
            spans.push(label(&setting.label));
            if typing(&mut spans) {
                return Line::from(spans);
            }
            if here && app.listening.is_some() {
                spans.push(Span::styled("Press the new key", BOLD.fg(accent)));
                return Line::from(spans);
            }
            let value = shown(app, setting);
            let steps = matches!(
                setting.kind,
                Kind::Switch | Kind::Choice(_) | Kind::Number { .. } | Kind::Theme | Kind::Color
            );
            let swatch = match setting.kind {
                Kind::Color => app.saved(setting).map(|css| color(&css)),
                _ => None,
            };
            let most = value_width - if swatch.is_some() { 5 } else { 2 };
            let set = app.saved(setting).is_some() || matches!(setting.kind, Kind::Group(_) | Kind::Lines);
            let mut taken = 0;
            if let Some(c) = swatch {
                spans.push(Span::styled("  ", Style::new().bg(c)));
                spans.push(Span::raw(" "));
                taken += 3;
            }
            let (text, style) = if here && steps {
                let value = cut(&value, most.saturating_sub(4), signs.more);
                (format!("{} {value} {}", signs.left, signs.right), BOLD.fg(accent))
            } else {
                (cut(&value, most, signs.more), if set { BOLD } else { Style::new() })
            };
            taken += text.width();
            spans.push(Span::styled(text, style));
            let (about, style) = about(app, setting);
            let left = room.saturating_sub(value_width);
            if left >= 12 {
                spans.push(Span::raw(" ".repeat(value_width.saturating_sub(taken))));
                spans.push(Span::styled(cut(&about, left, signs.more), style));
            }
        }
    }
    Line::from(spans)
}

/// The result of the last key, or how the selected setting is written.
fn note(app: &App, row: Option<&Row>, width: usize, signs: &Signs) -> Line<'static> {
    if let Some((tone, text)) = &app.message {
        let color = match tone {
            Tone::Good => Color::Green,
            Tone::Warning => Color::Yellow,
            Tone::Error => Color::Red,
        };
        return Line::styled(format!(" {}", cut(text, width.saturating_sub(10), signs.more)), Style::new().fg(color));
    }
    let Some(Row { item: Item::Setting(setting), .. }) = row else { return Line::default() };
    let mut text = setting.key.clone();
    if let Kind::Group(group) = setting.kind {
        text = format!("{}.<name>{}", group.prefix, if group.fields.len() > 1 { ".…" } else { group.fields[0].suffix });
    } else if !setting.default.is_empty() {
        let quote = if setting.quoted { "\"" } else { "" };
        text += &format!("   default {quote}{}{quote}", setting.default);
    }
    if signs.more == "~" {
        text = text.replace('…', "*");
    }
    Line::styled(format!(" {}", cut(&text, width.saturating_sub(10), signs.more)), DIM)
}

/// The keys that do something here. Drops the last ones if there isn't
/// enough room.
fn keys(app: &App, row: Option<&Row>, width: usize, signs: &Signs) -> Line<'static> {
    let searching = matches!(app.view().place, Place::Search | Place::Themes(_));
    let mut all: Vec<(&str, &str)> = Vec::new();
    if app.listening.is_some() {
        all.push(("esc", "cancel"));
    } else if app.input.is_some() {
        all.extend([(signs.enter, "save"), ("esc", "cancel")]);
    } else {
        all.push((signs.move_, "move"));
        match row.map(|row| &row.item) {
            Some(Item::Setting(setting)) => {
                match setting.kind {
                    Kind::Switch | Kind::Choice(_) => all.push((signs.change, "change")),
                    Kind::Number { .. } | Kind::Color => all.extend([(signs.change, "change"), (signs.enter, "type")]),
                    Kind::Theme => all.extend([(signs.change, "change"), (signs.enter, "list")]),
                    Kind::Group(_) | Kind::Lines => all.push((signs.enter, "open")),
                    Kind::Keys(_) if searching => all.push((signs.enter, "new key")),
                    Kind::Keys(_) => {
                        all.extend([(signs.enter, "new key"), ("a", "add key"), ("x", "no key"), ("e", "type")]);
                    }
                    _ => all.push((signs.enter, "edit")),
                }
                let fixed = matches!(setting.kind, Kind::Group(_) | Kind::Lines) || app.names_entry(setting);
                if !fixed && app.saved(setting).is_some() {
                    all.push(("del", "default"));
                }
            }
            Some(Item::Entry { .. }) => all.extend([(signs.enter, "open"), ("del", "remove")]),
            Some(Item::Line(..)) => all.extend([(signs.enter, "edit"), ("del", "remove")]),
            Some(Item::Page(_)) => all.push((signs.enter, "open")),
            Some(Item::Theme { .. }) => all.push((signs.enter, "use")),
            Some(Item::Add(_)) => all.push((signs.enter, "add")),
            None => {}
        }
        if !searching {
            all.push(("/", "search"));
        }
        if !app.undo.is_empty() {
            all.push((if searching { "ctrl-z" } else { "u" }, "undo"));
        }
        // Must not be the one that is dropped.
        let esc = match app.views.len() {
            1 => "done",
            _ if searching && !app.view().filter.is_empty() => "clear",
            _ => "back",
        };
        all.insert(1, ("esc", esc));
    }
    let mut spans = vec![Span::raw(" ")];
    let mut used = 1;
    let esc = (all.len() > 2 && app.input.is_none() && app.listening.is_none()).then(|| all.remove(1));
    let mut fitting: Vec<(&str, &str)> = Vec::new();
    let size = |(key, action): &(&str, &str)| key.width() + action.width() + 4;
    let reserved = esc.as_ref().map_or(0, size);
    for hint in all {
        used += size(&hint);
        if used + reserved > width + 3 {
            break;
        }
        fitting.push(hint);
    }
    fitting.extend(esc);
    for (key, action) in fitting {
        spans.push(Span::raw(key.to_string()));
        spans.push(Span::styled(format!(" {action}   "), DIM));
    }
    Line::from(spans)
}
