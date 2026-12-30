//! `smarthistory config`: change every setting of the config file on
//! screen. Each change is saved at once, and only its own line of the file
//! is touched (see [`file`]). [`options`] lists the settings.

mod file;
mod options;
mod preview;
mod render;
#[cfg(test)]
mod tests;

use crate::Config;
use crate::tui::bindings::{Action, KeySpec, format_key_spec, parse_key_spec_opt, scopes_conflict};
use crate::tui::theme::{BuiltinTheme, ColorScheme};
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use file::ConfigFile;
use options::{Group, Kind, Page, Preview, Setting, Source};

/// Where you are.
#[derive(Debug, Clone)]
enum Place {
    Home,
    Page(usize),
    /// The names of a group.
    Group(&'static Group),
    Entry(&'static Group, String),
    /// The values of a setting that has one per line.
    Lines(Setting),
    Themes(Setting),
    Search,
}

#[derive(Debug)]
struct View {
    place: Place,
    selected: usize,
    scroll: usize,
    /// What was typed to narrow down the rows of `Themes` and `Search`.
    filter: String,
}

#[derive(Debug, Clone)]
enum Item {
    Page(usize),
    Setting(Setting),
    Entry { name: String, title: String, summary: String },
    Line(usize, String),
    Theme { slug: String, name: String, light: Option<bool> },
    Add(String),
}

#[derive(Debug, Clone)]
struct Row {
    heading: Option<String>,
    item: Item,
}

impl Row {
    fn new(item: Item) -> Row {
        Row { heading: None, item }
    }
}

/// What is being typed.
#[derive(Debug, Clone)]
enum Target {
    Setting(Setting),
    /// The name of a new entry.
    Name(&'static Group),
    Line(Setting, usize),
}

#[derive(Debug, Clone)]
struct Input {
    target: Target,
    text: Vec<char>,
    cursor: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tone {
    Good,
    Warning,
    Error,
}

struct App {
    /// `config`, `hosts` and `sessions`. Later ones win, as in
    /// `Config::load_tui`.
    files: [ConfigFile; 3],
    pages: Vec<Page>,
    views: Vec<View>,
    input: Option<Input>,
    /// Waits for the key of an action. `true` adds it to the others.
    listening: Option<(Setting, Action, bool)>,
    message: Option<(Tone, String)>,
    /// The entry that goes when the key is pressed again.
    confirm: Option<String>,
    /// File, text before and text after each change.
    undo: Vec<(usize, String, String)>,
    scheme: ColorScheme,
    done: bool,
}

fn index(source: Source) -> usize {
    match source {
        Source::Main => 0,
        Source::Hosts => 1,
        Source::Sessions => 2,
    }
}

impl App {
    fn new(files: [ConfigFile; 3], scheme: ColorScheme) -> App {
        App {
            files,
            pages: options::pages(),
            views: vec![View { place: Place::Home, selected: 0, scroll: 0, filter: String::new() }],
            input: None,
            listening: None,
            message: None,
            confirm: None,
            undo: Vec::new(),
            scheme,
            done: false,
        }
    }

    fn view(&self) -> &View {
        self.views.last().expect("home is never closed")
    }
    fn view_mut(&mut self) -> &mut View {
        self.views.last_mut().expect("home is never closed")
    }

    // --- reading ---

    /// The files a key can be in. Only the TUI reads the other two, so
    /// ordinary settings don't count there.
    fn sources(&self, key: &str) -> &'static [usize] {
        match key.split('.').next() {
            Some("host") => &[0, 1],
            Some("session") => &[0, 2],
            _ => &[0],
        }
    }

    /// The value as it is in the file, and the file it is in.
    fn raw(&self, setting: &Setting) -> Option<(usize, String)> {
        self.sources(&setting.key)
            .iter()
            .rev()
            .find_map(|i| file::get(&self.files[*i].text, |key| setting.is(key)).map(|value| (*i, value)))
    }

    /// The value in the file, `None` if the default counts.
    fn saved(&self, setting: &Setting) -> Option<String> {
        if setting.kind == Kind::Words {
            let all = file::settings(&self.files[0].text).filter(|(key, _)| setting.is(key)).map(|(_, value)| value);
            return Some(all.collect::<Vec<_>>().join(" ")).filter(|all| !all.is_empty());
        }
        let (_, raw) = self.raw(setting)?;
        let value = if setting.trims_quotes() { raw.trim_matches('"').to_string() } else { raw };
        // Empty means unset, except where a quoted nothing is a value.
        (!value.is_empty() || setting.key == "panes.shortcutprefix").then_some(value)
    }

    fn value(&self, setting: &Setting) -> String {
        self.saved(setting).unwrap_or_else(|| setting.default.clone())
    }

    fn find(&self, key: &str) -> Option<&Setting> {
        self.pages.iter().flat_map(|page| &page.settings).find(|s| s.key == key)
    }

    /// The names of a group's entries, in the order of the file.
    fn names(&self, group: &Group) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for i in self.sources(&format!("{}.", group.prefix)) {
            for (key, _) in file::settings(&self.files[*i].text) {
                if let Some((name, _)) = group.split(key)
                    && !names.iter().any(|n| n == name)
                {
                    names.push(name.to_string());
                }
            }
        }
        names
    }

    fn lines(&self, setting: &Setting) -> Vec<String> {
        file::settings(&self.files[0].text)
            .filter(|(key, value)| setting.is(key) && !value.is_empty())
            .map(|(_, value)| value.to_string())
            .collect()
    }

    /// The config as far as colors go. The rest isn't parsed here, as that
    /// can print warnings into the screen.
    fn colors(&self) -> Config {
        let mut config = Config::default();
        let theme: Vec<String> = file::settings(&self.files[0].text)
            .filter(|(key, _)| key.starts_with("theme") || key.starts_with("tuicolor."))
            .map(|(key, value)| format!("{key}={value}"))
            .collect();
        config.parse(&theme.join("\n"));
        config
    }

    // --- rows ---

    fn rows(&self) -> Vec<Row> {
        let view = self.view();
        match &view.place {
            Place::Home => (0..self.pages.len()).map(|i| Row::new(Item::Page(i))).collect(),
            Place::Page(i) => self.pages[*i]
                .settings
                .iter()
                .map(|s| Row { heading: s.heading.map(capital), item: Item::Setting(s.clone()) })
                .collect(),
            Place::Group(group) => self
                .names(group)
                .into_iter()
                .map(|name| match group.fields {
                    [field] => Item::Setting(group.setting(&name, field)),
                    [first, rest @ ..] => {
                        let shown = |field| self.saved(&group.setting(&name, field)).unwrap_or_default();
                        let title = if group.titled { shown(first) } else { String::new() };
                        let others = if group.titled { rest } else { group.fields };
                        let summary: Vec<String> = others
                            .iter()
                            .filter(|field| !matches!(field.kind, Kind::Switch))
                            .map(shown)
                            .filter(|value| !value.is_empty())
                            .collect();
                        let title = if title.is_empty() { name.clone() } else { title };
                        Item::Entry { name, title, summary: summary.join(" · ") }
                    }
                    [] => unreachable!("every group has fields"),
                })
                .chain([Item::Add(format!("Add a {}", group.one))])
                .map(Row::new)
                .collect(),
            Place::Entry(group, name) => {
                group.fields.iter().map(|field| Row::new(Item::Setting(group.setting(name, field)))).collect()
            }
            Place::Lines(setting) => self
                .lines(setting)
                .into_iter()
                .enumerate()
                .map(|(i, value)| Item::Line(i, value))
                .chain([Item::Add("Add a path".into())])
                .map(Row::new)
                .collect(),
            Place::Themes(setting) => {
                let light_first = setting.key == "theme.light";
                let mut themes: Vec<(bool, BuiltinTheme)> = BuiltinTheme::all()
                    .into_iter()
                    .map(|theme| (crate::tui::theme::is_color_light(theme.palette().bg), theme))
                    .collect();
                themes.sort_by_key(|(light, _)| *light != light_first);
                let wanted = view.filter.to_lowercase();
                [Item::Theme { slug: String::new(), name: "None".into(), light: None }]
                    .into_iter()
                    .chain(themes.into_iter().map(|(light, theme)| Item::Theme {
                        slug: theme.slug().into(),
                        name: theme.display_name().into(),
                        light: Some(light),
                    }))
                    .filter(|item| match item {
                        Item::Theme { slug, name, .. } => {
                            slug.contains(&wanted) || name.to_lowercase().contains(&wanted)
                        }
                        _ => true,
                    })
                    .map(Row::new)
                    .collect()
            }
            Place::Search => {
                let words: Vec<String> = view.filter.to_lowercase().split_whitespace().map(str::to_string).collect();
                let mut rows = Vec::new();
                for page in &self.pages {
                    let mut heading = Some(page.title.to_string());
                    for setting in &page.settings {
                        let mut text = format!("{} {} {} {}", page.title, setting.key, setting.label, setting.about);
                        if let Kind::Choice(all) = setting.kind {
                            all.iter().for_each(|(value, about)| text += &format!(" {value} {about}"));
                        }
                        let text = text.to_lowercase();
                        if words.iter().all(|word| text.contains(word)) {
                            rows.push(Row { heading: heading.take(), item: Item::Setting(setting.clone()) });
                        }
                    }
                }
                rows
            }
        }
    }

    /// The selected row.
    fn row(&self) -> Option<Row> {
        self.rows().into_iter().nth(self.view().selected)
    }

    // --- saving ---

    fn write(&mut self, i: usize, text: String) -> Result<(), String> {
        let before = self.files[i].text.clone();
        if before == text {
            return Ok(());
        }
        self.files[i].write(text.clone())?;
        self.undo.push((i, before, text));
        Ok(())
    }

    /// Save a value that was already checked, or go back to the default.
    fn save(&mut self, setting: &Setting, value: Option<&str>) {
        let default_only = value.is_some_and(|v| v == setting.default && v.contains('#'));
        let value = value.filter(|v| !default_only && (!v.is_empty() || setting.key == "panes.shortcutprefix"));
        let old = self.raw(setting);
        let result = match value {
            None => self.sources(&setting.key).iter().try_for_each(|i| {
                let text = file::unset(&self.files[*i].text, |key| setting.is(key));
                self.write(*i, text)
            }),
            Some(value) => {
                let new_file = match setting.key.split('.').next() {
                    Some("host") => index(Source::Hosts),
                    Some("session") => index(Source::Sessions),
                    _ => index(Source::Main),
                };
                // Quote it as the line was, or if it needs it.
                let was_quoted = old.as_ref().is_some_and(|(_, raw)| raw.starts_with('"')) && setting.trims_quotes();
                let needs = value.is_empty() || value.trim() != value || old.is_none();
                let written =
                    if was_quoted || (setting.quoted && needs) { format!("\"{value}\"") } else { value.to_string() };
                let i = old.map_or(new_file, |(i, _)| i);
                let mut text = file::set(&self.files[i].text, &setting.key, &written, |key| setting.is(key));
                if setting.kind == Kind::Words {
                    // All of them are now on the last line.
                    while file::settings(&text).filter(|(key, _)| *key == setting.key).count() > 1 {
                        text = file::set_nth(&text, &setting.key, 0, None);
                    }
                }
                self.write(i, text)
            }
        };
        self.message = Some(match result {
            Err(error) => (Tone::Error, error),
            Ok(()) => match self.doubt(setting) {
                Some(doubt) => (Tone::Warning, format!("Saved, but {}{}", doubt[..1].to_lowercase(), &doubt[1..])),
                None if value.is_none() => (Tone::Good, format!("Saved, {} has its default", setting.key)),
                None => (Tone::Good, format!("Saved to {}", short(&self.files[self.raw(setting).map_or(0, |r| r.0)].path))),
            },
        });
    }

    /// Why a saved value may not do what you expect.
    fn doubt(&self, setting: &Setting) -> Option<String> {
        if let Some(name) = setting.env.filter(|name| std::env::var_os(name).is_some()) {
            return Some(format!("${name} is set and wins"));
        }
        let value = self.value(setting);
        match setting.kind {
            Kind::Char => {
                let same = |s: &&Setting| s.kind == Kind::Char && s.key != setting.key && self.value(s) == value;
                let other = self.pages.iter().flat_map(|page| &page.settings).find(same)?;
                Some(format!("{:?} uses {value} too", other.label))
            }
            Kind::Keys(action) => {
                let ours = specs(&value);
                let other = self.pages.iter().flat_map(|page| &page.settings).find(|s| match s.kind {
                    Kind::Keys(other) => {
                        other != action
                            && scopes_conflict(action.scope(), other.scope())
                            && specs(&self.value(s)).iter().any(|spec| ours.contains(spec))
                    }
                    _ => false,
                })?;
                Some(format!("{:?} uses that key too", other.label))
            }
            _ => {
                let (a, b) = [("ollama.url", "ollama.model"), ("paperless.url", "paperless.token")]
                    .into_iter()
                    .find(|(a, b)| setting.key == *a || setting.key == *b)?;
                let missing = [a, b].into_iter().find(|key| self.find(key).is_some_and(|s| self.saved(s).is_none()))?;
                let both = [a, b].iter().all(|key| self.find(key).is_some_and(|s| self.saved(s).is_none()));
                (!both).then(|| format!("It needs {missing} too"))
            }
        }
    }

    fn take_back(&mut self) {
        let Some((i, before, after)) = self.undo.pop() else {
            self.message = Some((Tone::Warning, "Nothing to undo".into()));
            return;
        };
        self.message = Some(if self.files[i].text != after {
            self.undo.clear();
            (Tone::Warning, "Can't undo, the file was changed elsewhere".into())
        } else {
            match self.files[i].write(before) {
                Ok(()) => (Tone::Good, "Undone".into()),
                Err(error) => (Tone::Error, error),
            }
        });
    }

    // --- changing ---

    /// The next or previous value.
    fn step(&mut self, setting: &Setting, by: isize) {
        let value = self.value(setting);
        let next = |all: &[&str]| {
            let at = all.iter().position(|v| v.eq_ignore_ascii_case(&value));
            let start = if by < 0 { 0 } else { -1 };
            all[(at.map_or(start, |at| at as isize) + by).rem_euclid(all.len() as isize) as usize].to_string()
        };
        let new = match setting.kind {
            Kind::Switch => if crate::util::parse_bool(&value, setting.default == "on") { "off" } else { "on" }.into(),
            Kind::Choice(all) => next(&all.iter().map(|(v, _)| *v).collect::<Vec<_>>()),
            Kind::Color => next(options::COLORS),
            Kind::Theme => {
                let all: Vec<&str> = BuiltinTheme::all().iter().map(|theme| theme.slug()).collect();
                next(&all)
            }
            Kind::Number { min, max, step, word } => match (value.parse::<u64>(), word) {
                // The word comes before the smallest number.
                (Ok(n), Some(word)) if n <= min && by < 0 => word.into(),
                (Ok(n), _) if by < 0 => n.saturating_sub(step).max(min).to_string(),
                (Ok(n), _) if n < step => step.max(min).to_string(),
                (Ok(n), _) => n.saturating_add(step).min(max).to_string(),
                (Err(_), Some(_)) if by < 0 => return,
                (Err(_), _) => min.to_string(),
            },
            _ => return,
        };
        self.save(setting, Some(&new));
    }

    fn open(&mut self, place: Place) {
        self.views.push(View { place, selected: 0, scroll: 0, filter: String::new() });
    }

    fn back(&mut self) {
        self.input = None;
        if self.views.len() > 1 {
            self.views.pop();
        } else {
            self.done = true;
        }
    }

    fn edit(&mut self, target: Target, text: &str) {
        let text: Vec<char> = text.chars().collect();
        self.input = Some(Input { cursor: text.len(), text, target });
    }

    /// Enter on a row.
    fn enter(&mut self) {
        let Some(row) = self.row() else { return };
        match row.item {
            Item::Page(i) => self.open(Place::Page(i)),
            Item::Entry { name, .. } => {
                if let Place::Group(group) = self.view().place {
                    self.open(Place::Entry(group, name));
                }
            }
            Item::Line(i, value) => {
                if let Place::Lines(setting) = self.view().place.clone() {
                    self.edit(Target::Line(setting, i), &value);
                }
            }
            Item::Add(_) => match self.view().place.clone() {
                Place::Group(group) => self.edit(Target::Name(group), ""),
                Place::Lines(setting) => {
                    let end = self.lines(&setting).len();
                    self.edit(Target::Line(setting, end), "");
                }
                _ => {}
            },
            Item::Theme { slug, .. } => {
                if let Place::Themes(setting) = self.view().place.clone() {
                    self.back();
                    self.save(&setting, Some(&slug));
                }
            }
            Item::Setting(setting) => match setting.kind {
                Kind::Switch | Kind::Choice(_) => self.step(&setting, 1),
                Kind::Group(group) => self.open(Place::Group(group)),
                Kind::Lines => self.open(Place::Lines(setting)),
                Kind::Theme => {
                    let now = self.value(&setting);
                    self.open(Place::Themes(setting));
                    let at = self.rows().iter().position(|r| matches!(&r.item, Item::Theme { slug, .. } if *slug == now));
                    self.view_mut().selected = at.unwrap_or(0);
                }
                Kind::Keys(action) => self.listening = Some((setting, action, false)),
                _ => {
                    let value = self.value(&setting);
                    self.edit(Target::Setting(setting), &value);
                }
            },
        }
    }

    /// Delete on a row: back to the default, or remove an entry.
    fn delete(&mut self) {
        let Some(row) = self.row() else { return };
        match (row.item, self.view().place.clone()) {
            (Item::Entry { name, title, .. }, Place::Group(group)) => {
                if self.confirm.as_deref() != Some(&name) {
                    let count: usize = self
                        .sources(&format!("{}.", group.prefix))
                        .iter()
                        .flat_map(|i| file::settings(&self.files[*i].text))
                        .filter(|(key, _)| group.split(key).is_some_and(|(n, _)| n == name))
                        .count();
                    let lines = if count == 1 { "1 line".to_string() } else { format!("{count} lines") };
                    self.message = Some((Tone::Warning, format!("Press again to remove {title} ({lines})")));
                    self.confirm = Some(name);
                    return;
                }
                let result = self.sources(&format!("{}.", group.prefix)).iter().try_for_each(|i| {
                    let is = |key: &str| group.split(key).is_some_and(|(n, _)| n == name);
                    let text = file::unset(&self.files[*i].text, is);
                    self.write(*i, text)
                });
                self.message = Some(match result {
                    Ok(()) => (Tone::Good, format!("Removed {title}")),
                    Err(error) => (Tone::Error, error),
                });
            }
            (Item::Line(i, value), Place::Lines(setting)) => {
                let text = file::set_nth(&self.files[0].text, &setting.key, self.nth(&setting, i), None);
                self.message = Some(match self.write(0, text) {
                    Ok(()) => (Tone::Good, format!("Removed {value}")),
                    Err(error) => (Tone::Error, error),
                });
            }
            (Item::Setting(setting), _) => match setting.kind {
                Kind::Group(_) | Kind::Lines => {}
                // Without its name, an entry isn't shown anywhere.
                _ if self.names_entry(&setting) => {
                    self.message = Some((Tone::Warning, "It needs a name".into()));
                }
                _ => self.save(&setting, None),
            },
            _ => {}
        }
        let count = self.rows().len();
        let view = self.view_mut();
        view.selected = view.selected.min(count.saturating_sub(1));
    }

    /// Whether this is the name of a session or host.
    fn names_entry(&self, setting: &Setting) -> bool {
        matches!(&self.view().place, Place::Entry(group, name)
            if group.titled && setting.key == format!("{}.{name}", group.prefix))
    }

    /// The line of the file that shows as the `shown`th value: empty ones
    /// aren't listed.
    fn nth(&self, setting: &Setting, shown: usize) -> usize {
        let all: Vec<&str> = file::settings(&self.files[0].text)
            .filter(|(key, _)| setting.is(key))
            .map(|(_, value)| value)
            .collect();
        (0..all.len()).filter(|i| !all[*i].is_empty()).nth(shown).unwrap_or(all.len())
    }

    /// Enter while typing.
    fn commit(&mut self) {
        let Some(input) = self.input.clone() else { return };
        let text: String = input.text.iter().collect();
        let failed = |app: &mut App, error: String| app.message = Some((Tone::Error, error));
        match input.target {
            Target::Setting(setting) => {
                let empty = text.trim().is_empty() && !setting.quoted;
                if (empty || text.is_empty()) && self.names_entry(&setting) {
                    return failed(self, "It needs a name".into());
                }
                let empty = empty || (text.is_empty() && setting.key != "panes.shortcutprefix");
                match if empty { Ok(None) } else { setting.check(&text).map(Some) } {
                    Err(error) => failed(self, error),
                    Ok(value) => {
                        self.input = None;
                        // Leaving the default as it was changes nothing.
                        if value.as_deref() != Some(&self.value(&setting)) {
                            self.save(&setting, value.as_deref());
                        }
                    }
                }
            }
            Target::Line(setting, i) => {
                if text.trim().is_empty() {
                    self.input = None;
                    return;
                }
                match setting.check(&text) {
                    Err(error) => failed(self, error),
                    Ok(value) => {
                        self.input = None;
                        let nth = self.nth(&setting, i);
                        let text = file::set_nth(&self.files[0].text, &setting.key, nth, Some(&value));
                        self.message = Some(match self.write(0, text) {
                            Ok(()) => (Tone::Good, format!("Saved to {}", short(&self.files[0].path))),
                            Err(error) => (Tone::Error, error),
                        });
                    }
                }
            }
            Target::Name(group) => {
                let name = match group.check_name(&text) {
                    Ok(name) => name,
                    Err(error) => return failed(self, error),
                };
                let names = self.names(group);
                if group.titled {
                    let all: Vec<&str> = self.files.iter().map(|f| f.text.as_str()).collect();
                    let slug = crate::tui::state::unique_config_slug(&all.join("\n"), group.prefix, &name);
                    self.input = None;
                    self.save(&group.setting(&slug, &group.fields[0]), Some(&name));
                    if !matches!(self.message, Some((Tone::Error, _))) {
                        self.view_mut().selected = names.len();
                        self.open(Place::Entry(group, slug));
                    }
                } else if names.contains(&name) {
                    failed(self, format!("There is already a {} {name}", group.one));
                } else if let [field] = group.fields {
                    self.edit(Target::Setting(group.setting(&name, field)), "");
                } else {
                    self.input = None;
                    self.open(Place::Entry(group, name));
                }
            }
        }
    }

    // --- keys ---

    fn event(&mut self, event: Event) {
        // An editor may have the file open too.
        for file in &mut self.files {
            if let Err(error) = file.reload() {
                self.message = Some((Tone::Error, error));
                self.input = None;
                self.listening = None;
                // Never write over what can't be read. Leaving still works.
                if matches!(event, Event::Key(key) if matches!(key.code, KeyCode::Esc | KeyCode::Char('q')) || ctrl_c(&key)) {
                    self.done = true;
                }
                return;
            }
        }
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => self.key(key),
            Event::Paste(text) => {
                if let Some(input) = &mut self.input {
                    for c in text.trim_end_matches(['\r', '\n']).chars().filter(|c| !c.is_control()) {
                        input.text.insert(input.cursor, c);
                        input.cursor += 1;
                    }
                }
            }
            _ => {}
        }
        let count = self.rows().len();
        let view = self.view_mut();
        view.selected = view.selected.min(count.saturating_sub(1));
    }

    fn key(&mut self, key: KeyEvent) {
        self.message = None;
        if let Some((setting, action, add)) = self.listening.take() {
            return self.heard(setting, action, add, key);
        }
        if ctrl_c(&key) {
            self.done = true;
            return;
        }
        if self.input.is_some() {
            return self.typing(key);
        }
        let confirm = self.confirm.take();
        let filtering = matches!(self.view().place, Place::Search | Place::Themes(_));
        let setting = match self.row() {
            Some(Row { item: Item::Setting(setting), .. }) => Some(setting),
            _ => None,
        };
        let plain = !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let count = self.rows().len();
        let page = 10;
        match key.code {
            KeyCode::Up | KeyCode::BackTab => self.go(-1, true),
            KeyCode::Down | KeyCode::Tab => self.go(1, true),
            KeyCode::PageUp => self.go(-page, false),
            KeyCode::PageDown => self.go(page, false),
            KeyCode::Home => self.view_mut().selected = 0,
            KeyCode::End => self.view_mut().selected = count.saturating_sub(1),
            KeyCode::Left | KeyCode::Right => {
                if let Some(setting) = setting {
                    self.step(&setting, if key.code == KeyCode::Left { -1 } else { 1 });
                }
            }
            KeyCode::Enter => self.enter(),
            KeyCode::Delete => {
                self.confirm = confirm;
                self.delete();
            }
            KeyCode::Esc if filtering && !self.view().filter.is_empty() => {
                self.view_mut().filter.clear();
                self.view_mut().selected = 0;
            }
            KeyCode::Esc => self.back(),
            KeyCode::Char('z') if key.modifiers == KeyModifiers::CONTROL => self.take_back(),
            KeyCode::Backspace if filtering => {
                self.view_mut().filter.pop();
                self.view_mut().selected = 0;
            }
            KeyCode::Char(c) if filtering && plain => {
                self.view_mut().filter.push(c);
                self.view_mut().selected = 0;
            }
            KeyCode::Backspace => {
                self.confirm = confirm;
                self.delete();
            }
            KeyCode::Char(c) if plain => match (c, setting.map(|s| (s.kind, s))) {
                ('k', _) => self.go(-1, true),
                ('j', _) => self.go(1, true),
                ('h', Some((_, setting))) => self.step(&setting, -1),
                ('l', Some((_, setting))) => self.step(&setting, 1),
                (' ', _) => self.enter(),
                ('q', _) => self.back(),
                ('u', _) => self.take_back(),
                ('/', _) => self.open(Place::Search),
                ('a', Some((Kind::Keys(action), setting))) => self.listening = Some((setting, action, true)),
                ('x', Some((Kind::Keys(_), setting))) => self.save(&setting, Some("none")),
                ('e', Some((Kind::Keys(_), setting))) => {
                    let value = self.value(&setting);
                    self.edit(Target::Setting(setting), &value);
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn go(&mut self, by: isize, around: bool) {
        let count = self.rows().len() as isize;
        if count > 0 {
            let to = self.view().selected as isize + by;
            self.view_mut().selected = if around { to.rem_euclid(count) } else { to.clamp(0, count - 1) } as usize;
        }
    }

    /// A key for an action. Esc cancels, it can still be typed.
    fn heard(&mut self, setting: Setting, action: Action, add: bool, key: KeyEvent) {
        if key.code == KeyCode::Esc {
            return;
        }
        let wanted = KeySpec { code: key.code, modifiers: key.modifiers };
        let name = format_key_spec(wanted);
        // It must come back the same when the file is read.
        let survives = !name.contains([',', '#']) && matches!(parse_key_spec_opt(&name), Ok(Some(spec)) if same_spec(spec, wanted));
        if !survives {
            self.message = Some((Tone::Error, format!("The config file can't hold the key {name}")));
            return;
        }
        let mut value = name;
        if add {
            let old = self.value(&setting);
            if !specs(&old).is_empty() {
                value = format!("{old}, {value}");
            }
        }
        match (Setting { kind: Kind::Keys(action), ..setting.clone() }).check(&value) {
            Ok(value) => self.save(&setting, Some(&value)),
            Err(error) => self.message = Some((Tone::Error, error)),
        }
    }

    fn typing(&mut self, key: KeyEvent) {
        let Some(input) = &mut self.input else { return };
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let word = |input: &Input| {
            let mut at = input.cursor;
            while at > 0 && !input.text[at - 1].is_alphanumeric() {
                at -= 1;
            }
            while at > 0 && input.text[at - 1].is_alphanumeric() {
                at -= 1;
            }
            at
        };
        match key.code {
            KeyCode::Enter => self.commit(),
            KeyCode::Esc => self.input = None,
            KeyCode::Left => input.cursor = input.cursor.saturating_sub(1),
            KeyCode::Right => input.cursor = (input.cursor + 1).min(input.text.len()),
            KeyCode::Home => input.cursor = 0,
            KeyCode::End => input.cursor = input.text.len(),
            KeyCode::Char('a') if control => input.cursor = 0,
            KeyCode::Char('e') if control => input.cursor = input.text.len(),
            KeyCode::Char('u') if control => {
                input.text.drain(..input.cursor);
                input.cursor = 0;
            }
            KeyCode::Char('w') if control => {
                let from = word(input);
                input.text.drain(from..input.cursor);
                input.cursor = from;
            }
            KeyCode::Backspace if input.cursor > 0 => {
                input.cursor -= 1;
                input.text.remove(input.cursor);
            }
            KeyCode::Delete if input.cursor < input.text.len() => {
                input.text.remove(input.cursor);
            }
            KeyCode::Char(c) if !control && !key.modifiers.contains(KeyModifiers::ALT) => {
                input.text.insert(input.cursor, c);
                input.cursor += 1;
            }
            _ => {}
        }
    }

    fn preview(&self) -> Preview {
        match &self.view().place {
            Place::Page(i) => self.pages[*i].preview,
            Place::Themes(_) => Preview::Theme,
            _ => Preview::None,
        }
    }
}

fn ctrl_c(key: &KeyEvent) -> bool {
    key.code == KeyCode::Char('c') && key.modifiers == KeyModifiers::CONTROL
}

fn specs(value: &str) -> Vec<KeySpec> {
    value.split(',').filter_map(|part| parse_key_spec_opt(part).ok().flatten()).collect()
}

/// Terminals report `R` with or without shift.
fn same_spec(a: KeySpec, b: KeySpec) -> bool {
    let without_shift = |spec: KeySpec| match spec.code {
        KeyCode::Char(_) | KeyCode::BackTab => spec.modifiers - KeyModifiers::SHIFT,
        _ => spec.modifiers,
    };
    a.code == b.code && without_shift(a) == without_shift(b)
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// A path with `~` for the home folder.
fn short(path: &std::path::Path) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    match path.strip_prefix(&home) {
        Ok(rest) if !home.is_empty() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

/// Show the settings until the user leaves.
pub(crate) fn run() -> anyhow::Result<()> {
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        anyhow::bail!("`smarthistory config` needs a terminal. In scripts, use `smarthistory config list`, `get` or `check`");
    }
    let open = |path: Option<std::path::PathBuf>| {
        let path = path.ok_or_else(|| anyhow::anyhow!("HOME is not set"))?;
        ConfigFile::open(path).map_err(anyhow::Error::msg)
    };
    let files = [open(crate::config_path())?, open(crate::hosts_path())?, open(crate::sessions_path())?];
    let scheme = crate::tui::TuiSession::persisted_scheme().unwrap_or_default();
    let mut app = App::new(files, scheme);
    // Also leaves the alternate screen if something panics.
    let mut terminal = ratatui::try_init()?;
    let paste = crossterm::execute!(std::io::stdout(), crossterm::event::EnableBracketedPaste);
    let result = (|| -> std::io::Result<()> {
        paste?;
        while !app.done {
            terminal.draw(|frame| render::draw(&mut app, frame))?;
            app.event(crossterm::event::read()?);
        }
        Ok(())
    })();
    let _ = crossterm::execute!(std::io::stdout(), crossterm::event::DisableBracketedPaste);
    ratatui::restore();
    Ok(result?)
}
