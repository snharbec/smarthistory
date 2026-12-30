//! Every setting of the config file: how it is called, what it does, which
//! values it takes and on which page it is. `tests::offers_every_setting`
//! fails if the parser knows a key that is missing here.

use crate::tui::bindings::{ALL_ACTIONS, Action, KeyBindings, format_key_specs, parse_key_spec_opt};

/// A value and what it means.
pub(crate) type Choice = (&'static str, &'static str);

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Switch,
    Choice(&'static [Choice]),
    /// A whole number, or a word such as `auto`.
    Number { min: u64, max: u64, step: u64, word: Option<&'static str> },
    Text,
    /// Several words, which may be spread over several lines of the file.
    Words,
    Path,
    /// An existing file or folder; the parser ignores others.
    ExistingFile,
    ExistingFolder,
    /// Shown as dots.
    Secret,
    Color,
    Theme,
    Char,
    Keys(Action),
    /// Several values, one per line of the file.
    Lines,
    Group(&'static Group),
}

#[derive(Debug, Clone)]
pub(crate) struct Setting {
    pub key: String,
    pub label: String,
    pub about: String,
    pub default: String,
    pub kind: Kind,
    /// An environment variable that wins over the file.
    pub env: Option<&'static str>,
    /// Written as `"value"`, because spaces at its ends matter.
    pub quoted: bool,
    /// Starts a section of the page.
    pub heading: Option<&'static str>,
}

impl Setting {
    fn env(mut self, name: &'static str) -> Setting {
        self.env = Some(name);
        self
    }
    fn heading(mut self, title: &'static str) -> Setting {
        self.heading = Some(title);
        self
    }

    /// Whether a key in the file means this setting. Some have an older or
    /// second spelling.
    pub(crate) fn is(&self, key: &str) -> bool {
        same_key(&self.key, key)
    }

    /// The description of the current value, or else of the setting.
    pub(crate) fn about_value(&self, value: &str) -> &str {
        match self.kind {
            Kind::Choice(all) => all.iter().find(|(v, _)| v.eq_ignore_ascii_case(value)).map_or(&self.about, |(_, a)| a),
            _ => &self.about,
        }
    }

    /// Check a value that was typed and turn it into what the file needs.
    pub(crate) fn check(&self, typed: &str) -> Result<String, String> {
        let value = if self.quoted { typed } else { typed.trim() };
        if value.contains(char::is_control) {
            return Err("Control characters can't be saved".into());
        }
        let value = match self.kind {
            Kind::Switch => match value.to_ascii_lowercase().as_str() {
                "on" | "true" | "1" | "yes" => "on".into(),
                "off" | "false" | "0" | "no" => "off".into(),
                _ => return Err("Type on or off".into()),
            },
            Kind::Choice(all) => match all.iter().find(|(v, _)| v.eq_ignore_ascii_case(value)) {
                Some((v, _)) => v.to_string(),
                None => {
                    return Err(format!("Type one of {}", all.iter().map(|(v, _)| *v).collect::<Vec<_>>().join(", ")));
                }
            },
            Kind::Number { min, max, word, .. } => match (value.parse::<u64>(), word) {
                (Ok(n), _) if (min..=max).contains(&n) => n.to_string(),
                (_, Some(word)) if value.eq_ignore_ascii_case(word) => word.to_string(),
                (_, word) => {
                    let to = if max == u64::MAX { " or more".to_string() } else { format!(" to {max}") };
                    let or = word.map(|w| format!(", or {w}")).unwrap_or_default();
                    return Err(format!("Type a number, {min}{to}{or}"));
                }
            },
            Kind::Color => check_color(value)?,
            Kind::Char => {
                if value.chars().count() != 1 {
                    return Err("Type a single character".into());
                }
                value.to_string()
            }
            Kind::Keys(_) => check_keys(value)?,
            Kind::ExistingFile if !crate::expand_tilde(value).is_file() => return Err("No such file".into()),
            Kind::ExistingFolder if !crate::expand_tilde(value).is_dir() => return Err("No such folder".into()),
            _ => value.to_string(),
        };
        if self.key == "todo.line_option" && !value.contains("$LINE") {
            return Err("It needs $LINE where the line number goes".into());
        }
        if value.contains('#') && value != self.default {
            return Err("The config file can't hold a #, it starts a comment".into());
        }
        if (value.starts_with('"') || value.ends_with('"')) && !matches!(self.kind, Kind::Char) && self.trims_quotes() {
            return Err("It can't start or end with \", which is removed when the file is read".into());
        }
        Ok(value)
    }

    /// Whether the parser removes quotes around the value.
    pub(crate) fn trims_quotes(&self) -> bool {
        let first = self.key.split('.').next().unwrap_or_default();
        self.quoted
            || self.key == "rex.hosts"
            || ["session", "host", "browser", "project", "jiralabel", "weburl", "weburlgroup"].contains(&first)
    }
}

pub(crate) fn same_key(ours: &str, key: &str) -> bool {
    if ours == key {
        return true;
    }
    match ours.split_once('.') {
        Some(("tuicolor", field)) => {
            key.strip_prefix("tuicolor.").is_some_and(|k| k.replace('_', "").eq_ignore_ascii_case(&field.replace('_', "")))
        }
        Some(("prefix", name)) => key
            .strip_prefix("prefix.")
            .is_some_and(|k| k.eq_ignore_ascii_case(name) || (name == "segments" && k.eq_ignore_ascii_case("elements"))),
        Some(("theme", scheme)) => {
            key.strip_prefix("theme.").is_some_and(|k| k.eq_ignore_ascii_case(scheme))
                || key.strip_prefix("theme-") == Some(scheme)
        }
        _ => false,
    }
}

/// `#rrggbb` becomes `0xrrggbb`: in the file, `#` starts a comment.
fn check_color(value: &str) -> Result<String, String> {
    let lower = value.to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix('#').or_else(|| lower.strip_prefix("0x")) {
        if hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Ok(format!("0x{hex}"));
        }
    } else if COLORS.contains(&lower.as_str()) {
        return Ok(lower);
    }
    Err("Type a color such as #7aa2f7 or lightblue".into())
}

pub(crate) const COLORS: &[&str] = &[
    "black", "red", "green", "yellow", "blue", "magenta", "cyan", "gray", "darkgray", "lightred", "lightgreen",
    "lightyellow", "lightblue", "lightmagenta", "lightcyan", "white", "reset",
];

fn check_keys(value: &str) -> Result<String, String> {
    let mut specs = Vec::new();
    for part in value.split(',').map(str::trim).filter(|part| !part.is_empty()) {
        match parse_key_spec_opt(part)? {
            Some(spec) if specs.contains(&spec) => {}
            Some(spec) => specs.push(spec),
            None => return Ok("none".into()),
        }
    }
    if specs.is_empty() { Err("Type a key such as C-r, M-x or F5".into()) } else { Ok(format_key_specs(&specs)) }
}

/// Settings that exist once per name: `session.<name>.dir`.
#[derive(Debug, PartialEq)]
pub(crate) struct Group {
    pub prefix: &'static str,
    /// What one of them is called.
    pub one: &'static str,
    /// Asks for the name of a new one.
    pub ask: &'static str,
    pub fields: &'static [Field],
    pub file: Source,
    /// The name is free text and saved as the value of the first field. The
    /// one in the key is made from it.
    pub titled: bool,
}

/// `suffix` follows the name in the key.
#[derive(Debug, PartialEq)]
pub(crate) struct Field {
    pub suffix: &'static str,
    pub label: &'static str,
    pub about: &'static str,
    pub kind: Kind,
    pub default: &'static str,
    pub quoted: bool,
}

/// The file for new entries. Existing ones are changed where they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Main,
    Hosts,
    Sessions,
}

impl Group {
    /// The name in a key and the suffix after it.
    pub(crate) fn split<'a>(&self, key: &'a str) -> Option<(&'a str, &'a str)> {
        let rest = key.strip_prefix(self.prefix)?.strip_prefix('.')?;
        // `project.idlethreshold` is a setting of its own.
        if rest.is_empty() || (self.prefix == "project" && !rest.contains('.')) {
            return None;
        }
        // With nothing after the name, a dot belongs to it.
        let plain = self.fields.len() == 1 && self.fields[0].suffix.is_empty();
        match rest.find('.').filter(|_| !plain) {
            Some(at) => Some((&rest[..at], &rest[at..])),
            None => Some((rest, "")),
        }
    }

    pub(crate) fn setting(&self, name: &str, field: &Field) -> Setting {
        Setting {
            key: format!("{}.{name}{}", self.prefix, field.suffix),
            label: if self.fields.len() == 1 { name.to_string() } else { field.label.to_string() },
            about: field.about.to_string(),
            default: field.default.to_string(),
            kind: field.kind,
            env: None,
            quoted: field.quoted,
            heading: None,
        }
    }

    pub(crate) fn check_name(&self, name: &str) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Type a name".into());
        }
        if name.contains(['#', '"']) || name.contains(char::is_control) || (!self.titled && name.contains('=')) {
            return Err("It can't contain #, \" or =".into());
        }
        if self.titled {
            return Ok(name.to_string());
        }
        let plain = self.fields[0].suffix.is_empty();
        if name.contains(char::is_whitespace) || (!plain && name.contains('.')) {
            return Err(if plain { "It can't contain spaces".into() } else { "It can't contain spaces or dots".into() });
        }
        if self.prefix == "browser" && name.parse::<usize>().is_err() {
            return Err("Type a number".into());
        }
        if self.prefix == "jira.search" {
            let word = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !word || ["me", "today", "week", "month"].contains(&name.to_ascii_lowercase().as_str()) {
                return Err("Use letters, digits and _, but not me, today, week or month".into());
            }
        }
        Ok(name.to_string())
    }
}

const fn field(suffix: &'static str, label: &'static str, about: &'static str, kind: Kind) -> Field {
    Field { suffix, label, about, kind, default: "", quoted: false }
}
const fn quoted(suffix: &'static str, label: &'static str, about: &'static str, kind: Kind) -> Field {
    Field { suffix, label, about, kind, default: "", quoted: true }
}

static CAPTURE: Group = Group {
    prefix: "capturelines",
    one: "command",
    ask: "Command",
    fields: &[field("", "Lines", "Lines kept for this command", Kind::Number {
        min: 1,
        max: u64::MAX,
        step: 10,
        word: Some("ALL"),
    })],
    file: Source::Main,
    titled: false,
};
static SMART_OPEN: Group = Group {
    prefix: "smart-open",
    one: "file type",
    ask: "File extension, or default",
    fields: &[field("", "Command", "Opens files of this type", Kind::Text)],
    file: Source::Main,
    titled: false,
};
static JIRA: Group = Group {
    prefix: "jira.search",
    one: "search",
    ask: "Name, used as @name",
    fields: &[field("", "JQL", "The JQL that @name stands for", Kind::Text)],
    file: Source::Main,
    titled: false,
};
static SESSIONS: Group = Group {
    prefix: "session",
    one: "session",
    ask: "Name",
    fields: &[
        quoted("", "Name", "Shown in the pane list", Kind::Text),
        quoted(".dir", "Folder", "Where the session starts", Kind::Path),
        quoted(".exec", "Command", "Runs when the session is created", Kind::Text),
        quoted(".shortcut", "Shortcut", "Opens the session without Enter when typed in the pane list", Kind::Text),
        quoted(".startup_command", "Startup", "Accepted, but not used yet", Kind::Text),
    ],
    file: Source::Sessions,
    titled: true,
};
static HOSTS: Group = Group {
    prefix: "host",
    one: "host",
    ask: "Name",
    fields: &[
        quoted("", "Name", "Shown in the pane list", Kind::Text),
        quoted(".host", "Host", "ssh alias, host name or address to connect to", Kind::Text),
        quoted(".hostname", "Address", "The real host name, if it isn't the one above", Kind::Text),
        quoted(".user", "User", "The user to log in as", Kind::Text),
        quoted(".port", "Port", "The ssh port", Kind::Number { min: 1, max: 65535, step: 1, word: None }),
        quoted(".identity", "Key file", "The private key for ssh", Kind::Path),
        quoted(".dir", "Folder", "Where the session starts on the host", Kind::Text),
        quoted(".exec", "Command", "Runs on the host after changing to the folder", Kind::Text),
    ],
    file: Source::Hosts,
    titled: true,
};
static BROWSERS: Group = Group {
    prefix: "browser",
    one: "browser",
    ask: "Number",
    fields: &[
        field(
            ".type",
            "Browser",
            "Whose bookmarks and history to read",
            Kind::Choice(&[
                ("chrome", "Reads Chrome's bookmarks and history"),
                ("firefox", "Reads Firefox's bookmarks and history"),
                ("safari", "Reads Safari's bookmarks and history"),
            ]),
        ),
        field(".profile", "Profile", "The profile's folder, if not the usual one", Kind::Path),
    ],
    file: Source::Main,
    titled: false,
};
static PROJECTS: Group = Group {
    prefix: "project",
    one: "project",
    ask: "Name, as in its note",
    fields: &[
        quoted(".dir", "Folder", "Commands run below it count for the project", Kind::Path),
        Field {
            default: "off",
            ..field(".sticky", "Sticky", "Stays the current project after you leave the folder", Kind::Switch)
        },
    ],
    file: Source::Main,
    titled: false,
};
static JIRA_LABELS: Group = Group {
    prefix: "jiralabel",
    one: "label",
    ask: "Project",
    fields: &[quoted(".match", "Label", "Issues with this label count for the project", Kind::Text)],
    file: Source::Main,
    titled: false,
};
static WEB_URLS: Group = Group {
    prefix: "weburl",
    one: "address",
    ask: "Project",
    fields: &[quoted(".match", "Address", "Sites whose address contains this count for the project", Kind::Text)],
    file: Source::Main,
    titled: false,
};
static WEB_GROUPS: Group = Group {
    prefix: "weburlgroup",
    one: "group",
    ask: "Name",
    fields: &[
        quoted(".match", "Address", "Sites whose address contains this are shown together", Kind::Text),
        quoted(".label", "Label", "The name of the group in reports", Kind::Text),
    ],
    file: Source::Main,
    titled: false,
};
#[cfg(test)]
pub(crate) static GROUPS: &[&Group] = &[
    &CAPTURE, &SMART_OPEN, &JIRA, &SESSIONS, &HOSTS, &BROWSERS, &PROJECTS, &JIRA_LABELS, &WEB_URLS, &WEB_GROUPS,
];

/// What a page shows below its settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Preview {
    None,
    List,
    Theme,
}

#[derive(Debug)]
pub(crate) struct Page {
    pub title: &'static str,
    /// The settings that sum the page up.
    pub summary: &'static [&'static str],
    pub preview: Preview,
    pub settings: Vec<Setting>,
}

fn setting(key: &str, label: &str, about: &str, default: &str, kind: Kind) -> Setting {
    Setting {
        key: key.into(),
        label: label.into(),
        about: about.into(),
        default: default.into(),
        kind,
        env: None,
        quoted: false,
        heading: None,
    }
}
fn switch(key: &str, label: &str, about: &str, default: bool) -> Setting {
    setting(key, label, about, if default { "on" } else { "off" }, Kind::Switch)
}
/// The first value is the default.
fn choice(key: &str, label: &str, about: &str, all: &'static [Choice]) -> Setting {
    setting(key, label, about, all[0].0, Kind::Choice(all))
}
fn number(key: &str, label: &str, about: &str, default: &str, min: u64, step: u64) -> Setting {
    setting(key, label, about, default, Kind::Number { min, max: u64::MAX, step, word: None })
}
fn text(key: &str, label: &str, about: &str, default: &str) -> Setting {
    setting(key, label, about, default, Kind::Text)
}
fn group(label: &str, about: &str, group: &'static Group) -> Setting {
    setting(group.prefix, label, about, "", Kind::Group(group))
}

pub(crate) fn pages() -> Vec<Page> {
    vec![
        Page {
            title: "Dropdown",
            summary: &["dropdown.enabled", "dropdown.look", "dropdown.icons", "dropdown.limit"],
            preview: Preview::List,
            settings: vec![
                switch("dropdown.enabled", "Live list", "Shows matching commands while you type (zsh)", false),
                choice("dropdown.look", "Look", "How the list is drawn", &[
                    ("box", "A plain box around the list"),
                    ("plain", "No frame"),
                    ("card", "A frame with title and position"),
                ]),
                choice("dropdown.boxchars", "Lines", "The characters frames are drawn with", &[
                    ("ascii", "Frames made of + - |, for any font"),
                    ("unicode", "Rounded frames"),
                ]),
                choice("dropdown.icons", "Icons", "The icon before each row, not in the box look", &[
                    ("ascii", "Simple characters"),
                    ("unicode", "Unicode symbols"),
                    ("nerd", "Needs a Nerd Font"),
                    ("none", "No icons"),
                ]),
                choice("dropdown.panel", "Panel", "The background of the list, not in the box look", &[
                    ("none", "No background"),
                    ("tint", "Tinted, for themes with an RGB background"),
                ]),
                switch("dropdown.hints", "Footer", "Shows the keys below the list, not in the box look", false),
                setting("dropdown.limit", "Rows", "The most rows to show, or auto to fit the terminal", "6", Kind::Number {
                    min: 1,
                    max: u64::MAX,
                    step: 1,
                    word: Some("auto"),
                }),
                switch("dropdown.highlight", "Highlight", "Colors the commands, needs bat", false),
                number("dropdown.minchars", "Starts after", "Characters to type before the list opens", "1", 0, 1),
                choice("dropdown.matchmode", "Match", "Which commands match, Alt-T switches", &[
                    ("prefix", "Commands that start with what you typed"),
                    ("substring", "Commands that contain what you typed"),
                ]),
                switch("dropdown.predict", "Next command", "Suggests what usually follows on an empty line", false),
                choice("dropdown.historyposition", "Up/Down box", "Where the list of Up and Down opens", &[
                    ("below", "Opens below the prompt"),
                    ("above", "Opens above the prompt"),
                ]),
            ],
        },
        Page {
            title: "Completion",
            summary: &["complete.enabled", "autosuggest.enabled", "globcomplete.enabled", "commentexpand.enabled"],
            preview: Preview::None,
            settings: vec![
                switch(
                    "complete.enabled",
                    "Arguments",
                    "Suggests subcommands, options and values in the live list",
                    false,
                ),
                switch("complete.live", "Live values", "Runs git and others to suggest branches and the like", true),
                switch("complete.learn", "Usual ones first", "Sorts arguments by how often your history has them", true),
                number("complete.history", "History rows", "Commands from history above the arguments", "3", 0, 1),
                switch("autosuggest.enabled", "Ghost text", "Shows the rest of the newest match after the cursor", false),
                switch("globcomplete.enabled", "File patterns", "Tab after *.rs picks a file in the TUI", false),
                switch("commentexpand.enabled", "Comments", "A comment and a space become the command it is on", false),
            ],
        },
        Page {
            title: "Theme",
            summary: &["theme.dark", "theme.light", "tuicolor.*"],
            preview: Preview::Theme,
            settings: [
                setting("theme.dark", "Dark theme", "Used in a dark terminal", "", Kind::Theme),
                setting("theme.light", "Light theme", "Used in a light terminal", "", Kind::Theme),
            ]
            .into_iter()
            .chain(COLOR_SLOTS.iter().enumerate().map(|(i, (slot, label, about))| {
                let color = setting(&format!("tuicolor.{slot}"), label, about, "", Kind::Color);
                if i == 0 { color.heading("Colors instead of the theme's") } else { color }
            }))
            .collect(),
        },
        Page {
            title: "TUI",
            summary: &["initialmode", "panes.layout", "tui.highlight"],
            preview: Preview::None,
            settings: vec![
                choice("initialmode", "Starts with", "Which history the TUI shows first", &[
                    ("SESS", "The history of this shell"),
                    ("DIR", "The history of this folder"),
                    ("GLOBAL", "The whole history"),
                ])
                .env("SMARTHISTORY_TUI_MODE"),
                choice("zsh.mode", "Up/Down", "Which history Up and Down use in a new zsh", &[
                    ("sess", "The history of this shell"),
                    ("dir", "The history of this folder"),
                    ("global", "The whole history"),
                ]),
                switch("duplicatefilter", "No repeats", "Lists each command once", true),
                choice("panes.layout", "Details", "Where the details of a row are", &[
                    ("bottom", "Below the list"),
                    ("right", "To the right of the list"),
                ]),
                switch("tui.highlight", "Highlight", "Colors the commands, needs bat", false),
                choice("tui.glyphs", "Symbols", "The characters the TUI is drawn with", &[
                    ("unicode", "Lines and symbols"),
                    ("ascii", "Plain characters, for any font"),
                ]),
            ],
        },
        Page {
            title: "Keys",
            summary: &["key.*"],
            preview: Preview::None,
            settings: key_settings(),
        },
        Page {
            title: "Prefixes",
            summary: &["prefix.*"],
            preview: Preview::None,
            settings: PREFIXES
                .iter()
                .map(|(name, label, default, about)| {
                    setting(&format!("prefix.{name}"), label, about, default, Kind::Char)
                })
                .collect(),
        },
        Page {
            title: "Capture",
            summary: &["capturelines", "shellintegration.osc133"],
            preview: Preview::None,
            settings: vec![
                setting("capturelines", "Lines", "Lines of output kept per command, or ALL", "20", Kind::Number {
                    min: 1,
                    max: u64::MAX,
                    step: 10,
                    word: Some("ALL"),
                }),
                group("Per command", "Commands with their own number of lines", &CAPTURE),
                setting(
                    "history.ignore",
                    "Not recorded",
                    "Commands to leave out of the history, such as *password=*",
                    "",
                    Kind::Lines,
                ),
                text("ignorecapture", "Never", "Commands whose output isn't kept", &crate::DEFAULT_NO_CAPTURE.join(" ")),
                text(
                    "fileviewcommands",
                    "File viewers",
                    "Commands whose file counts as viewed",
                    &crate::DEFAULT_FILE_VIEW_COMMANDS.join(" "),
                ),
                setting(
                    "tmuxpaneoutputdir",
                    "Pane logs",
                    "Where tmux writes the output of each pane",
                    "~/.cache/tmux-history",
                    Kind::Path,
                ),
                switch(
                    "shellintegration.osc133",
                    "Prompt marks",
                    "Tells the terminal where commands and their output start",
                    true,
                ),
            ],
        },
        Page {
            title: "Multiplexer",
            summary: &["multiplexer", "session", "host"],
            preview: Preview::None,
            settings: vec![
                choice("multiplexer", "Multiplexer", "Where sessions and panes are", &[
                    ("tmux", "Sessions and panes of tmux"),
                    ("herdr", "Workspaces of herdr"),
                    ("rex", "Sessions of Rex"),
                ])
                .env("SMARTHISTORY_MULTIPLEXER"),
                text("rex.hosts", "Rex hosts", "Other hosts to list: off, all, or labels with commas", "off")
                    .env("SMARTHISTORY_REX_HOSTS"),
                group("Sessions", "Named sessions in the pane list", &SESSIONS),
                group("Hosts", "ssh hosts in the pane list", &HOSTS),
                Setting {
                    quoted: true,
                    ..text("panes.shortcutprefix", "Shortcut key", "Typed after * to pick a session by its shortcut", " ")
                },
                setting("sessiondirs", "Folders", "Always listed with all folders below them", "", Kind::Lines),
                setting("homemap", "Home paths", "Other paths of your home folder, shown as ~", "", Kind::Lines),
            ],
        },
        Page {
            title: "Notes & files",
            summary: &["notes.dir", "smart-open"],
            preview: Preview::None,
            settings: vec![
                setting("notes.dir", "Notes", "The folder with your notes", "", Kind::ExistingFolder).env("NOTE_SEARCH_DIR"),
                setting("notes.database", "Database", "The database of note_search", "", Kind::ExistingFile)
                    .env("NOTE_SEARCH_DATABASE"),
                number("segments.minwords", "Section words", "Hides sections of notes with fewer words", "5", 0, 1),
                text("todo.line_option", "Todo editor", "How the editor is told the line, as $LINE", "+$LINE"),
                setting("files.ignore", "Skipped", "File and folder names to leave out", "", Kind::Words),
                group("Open with", "The command for each type of file", &SMART_OPEN),
            ],
        },
        Page {
            title: "Services",
            summary: &["ollama.model", "paperless.url", "jira.search"],
            preview: Preview::None,
            settings: vec![
                text("ollama.url", "Ollama", "The address of ollama, needs a model too", ""),
                text("ollama.model", "Model", "The model for commands and questions", ""),
                text("paperless.url", "Paperless", "The address of Paperless-ngx, needs a token too", ""),
                setting("paperless.token", "Token", "The API token of Paperless-ngx", "", Kind::Secret),
                group("Jira searches", "Your own names for JQL. The server is set with JIRA_SERVER", &JIRA),
                group("Browsers", "Which profiles to read, all if there are none", &BROWSERS),
            ],
        },
        Page {
            title: "Projects",
            summary: &["project", "worktree.basedir"],
            preview: Preview::None,
            settings: vec![
                group("Projects", "Folders whose time is tracked", &PROJECTS),
                number("project.idlethreshold", "Idle after", "Seconds without a command until tracking stops", "1800", 1, 60),
                switch("prompt.project", "In the prompt", "Sets $SMARTHISTORY_PROJECT for your prompt", false),
                group("Jira labels", "Which label belongs to which project", &JIRA_LABELS),
                group("Web addresses", "Which site belongs to which project", &WEB_URLS),
                group("Web groups", "Sites shown together in reports", &WEB_GROUPS),
                setting("worktree.basedir", "Worktrees", "Where new git worktrees go, asks if empty", "", Kind::Path),
                text("worktree.defaultbranch", "Base branch", "What new branches start from, found by itself if empty", ""),
            ],
        },
        Page {
            title: "Background",
            summary: &["shellserver.enabled", "daemon.enabled"],
            preview: Preview::None,
            settings: vec![
                switch("shellserver.enabled", "Shell server", "Answers the shell faster than a new process", true),
                switch("shellserver.monitor", "Watch panes", "Keeps the state of the multiplexer up to date", true),
                number("shellserver.monitor.interval", "Watch every", "Milliseconds between two looks", "2000", 250, 250),
                setting("sync.hosts", "Sync with", "Machines to exchange history with, as given to ssh", "", Kind::Words)
                    .heading("Sync"),
                setting("sync.interval", "Sync every", "Minutes between automatic syncs, or off", "off", Kind::Number {
                    min: 1,
                    max: u64::MAX,
                    step: 5,
                    word: Some("off"),
                }),
                text("sync.remotecommand", "Remote command", "How to run smarthistory there, such as a full path", "smarthistory"),
                switch("daemon.enabled", "File watcher", "Lets smarthistory daemon record changed files", true)
                    .heading("File watcher"),
                setting("daemon.watch", "Folders", "Folders to watch, those of your projects if empty", "", Kind::Words),
                setting("daemon.ignore-dirs", "Skip folders", "Folder names to skip, besides the usual ones", "", Kind::Words),
                setting("daemon.ignore-files", "Skip files", "File patterns to skip, such as *.tmp", "", Kind::Words),
                text("daemon.events", "Events", "What to record, with commas", "created,modified,deleted"),
                number("daemon.debounce-ms", "Settle time", "Milliseconds in which changes count as one", "500", 1, 100),
                number("daemon.merge-window-ms", "Replace time", "Milliseconds to wait whether a deleted file returns", "1000", 0, 100),
                text("serve.host", "Address", "Where smarthistory serve listens. It has no login!", "127.0.0.1")
                    .heading("Web dashboard"),
                setting("serve.port", "Port", "The port of smarthistory serve", "4590", Kind::Number {
                    min: 1,
                    max: 65535,
                    step: 1,
                    word: None,
                }),
            ],
        },
    ]
}

const COLOR_SLOTS: &[(&str, &str, &str)] = &[
    ("bg", "Background", "The background of the TUI"),
    ("fg", "Text", "Normal text"),
    ("accent", "Accent", "Frames, the focused input and the mode"),
    ("success", "Success", "Commands that worked"),
    ("error", "Error", "Commands that failed"),
    ("warning", "Warning", "Warnings"),
    ("dim", "Quiet", "Times and other secondary text"),
    ("dimmer", "Quieter", "Old ages and rule labels"),
    ("highlight", "Marker", "The bar left of the selected row"),
    ("info", "Info", "The badge of the output search"),
    ("selection", "Selection", "The background of the selected row"),
    ("badge_fg", "Badge text", "Text on colored badges"),
    ("list_bg", "List", "The background of the list"),
    ("details_bg", "Details", "The background of the details"),
    ("input_bg", "Input", "The background of the input"),
    ("status_bg", "Status bar", "The background of the status bar"),
    ("agentwaiting", "Agent waiting", "Panes where an AI agent waits for you"),
];

/// Name, label, default and description.
const PREFIXES: &[(&str, &str, &str, &str)] = &[
    ("output", "Output", "+", "Searches the output of commands"),
    ("llm", "Command help", "=", "Turns a description into a command"),
    ("question", "Question", "?", "Asks the model anything"),
    ("notes", "Notes", "@", "Searches your notes"),
    ("todo", "Todos", "!", "Lists open todos in your notes"),
    ("directories", "Folders", "#", "Lists folders you worked in"),
    ("panes", "Panes", "*", "Lists sessions and panes"),
    ("files", "Files", "/", "Finds files"),
    ("tags", "Tags", "$", "Searches ctags symbols"),
    ("ag", "File contents", ",", "Searches in files with ag"),
    ("codegraph", "Code graph", "&", "Searches code symbols"),
    ("jira", "Jira", "-", "Searches Jira issues"),
    ("segments", "Sections", ":", "Searches sections of notes"),
    ("similar", "Similar", "\"", "Finds sections with a similar meaning"),
    ("paperless", "Paperless", "<", "Searches Paperless-ngx documents"),
    ("browser", "Browser", "^", "Searches bookmarks and browser history"),
    ("zoxide", "Zoxide", "~", "Lists zoxide's folders"),
    ("processes", "Processes", "%", "Lists processes to stop"),
    ("pass", "Passwords", ")", "Searches the password store"),
    ("project", "Projects", ".", "Picks the current project"),
    ("worktree", "Worktrees", ";", "Switches git worktrees"),
    ("source", "Repositories", "|", "Lists folders with source code"),
    ("meta", "All prefixes", "'", "Picks one of these by name"),
];

fn key_settings() -> Vec<Setting> {
    let mut groups: Vec<(&'static str, Vec<Action>)> = Vec::new();
    for action in ALL_ACTIONS {
        match groups.iter_mut().find(|(category, _)| *category == action.category()) {
            Some((_, actions)) => actions.push(*action),
            None => groups.push((action.category(), vec![*action])),
        }
    }
    let defaults = KeyBindings::defaults();
    let mut out = Vec::new();
    for (category, actions) in groups {
        for (i, action) in actions.iter().enumerate() {
            let default = match defaults.specs(*action) {
                [] => "none".to_string(),
                specs => format_key_specs(specs),
            };
            let key = format!("key.{}", action.config_key());
            let row = setting(&key, action.display_name(), "", &default, Kind::Keys(*action));
            out.push(if i == 0 { row.heading(category) } else { row });
        }
    }
    out
}
