use super::options::{GROUPS, pages};
use super::*;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::path::PathBuf;

const CONFIG: &str = "# mine\ndropdown.enabled=on   # yes\nsmart-open.md = leaf\nsessiondirs=~/a\nsessiondirs=~/b\n\
                      prefix.elements=;\ntuicolor.statusbg=red\nfiles.ignore=a b\nfiles.ignore=c\n";
const SESSIONS: &str = "session.home = \"Home\"\nsession.home.dir = \"~/\"\nsession.mono=\"Mono\"\n";

struct Screen {
    app: App,
    root: PathBuf,
}

impl Screen {
    fn new(name: &str) -> Screen {
        let root = std::env::temp_dir().join(format!("sh-config-ui-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("config"), CONFIG).unwrap();
        std::fs::write(root.join("sessions"), SESSIONS).unwrap();
        let files = ["config", "hosts", "sessions"].map(|file| ConfigFile::open(root.join(file)).unwrap());
        Screen { app: App::new(files, ColorScheme::Dark), root }
    }

    /// Keys by name, anything else is typed.
    fn press(&mut self, keys: &str) -> &mut Screen {
        for key in keys.split(' ') {
            let code = match key {
                "up" => KeyCode::Up,
                "down" => KeyCode::Down,
                "left" => KeyCode::Left,
                "right" => KeyCode::Right,
                "enter" => KeyCode::Enter,
                "esc" => KeyCode::Esc,
                "del" => KeyCode::Delete,
                "end" => KeyCode::End,
                "C-u" => {
                    self.key(KeyCode::Char('u'), KeyModifiers::CONTROL);
                    continue;
                }
                text => {
                    text.chars().for_each(|c| self.key(KeyCode::Char(c), KeyModifiers::NONE));
                    continue;
                }
            };
            self.key(code, KeyModifiers::NONE);
        }
        self
    }

    fn key(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        self.app.event(Event::Key(KeyEvent::new(code, modifiers)));
    }

    /// Search for a setting and select it.
    fn to(&mut self, key: &str) -> &mut Screen {
        self.app.views.truncate(1);
        let at = |page: &Page| page.settings.iter().position(|s| s.key == key);
        let (page, row) = self.app.pages.iter().enumerate().find_map(|(i, page)| Some((i, at(page)?))).unwrap();
        self.app.open(Place::Page(page));
        self.app.view_mut().selected = row;
        self
    }

    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.root.join(name)).unwrap_or_default()
    }

    fn error(&self) -> &str {
        match &self.app.message {
            Some((Tone::Error, text)) => text,
            other => panic!("no error: {other:?}"),
        }
    }

    fn draw(&mut self, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| render::draw(&mut self.app, frame)).unwrap();
        terminal.backend().to_string()
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Other tests change `HOME`, which is part of a default.
fn home_stays() -> std::sync::MutexGuard<'static, ()> {
    crate::tui::tests::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// The config after reading `text`, in a form that can be compared: the
/// order of its maps and sets differs from run to run.
fn parsed(text: &str) -> Vec<char> {
    let mut config = Config::default();
    config.parse(text);
    let mut all: Vec<char> = format!("{config:?}").chars().collect();
    all.sort_unstable();
    all
}

#[test]
fn offers_every_setting() {
    let source = include_str!("../main.rs");
    let from = source.find("fn parse_multi(").unwrap();
    // The parser ends where the next function starts.
    let length = source[from + 1..].find("\n    }\n").unwrap();
    let source = &source[from..from + length];
    let ours: Vec<String> = pages().into_iter().flat_map(|page| page.settings).map(|s| s.key).collect();
    let known = |key: &str| ours.iter().any(|k| k == key);
    let mut count = 0;
    let mut check = |key: &str| {
        // Retired, or another spelling.
        if !["tui.compact", "tui.style", "theme-light", "theme-dark"].contains(&key) {
            assert!(known(key), "`{key}` is missing in `smarthistory config`");
            count += 1;
        }
    };
    for line in source.lines() {
        // The arms of `match key`, or `other == "..."`.
        if let Some(arm) = line.strip_prefix("                \"")
            && let Some((keys, _)) = arm.split_once("\" =>")
        {
            keys.split("\" | \"").for_each(&mut check);
        }
        if let Some((_, rest)) = line.split_once("other == \"") {
            check(rest.split('"').next().unwrap());
        }
        if let Some((_, rest)) = line.split_once("other.strip_prefix(\"") {
            let prefix = rest.split(".\"").next().unwrap();
            assert!(
                ours.iter().any(|k| k.starts_with(&format!("{prefix}."))) || GROUPS.iter().any(|g| g.prefix == prefix),
                "`{prefix}.` is missing in `smarthistory config`"
            );
        }
    }
    assert!(count > 50, "found only {count} keys in the parser");
    for name in Config::KNOWN_PREFIX_NAMES.iter().filter(|name| **name != "elements") {
        assert!(known(&format!("prefix.{name}")), "prefix.{name}");
    }
}

#[test]
fn defaults_and_values_are_what_the_parser_takes() {
    let _home = home_stays();
    let default = parsed("");
    for setting in pages().into_iter().flat_map(|page| page.settings) {
        let key = &setting.key;
        let line = |value: &str| if setting.quoted { format!("{key}=\"{value}\"") } else { format!("{key}={value}") };
        if !setting.default.is_empty() && !setting.default.contains('#') {
            assert_eq!(parsed(&line(&setting.default)), default, "the default of {key} is wrong");
        }
        let temp = std::env::temp_dir().display().to_string();
        let exe = std::env::current_exe().unwrap().display().to_string();
        let other: Vec<String> = match setting.kind {
            Kind::Switch => vec![if setting.default == "on" { "off" } else { "on" }.into()],
            Kind::Choice(all) => all[1..].iter().map(|(value, _)| value.to_string()).collect(),
            Kind::Number { word, .. } => {
                let mut all = vec!["777".to_string()];
                all.extend(word.filter(|word| *word != setting.default).map(str::to_string));
                all
            }
            Kind::ExistingFile => vec![exe],
            Kind::ExistingFolder => vec![temp],
            Kind::Color => vec!["#123456".into(), "lightblue".into()],
            Kind::Theme => vec!["nord".into()],
            Kind::Char => vec!["€".into()],
            Kind::Keys(_) => vec!["C-M-F9".into()],
            Kind::Group(_) => continue,
            // These count only together.
            _ if key.starts_with("ollama.") || key.starts_with("paperless.") => continue,
            _ if key == "todo.line_option" => vec!["--line=$LINE".into()],
            _ => vec!["/some/thing".into()],
        };
        for value in other {
            let value = setting.check(&value).unwrap_or_else(|e| panic!("{key}={value}: {e}"));
            assert_ne!(parsed(&line(&value)), default, "{key}={value} has no effect");
        }
    }
}

#[test]
fn group_fields_are_what_the_parser_takes() {
    let _home = home_stays();
    for group in GROUPS {
        for field in group.fields {
            let setting = group.setting("1", field);
            // `host.1.port` alone and such don't count, so give it a name.
            let base = format!("{}.1=x\n", group.prefix);
            let base = if group.titled { base } else { String::new() };
            let value = match field.kind {
                Kind::Switch => "on",
                Kind::Choice(all) => all[0].0,
                Kind::Number { .. } => "7",
                _ => "something",
            };
            // `startup_command` is accepted, but does nothing yet.
            if field.suffix != ".startup_command" {
                assert_ne!(parsed(&format!("{base}{}={value}\n", setting.key)), parsed(&base), "{}", setting.key);
            }
        }
    }
}

#[test]
fn changes_save_and_can_be_undone() {
    let mut s = Screen::new("save");
    s.to("dropdown.enabled").press("right down right");
    assert_eq!(
        s.file("config"),
        CONFIG.replace("enabled=on   # yes\n", "enabled=off   # yes\ndropdown.look=plain\n"),
        "comments stay"
    );
    s.press("u u");
    assert_eq!(s.file("config"), CONFIG);
    s.press("u");
    assert!(matches!(s.app.message, Some((Tone::Warning, _))));
    // Not over somebody else's change.
    s.press("right");
    std::fs::write(s.root.join("config"), "other=1\n").unwrap();
    s.press("u");
    assert_eq!(s.file("config"), "other=1\n");
}

#[test]
fn default_removes_the_line() {
    let mut s = Screen::new("default");
    s.to("tuicolor.status_bg").press("del");
    assert_eq!(s.file("config"), CONFIG.replace("tuicolor.statusbg=red\n", ""), "other spelling");
    s.to("prefix.segments").press("del");
    assert!(!s.file("config").contains("elements"));
}

#[test]
fn numbers_step_and_reach_their_word() {
    let mut s = Screen::new("number");
    s.to("dropdown.limit").press("right");
    assert!(s.file("config").contains("dropdown.limit=7\n"));
    s.press("left left left left left left left");
    assert!(s.file("config").contains("dropdown.limit=auto\n"));
    s.press("left right right");
    assert!(s.file("config").contains("dropdown.limit=2\n"));
    s.press("enter C-u 0 enter");
    assert!(s.error().contains("1 or more, or auto"), "{}", s.error());
    s.press("C-u 12 enter");
    assert!(s.file("config").contains("dropdown.limit=12\n"));
}

#[test]
fn refuses_what_the_file_cannot_hold() {
    let mut s = Screen::new("refuse");
    s.to("ollama.url").press("enter http://x/#y enter");
    assert!(s.error().contains('#'));
    s.press("esc").to("notes.dir").press("enter /no/such/folder enter");
    assert_eq!(s.error(), "No such folder");
    s.press("esc").to("todo.line_option").press("enter C-u +5 enter");
    assert!(s.error().contains("$LINE"));
    s.press("esc").to("prefix.llm").press("enter C-u # enter");
    assert!(s.error().contains('#'));
    s.press("esc").to("key.run").press("enter #");
    assert!(s.error().contains('#'));
    s.press("enter ,");
    assert!(s.error().contains(','));
    assert_eq!(s.file("config"), CONFIG);
    // The default is one of these: without its line it counts.
    s.to("prefix.directories").press("enter C-u ! enter");
    assert!(s.file("config").contains("prefix.directories=!\n"));
    s.press("enter C-u # enter");
    assert_eq!(s.file("config"), CONFIG);
}

#[test]
fn colors_are_saved_without_a_hash() {
    let mut s = Screen::new("color");
    s.to("tuicolor.fg").press("enter #7AA2F7 enter");
    assert!(s.file("config").contains("tuicolor.fg=0x7aa2f7\n"));
    assert!(s.draw(100, 60).contains("#7aa2f7"));
}

#[test]
fn listens_for_keys() {
    let mut s = Screen::new("keys");
    s.to("key.open-help").press("enter esc");
    assert_eq!(s.file("config"), CONFIG, "esc cancels");
    s.press("enter");
    s.key(KeyCode::F(9), KeyModifiers::CONTROL);
    assert!(s.file("config").contains("key.open-help=C-F9\n"));
    s.press("a");
    s.key(KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert!(s.file("config").contains("key.open-help=C-F9, C-c\n") && !s.app.done);
    assert!(matches!(&s.app.message, Some((Tone::Warning, text)) if text.contains("Cancel")), "{:?}", s.app.message);
    s.press("x");
    assert!(s.file("config").contains("key.open-help=none\n"));
}

#[test]
fn edits_groups() {
    let mut s = Screen::new("groups");
    // The file of sessions, with a name made from the title.
    s.to("session").press("enter end enter My");
    s.key(KeyCode::Char(' '), KeyModifiers::NONE);
    s.press("Mono enter down enter ~/m enter");
    let added = "session.my-mono=\"My Mono\"\nsession.my-mono.dir=\"~/m\"\n";
    assert_eq!(s.file("sessions"), format!("{SESSIONS}{added}"));
    s.press("up del");
    assert!(s.file("sessions").contains("My Mono"), "a session keeps its name");
    // Remove one, asking first.
    s.press("esc up up del");
    assert!(s.file("sessions").contains("session.home"));
    s.press("down up del del");
    assert_eq!(s.file("sessions"), format!("session.mono=\"Mono\"\n{added}"));
    // One value per name.
    s.to("smart-open").press("enter end enter rs enter bat enter");
    assert!(s.file("config").contains("smart-open.md = leaf\nsmart-open.rs=bat\n"));
    s.press("end enter md enter");
    assert!(s.error().contains("already"));
    s.press("esc").to("host").press("enter enter lab enter");
    assert_eq!(s.file("hosts"), "host.lab=\"lab\"\n");
}

#[test]
fn edits_lists() {
    let mut s = Screen::new("lists");
    s.to("sessiondirs").press("enter enter x enter end enter ~/c enter");
    assert!(s.file("config").contains("sessiondirs=~/ax\nsessiondirs=~/b\nsessiondirs=~/c\n"));
    s.press("up up del");
    assert!(s.file("config").contains("leaf\nsessiondirs=~/b\nsessiondirs=~/c\n"));
    // Words over several lines end up on one.
    s.to("files.ignore").press("enter d enter");
    assert!(s.file("config").ends_with("tuicolor.statusbg=red\nfiles.ignore=a b cd\n"), "{}", s.file("config"));
}

#[test]
fn keeps_spaces_that_matter() {
    let mut s = Screen::new("quoted");
    s.to("panes.shortcutprefix").press("enter C-u enter");
    assert!(s.file("config").ends_with("panes.shortcutprefix=\"\"\n"));
    s.press("enter , enter");
    assert!(s.file("config").ends_with("panes.shortcutprefix=\",\"\n"));
    s.press("del");
    assert_eq!(s.file("config"), CONFIG);
}

#[test]
fn searches_everything() {
    let mut s = Screen::new("search");
    s.press("/ nerd");
    assert!(s.draw(110, 30).contains("Icons"), "by a value");
    assert!(s.draw(110, 30).contains("esc clear"));
    s.press("esc live");
    let screen = s.draw(110, 30);
    assert!(screen.contains("Live list") && screen.contains("Live values") && screen.contains("Search: live"), "{screen}");
    s.press("right");
    assert!(s.file("config").contains("dropdown.enabled=off"));
    s.press("esc esc");
    assert!(matches!(s.app.view().place, Place::Home));
}

#[test]
fn picks_a_theme() {
    let mut s = Screen::new("theme");
    s.to("theme.light").press("enter gruvbox-light down up enter");
    assert!(s.file("config").contains("theme.light=gruvbox-light\n"), "{}", s.file("config"));
    // The current one is selected, `None` is at the top.
    s.press("enter down enter");
    assert!(!s.file("config").contains("theme.light=gruvbox-light\n"));
    s.press("enter nosuchtheme");
    assert!(s.app.rows().is_empty());
    s.press("enter esc enter");
    assert_eq!(s.file("config"), CONFIG);
    assert!(matches!(s.app.view().place, Place::Page(_)));
}

#[test]
fn hides_the_token() {
    let mut s = Screen::new("token");
    s.to("paperless.token").press("enter hunter2 enter");
    assert!(s.file("config").contains("paperless.token=hunter2\n"));
    let screen = s.draw(100, 40);
    assert!(!screen.contains("hunter2") && screen.contains("needs paperless.url"), "{screen}");
}

#[test]
fn never_writes_over_an_unreadable_file() {
    let mut s = Screen::new("unreadable");
    std::fs::write(s.root.join("config"), b"a=\xff\n").unwrap();
    s.to("dropdown.enabled").press("right");
    assert!(s.error().contains("Can't read"));
    assert_eq!(std::fs::read(s.root.join("config")).unwrap(), b"a=\xff\n");
    s.press("esc");
    assert!(s.app.done);
}

#[test]
fn draws_in_every_size() {
    let mut s = Screen::new("sizes");
    let places: Vec<Place> = (0..s.app.pages.len())
        .map(Place::Page)
        .chain([Place::Home, Place::Search, Place::Themes(s.app.find("theme.dark").unwrap().clone())])
        .chain(GROUPS.iter().flat_map(|g| [Place::Group(g), Place::Entry(g, "home".into())]))
        .collect();
    for place in places {
        s.app.views.truncate(1);
        s.app.open(place);
        for (width, height) in [(1, 1), (5, 3), (20, 5), (35, 9), (60, 12), (80, 24), (200, 70)] {
            for key in ["up", "enter", "esc"] {
                s.draw(width, height);
                if width == 80 {
                    let depth = s.app.views.len();
                    s.press(key);
                    s.draw(width, height);
                    s.app.views.truncate(depth);
                }
            }
        }
    }
}

#[test]
fn the_selected_row_stays_visible() {
    let mut s = Screen::new("scroll");
    s.to("key.cancel");
    for _ in 0..s.app.rows().len() {
        let screen = s.draw(90, 16);
        assert!(screen.contains(" › "), "{screen}");
        let label = match s.app.row().unwrap().item {
            Item::Setting(setting) => setting.label.chars().take(12).collect::<String>(),
            _ => unreachable!(),
        };
        assert!(screen.lines().any(|l| l.contains(&format!("› {label}"))), "{label}\n{screen}");
        s.press("down");
    }
}
