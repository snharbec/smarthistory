// Theme subsystem: registry of 74 built-in palettes plus the
// runtime palette plumbing (resolve_color, Palette, install_palette).

use crate::Config;
use crate::tui::theme::palette_storage::PALETTE;
use ratatui::style::Color;

#[derive(Debug, Default, PartialEq, Eq, Clone, Copy, Hash)]
pub enum SelectedTheme {
    /// Manually-configured palette (built-in defaults if no config).
    #[default]
    None,
    /// One of the built-in themes.
    Builtin(BuiltinTheme),
}

/// The active color scheme, light or dark. Used by the
/// `theme.light=` / `theme.dark=` config keys (which let
/// the user pick a separate built-in theme for each
/// scheme) and persisted across TUI invocations in the
/// session file's `colorscheme=` line so
/// `Action::ToggleColorScheme` sticks between launches.
///
/// The default is `Dark`: the historical smarthistory
/// look, the default of every built-in theme, and the
/// scheme of the most common modern terminal (wezterm /
/// kitty / alacritty / gnome-terminal / iTerm2 all
/// default to dark). Users with a light terminal can
/// either set `theme.light=<slug>` in the config file
/// (the loader then picks it up), toggle to `Light` with
/// `Action::ToggleColorScheme`, or pick a theme from the
/// in-TUI picker, which writes the active scheme's slot
/// on commit.
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy, Hash)]
pub enum ColorScheme {
    Light,
    #[default]
    Dark,
}

impl ColorScheme {
    /// The lowercased ASCII label used in the config
    /// file (`theme.light=...` / `theme.dark=...`), the
    /// session file's `colorscheme=` line, and in status
    /// messages / theme-picker hints.
    pub fn label(self) -> &'static str {
        match self {
            ColorScheme::Light => "light",
            ColorScheme::Dark => "dark",
        }
    }

    /// Parse a session-file or config-file scheme value
    /// (case-insensitive `"light"` / `"dark"`). Returns
    /// `None` for anything else so a hand-edited file
    /// with a garbled value can't wedge the TUI on
    /// startup.
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "light" => Some(ColorScheme::Light),
            "dark" => Some(ColorScheme::Dark),
            _ => None,
        }
    }

    /// The opposite scheme. Used by the theme picker to
    /// compute the "this is the OTHER slot's value"
    /// when the user commits a new theme — we want to
    /// know the current state of the dark slot while
    /// the user is editing the light slot, so the
    /// picker can show "you're about to change
    /// the LIGHT theme; the DARK theme is currently
    /// gruvbox-light".
    pub fn other(self) -> ColorScheme {
        match self {
            ColorScheme::Light => ColorScheme::Dark,
            ColorScheme::Dark => ColorScheme::Light,
        }
    }
}

/// Every built-in theme smarthistory knows about. The upstream
/// variants come from `ratatui-themes`; the rest live in this
/// crate so users get a wider palette out of the box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuiltinTheme {
    // --- Upstream themes (from `ratatui-themes`) ---
    Dracula,
    OneDarkPro,
    Nord,
    CatppuccinMocha,
    CatppuccinLatte,
    GruvboxDark,
    GruvboxLight,
    TokyoNight,
    SolarizedDark,
    SolarizedLight,
    MonokaiPro,
    RosePine,
    Kanagawa,
    Everforest,
    Cyberpunk,
    // --- smarthistory hand-curated themes ---
    /// Doom Emacs' `doom-one` theme: deep blues on a near-black
    /// background, popular among Doom users.
    DoomOne,
    /// Doom Emacs' `doom-solarized-light` theme: warm cream
    /// background with the classic Solarized accent palette.
    DoomSolarizedLight,
    /// Minimalist theme with no decoration — just black, white,
    /// and one accent color. Useful for accessibility or
    /// recording demos where color noise is distracting.
    Plain,
    /// Leuven theme: a warm, paper-like light theme with sepia
    /// accents inspired by academic reading.
    Leuven,
    /// Google Material Design 3-inspired dark theme: deep purple
    /// accents on a near-black background.
    MaterialDark,
    /// Google Material Design 3-inspired light theme: purple
    /// accents on a soft off-white background.
    MaterialLight,

    // --- additional curated themes (user-requested) ---
    CatppuccinFrappe,
    CatppuccinMacchiato,
    DraculaSoft,
    EverforestLight,
    GithubDark,
    GithubDarkDefault,
    GithubDarkDimmed,
    GithubDarkHighContrast,
    GithubLight,
    GithubLightDefault,
    GithubLightHighContrast,
    GruvboxDarkHard,
    GruvboxDarkSoft,
    GruvboxLightHard,
    GruvboxLightSoft,
    AyuDark,
    AyuLight,
    AyuMirage,
    RosePineDawn,
    RosePineMoon,
    NightOwl,
    NightOwlLight,
    Synthwave84,
    MaterialTheme,
    MaterialThemeDarker,
    MaterialThemeLighter,
    MaterialThemeOcean,
    MaterialThemePalenight,
    VitesseBlack,
    VitesseDark,
    VitesseLight,
    Monokai,
    OneLight,
    DarkPlus,
    LightPlus,
    Horizon,
    HorizonBright,
    Laserwave,
    Houston,
    /// `luna.nvim` (github.com/WTFox/luna.nvim): a low-saturation
    /// near-black dark theme built around four accent hues (blue,
    /// orange, purple, green) plus a warm "signal" tone for
    /// non-syntax UI cues.
    Luna,
    Andromeeda,
    AuroraX,
    KanagawaDragon,
    KanagawaLotus,
    Plastic,
    Poimandres,
    Red,
    SlackDark,
    SlackOchin,
    SnazzyLight,
    Vesper,
    MinDark,
    MinLight,
}

impl BuiltinTheme {
    /// The 15 upstream themes, in the canonical
    /// `ratatui-themes::ThemeName::all()` order. Listed first so
    /// existing session files keep working unchanged.
    pub fn upstream() -> &'static [BuiltinTheme] {
        &[
            BuiltinTheme::Dracula,
            BuiltinTheme::OneDarkPro,
            BuiltinTheme::Nord,
            BuiltinTheme::CatppuccinMocha,
            BuiltinTheme::CatppuccinLatte,
            BuiltinTheme::GruvboxDark,
            BuiltinTheme::GruvboxLight,
            BuiltinTheme::TokyoNight,
            BuiltinTheme::SolarizedDark,
            BuiltinTheme::SolarizedLight,
            BuiltinTheme::MonokaiPro,
            BuiltinTheme::RosePine,
            BuiltinTheme::Kanagawa,
            BuiltinTheme::Everforest,
            BuiltinTheme::Cyberpunk,
        ]
    }

    /// The hand-curated themes shipped with smarthistory. Listed
    /// after the upstream ones so they appear in the theme picker
    /// in the same order as in `all()`.
    pub fn curated() -> &'static [BuiltinTheme] {
        &[
            BuiltinTheme::Andromeeda,
            BuiltinTheme::AuroraX,
            BuiltinTheme::AyuDark,
            BuiltinTheme::AyuLight,
            BuiltinTheme::AyuMirage,
            BuiltinTheme::CatppuccinFrappe,
            BuiltinTheme::CatppuccinMacchiato,
            BuiltinTheme::DarkPlus,
            BuiltinTheme::DoomOne,
            BuiltinTheme::DoomSolarizedLight,
            BuiltinTheme::DraculaSoft,
            BuiltinTheme::EverforestLight,
            BuiltinTheme::GithubDark,
            BuiltinTheme::GithubDarkDefault,
            BuiltinTheme::GithubDarkDimmed,
            BuiltinTheme::GithubDarkHighContrast,
            BuiltinTheme::GithubLight,
            BuiltinTheme::GithubLightDefault,
            BuiltinTheme::GithubLightHighContrast,
            BuiltinTheme::GruvboxDarkHard,
            BuiltinTheme::GruvboxDarkSoft,
            BuiltinTheme::GruvboxLightHard,
            BuiltinTheme::GruvboxLightSoft,
            BuiltinTheme::Horizon,
            BuiltinTheme::HorizonBright,
            BuiltinTheme::Houston,
            BuiltinTheme::KanagawaDragon,
            BuiltinTheme::KanagawaLotus,
            BuiltinTheme::Laserwave,
            BuiltinTheme::Leuven,
            BuiltinTheme::LightPlus,
            BuiltinTheme::Luna,
            BuiltinTheme::MaterialDark,
            BuiltinTheme::MaterialLight,
            BuiltinTheme::MaterialTheme,
            BuiltinTheme::MaterialThemeDarker,
            BuiltinTheme::MaterialThemeLighter,
            BuiltinTheme::MaterialThemeOcean,
            BuiltinTheme::MaterialThemePalenight,
            BuiltinTheme::MinDark,
            BuiltinTheme::MinLight,
            BuiltinTheme::Monokai,
            BuiltinTheme::NightOwl,
            BuiltinTheme::NightOwlLight,
            BuiltinTheme::OneLight,
            BuiltinTheme::Plain,
            BuiltinTheme::Plastic,
            BuiltinTheme::Poimandres,
            BuiltinTheme::Red,
            BuiltinTheme::RosePineDawn,
            BuiltinTheme::RosePineMoon,
            BuiltinTheme::SlackDark,
            BuiltinTheme::SlackOchin,
            BuiltinTheme::SnazzyLight,
            BuiltinTheme::Synthwave84,
            BuiltinTheme::Vesper,
            BuiltinTheme::VitesseBlack,
            BuiltinTheme::VitesseDark,
            BuiltinTheme::VitesseLight,
        ]
    }

    /// Every theme, upstream first then curated. Returned as a
    /// `Vec` so callers can iterate without thinking about
    /// slices-of-slices.
    pub fn all() -> Vec<BuiltinTheme> {
        let mut out = Vec::with_capacity(Self::upstream().len() + Self::curated().len());
        out.extend_from_slice(Self::upstream());
        out.extend_from_slice(Self::curated());
        out
    }

    /// Map back to the corresponding `ratatui-themes::ThemeName`
    /// for the upstream subset. Returns `None` for the curated
    /// themes — they don't exist upstream and fall back to
    /// `Self::curated_palette()`.
    fn as_upstream(self) -> Option<ratatui_themes::ThemeName> {
        match self {
            BuiltinTheme::Dracula => Some(ratatui_themes::ThemeName::Dracula),
            BuiltinTheme::OneDarkPro => Some(ratatui_themes::ThemeName::OneDarkPro),
            BuiltinTheme::Nord => Some(ratatui_themes::ThemeName::Nord),
            BuiltinTheme::CatppuccinMocha => Some(ratatui_themes::ThemeName::CatppuccinMocha),
            BuiltinTheme::CatppuccinLatte => Some(ratatui_themes::ThemeName::CatppuccinLatte),
            BuiltinTheme::GruvboxDark => Some(ratatui_themes::ThemeName::GruvboxDark),
            BuiltinTheme::GruvboxLight => Some(ratatui_themes::ThemeName::GruvboxLight),
            BuiltinTheme::TokyoNight => Some(ratatui_themes::ThemeName::TokyoNight),
            BuiltinTheme::SolarizedDark => Some(ratatui_themes::ThemeName::SolarizedDark),
            BuiltinTheme::SolarizedLight => Some(ratatui_themes::ThemeName::SolarizedLight),
            BuiltinTheme::MonokaiPro => Some(ratatui_themes::ThemeName::MonokaiPro),
            BuiltinTheme::RosePine => Some(ratatui_themes::ThemeName::RosePine),
            BuiltinTheme::Kanagawa => Some(ratatui_themes::ThemeName::Kanagawa),
            BuiltinTheme::Everforest => Some(ratatui_themes::ThemeName::Everforest),
            BuiltinTheme::Cyberpunk => Some(ratatui_themes::ThemeName::Cyberpunk),
            BuiltinTheme::DoomOne
            | BuiltinTheme::DoomSolarizedLight
            | BuiltinTheme::Plain
            | BuiltinTheme::Leuven
            | BuiltinTheme::MaterialDark
            | BuiltinTheme::MaterialLight
            | BuiltinTheme::CatppuccinFrappe
            | BuiltinTheme::CatppuccinMacchiato
            | BuiltinTheme::DraculaSoft
            | BuiltinTheme::EverforestLight
            | BuiltinTheme::GithubDark
            | BuiltinTheme::GithubDarkDefault
            | BuiltinTheme::GithubDarkDimmed
            | BuiltinTheme::GithubDarkHighContrast
            | BuiltinTheme::GithubLight
            | BuiltinTheme::GithubLightDefault
            | BuiltinTheme::GithubLightHighContrast
            | BuiltinTheme::GruvboxDarkHard
            | BuiltinTheme::GruvboxDarkSoft
            | BuiltinTheme::GruvboxLightHard
            | BuiltinTheme::GruvboxLightSoft
            | BuiltinTheme::AyuDark
            | BuiltinTheme::AyuLight
            | BuiltinTheme::AyuMirage
            | BuiltinTheme::RosePineDawn
            | BuiltinTheme::RosePineMoon
            | BuiltinTheme::NightOwl
            | BuiltinTheme::NightOwlLight
            | BuiltinTheme::Synthwave84
            | BuiltinTheme::MaterialTheme
            | BuiltinTheme::MaterialThemeDarker
            | BuiltinTheme::MaterialThemeLighter
            | BuiltinTheme::MaterialThemeOcean
            | BuiltinTheme::MaterialThemePalenight
            | BuiltinTheme::VitesseBlack
            | BuiltinTheme::VitesseDark
            | BuiltinTheme::VitesseLight
            | BuiltinTheme::Monokai
            | BuiltinTheme::OneLight
            | BuiltinTheme::DarkPlus
            | BuiltinTheme::LightPlus
            | BuiltinTheme::Horizon
            | BuiltinTheme::HorizonBright
            | BuiltinTheme::Laserwave
            | BuiltinTheme::Houston
            | BuiltinTheme::Andromeeda
            | BuiltinTheme::AuroraX
            | BuiltinTheme::KanagawaDragon
            | BuiltinTheme::KanagawaLotus
            | BuiltinTheme::Plastic
            | BuiltinTheme::Poimandres
            | BuiltinTheme::Red
            | BuiltinTheme::SlackDark
            | BuiltinTheme::SlackOchin
            | BuiltinTheme::SnazzyLight
            | BuiltinTheme::Vesper
            | BuiltinTheme::MinDark
            | BuiltinTheme::MinLight
            | BuiltinTheme::Luna => None,
        }
    }

    /// Resolve the canonical `ThemePalette` for this theme.
    /// Upstream themes use `ratatui_themes::ThemeName::palette()`;
    /// curated themes load their palette from the TOML files in
    /// `theme/curated/` (see the `curated` module for the
    /// format and how to add a new one).
    pub fn palette(self) -> ratatui_themes::ThemePalette {
        if let Some(name) = self.as_upstream() {
            return name.palette();
        }
        self.curated_palette()
    }

    /// Look up the hand-written palette for one of the curated
    /// themes. Dispatches to the `curated` module, which reads
    /// from the `theme/curated/<slug>.toml` files. Panics at
    /// startup if a curated theme's TOML is missing or
    /// malformed — that's a build-time bug, not a user error.
    fn curated_palette(self) -> ratatui_themes::ThemePalette {
        let c = curated::palette_for(self.slug()).unwrap_or_else(|| {
            panic!(
                "curated theme {:?} not found in theme/curated/",
                self.slug()
            )
        });
        ratatui_themes::ThemePalette {
            accent: c.accent,
            secondary: c.secondary,
            bg: c.bg,
            fg: c.fg,
            muted: c.muted,
            selection: c.selection,
            error: c.error,
            warning: c.warning,
            success: c.success,
            info: c.info,
        }
    }

    /// Slug used in the session file and the config key. Lowercase,
    /// hyphen-separated.
    pub fn slug(self) -> &'static str {
        match self {
            BuiltinTheme::Dracula => "dracula",
            BuiltinTheme::OneDarkPro => "one-dark-pro",
            BuiltinTheme::Nord => "nord",
            BuiltinTheme::CatppuccinMocha => "catppuccin-mocha",
            BuiltinTheme::CatppuccinLatte => "catppuccin-latte",
            BuiltinTheme::GruvboxDark => "gruvbox-dark",
            BuiltinTheme::GruvboxLight => "gruvbox-light",
            BuiltinTheme::TokyoNight => "tokyo-night",
            BuiltinTheme::SolarizedDark => "solarized-dark",
            BuiltinTheme::SolarizedLight => "solarized-light",
            BuiltinTheme::MonokaiPro => "monokai-pro",
            BuiltinTheme::RosePine => "rose-pine",
            BuiltinTheme::Kanagawa => "kanagawa",
            BuiltinTheme::Everforest => "everforest",
            BuiltinTheme::Cyberpunk => "cyberpunk",
            BuiltinTheme::DoomOne => "doom-one",
            BuiltinTheme::DoomSolarizedLight => "doom-solarized-light",
            BuiltinTheme::Plain => "plain",
            BuiltinTheme::Leuven => "leuven",
            BuiltinTheme::MaterialDark => "material-dark",
            BuiltinTheme::MaterialLight => "material-light",
            BuiltinTheme::CatppuccinFrappe => "catppuccin-frappe",
            BuiltinTheme::CatppuccinMacchiato => "catppuccin-macchiato",
            BuiltinTheme::DraculaSoft => "dracula-soft",
            BuiltinTheme::EverforestLight => "everforest-light",
            BuiltinTheme::GithubDark => "github-dark",
            BuiltinTheme::GithubDarkDefault => "github-dark-default",
            BuiltinTheme::GithubDarkDimmed => "github-dark-dimmed",
            BuiltinTheme::GithubDarkHighContrast => "github-dark-high-contrast",
            BuiltinTheme::GithubLight => "github-light",
            BuiltinTheme::GithubLightDefault => "github-light-default",
            BuiltinTheme::GithubLightHighContrast => "github-light-high-contrast",
            BuiltinTheme::GruvboxDarkHard => "gruvbox-dark-hard",
            BuiltinTheme::GruvboxDarkSoft => "gruvbox-dark-soft",
            BuiltinTheme::GruvboxLightHard => "gruvbox-light-hard",
            BuiltinTheme::GruvboxLightSoft => "gruvbox-light-soft",
            BuiltinTheme::AyuDark => "ayu-dark",
            BuiltinTheme::AyuLight => "ayu-light",
            BuiltinTheme::AyuMirage => "ayu-mirage",
            BuiltinTheme::RosePineDawn => "rose-pine-dawn",
            BuiltinTheme::RosePineMoon => "rose-pine-moon",
            BuiltinTheme::NightOwl => "night-owl",
            BuiltinTheme::NightOwlLight => "night-owl-light",
            BuiltinTheme::Synthwave84 => "synthwave-84",
            BuiltinTheme::MaterialTheme => "material-theme",
            BuiltinTheme::MaterialThemeDarker => "material-theme-darker",
            BuiltinTheme::MaterialThemeLighter => "material-theme-lighter",
            BuiltinTheme::MaterialThemeOcean => "material-theme-ocean",
            BuiltinTheme::MaterialThemePalenight => "material-theme-palenight",
            BuiltinTheme::VitesseBlack => "vitesse-black",
            BuiltinTheme::VitesseDark => "vitesse-dark",
            BuiltinTheme::VitesseLight => "vitesse-light",
            BuiltinTheme::Monokai => "monokai",
            BuiltinTheme::OneLight => "one-light",
            BuiltinTheme::DarkPlus => "dark-plus",
            BuiltinTheme::LightPlus => "light-plus",
            BuiltinTheme::Horizon => "horizon",
            BuiltinTheme::HorizonBright => "horizon-bright",
            BuiltinTheme::Laserwave => "laserwave",
            BuiltinTheme::Houston => "houston",
            BuiltinTheme::Andromeeda => "andromeeda",
            BuiltinTheme::AuroraX => "aurora-x",
            BuiltinTheme::KanagawaDragon => "kanagawa-dragon",
            BuiltinTheme::KanagawaLotus => "kanagawa-lotus",
            BuiltinTheme::Plastic => "plastic",
            BuiltinTheme::Poimandres => "poimandres",
            BuiltinTheme::Red => "red",
            BuiltinTheme::SlackDark => "slack-dark",
            BuiltinTheme::SlackOchin => "slack-ochin",
            BuiltinTheme::SnazzyLight => "snazzy-light",
            BuiltinTheme::Vesper => "vesper",
            BuiltinTheme::MinDark => "min-dark",
            BuiltinTheme::MinLight => "min-light",
            BuiltinTheme::Luna => "luna",
        }
    }

    /// Human-readable display name.
    pub fn display_name(self) -> &'static str {
        match self {
            BuiltinTheme::Dracula => "Dracula",
            BuiltinTheme::OneDarkPro => "One Dark Pro",
            BuiltinTheme::Nord => "Nord",
            BuiltinTheme::CatppuccinMocha => "Catppuccin Mocha",
            BuiltinTheme::CatppuccinLatte => "Catppuccin Latte",
            BuiltinTheme::GruvboxDark => "Gruvbox Dark",
            BuiltinTheme::GruvboxLight => "Gruvbox Light",
            BuiltinTheme::TokyoNight => "Tokyo Night",
            BuiltinTheme::SolarizedDark => "Solarized Dark",
            BuiltinTheme::SolarizedLight => "Solarized Light",
            BuiltinTheme::MonokaiPro => "Monokai Pro",
            BuiltinTheme::RosePine => "Rosé Pine",
            BuiltinTheme::Kanagawa => "Kanagawa",
            BuiltinTheme::Everforest => "Everforest",
            BuiltinTheme::Cyberpunk => "Cyberpunk",
            BuiltinTheme::DoomOne => "Doom One",
            BuiltinTheme::DoomSolarizedLight => "Doom Solarized Light",
            BuiltinTheme::Plain => "Plain",
            BuiltinTheme::Leuven => "Leuven",
            BuiltinTheme::MaterialDark => "Material Dark",
            BuiltinTheme::MaterialLight => "Material Light",
            BuiltinTheme::CatppuccinFrappe => "Catppuccin Frappe",
            BuiltinTheme::CatppuccinMacchiato => "Catppuccin Macchiato",
            BuiltinTheme::DraculaSoft => "Dracula Soft",
            BuiltinTheme::EverforestLight => "Everforest Light",
            BuiltinTheme::GithubDark => "GitHub Dark",
            BuiltinTheme::GithubDarkDefault => "GitHub Dark Default",
            BuiltinTheme::GithubDarkDimmed => "GitHub Dark Dimmed",
            BuiltinTheme::GithubDarkHighContrast => "GitHub Dark High Contrast",
            BuiltinTheme::GithubLight => "GitHub Light",
            BuiltinTheme::GithubLightDefault => "GitHub Light Default",
            BuiltinTheme::GithubLightHighContrast => "GitHub Light High Contrast",
            BuiltinTheme::GruvboxDarkHard => "Gruvbox Dark Hard",
            BuiltinTheme::GruvboxDarkSoft => "Gruvbox Dark Soft",
            BuiltinTheme::GruvboxLightHard => "Gruvbox Light Hard",
            BuiltinTheme::GruvboxLightSoft => "Gruvbox Light Soft",
            BuiltinTheme::AyuDark => "Ayu Dark",
            BuiltinTheme::AyuLight => "Ayu Light",
            BuiltinTheme::AyuMirage => "Ayu Mirage",
            BuiltinTheme::RosePineDawn => "Rosé Pine Dawn",
            BuiltinTheme::RosePineMoon => "Rosé Pine Moon",
            BuiltinTheme::NightOwl => "Night Owl",
            BuiltinTheme::NightOwlLight => "Night Owl Light",
            BuiltinTheme::Synthwave84 => "Synthwave 84",
            BuiltinTheme::MaterialTheme => "Material Theme",
            BuiltinTheme::MaterialThemeDarker => "Material Theme Darker",
            BuiltinTheme::MaterialThemeLighter => "Material Theme Lighter",
            BuiltinTheme::MaterialThemeOcean => "Material Theme Ocean",
            BuiltinTheme::MaterialThemePalenight => "Material Theme Palenight",
            BuiltinTheme::VitesseBlack => "Vitesse Black",
            BuiltinTheme::VitesseDark => "Vitesse Dark",
            BuiltinTheme::VitesseLight => "Vitesse Light",
            BuiltinTheme::Monokai => "Monokai",
            BuiltinTheme::OneLight => "One Light",
            BuiltinTheme::DarkPlus => "Dark Plus",
            BuiltinTheme::LightPlus => "Light Plus",
            BuiltinTheme::Horizon => "Horizon",
            BuiltinTheme::HorizonBright => "Horizon Bright",
            BuiltinTheme::Laserwave => "Laserwave",
            BuiltinTheme::Houston => "Houston",
            BuiltinTheme::Andromeeda => "Andromeeda",
            BuiltinTheme::AuroraX => "Aurora X",
            BuiltinTheme::KanagawaDragon => "Kanagawa Dragon",
            BuiltinTheme::KanagawaLotus => "Kanagawa Lotus",
            BuiltinTheme::Plastic => "Plastic",
            BuiltinTheme::Poimandres => "Poimandres",
            BuiltinTheme::Red => "Red",
            BuiltinTheme::SlackDark => "Slack Dark",
            BuiltinTheme::SlackOchin => "Slack Ochin",
            BuiltinTheme::SnazzyLight => "Snazzy Light",
            BuiltinTheme::Vesper => "Vesper",
            BuiltinTheme::MinDark => "Min Dark",
            BuiltinTheme::MinLight => "Min Light",
            BuiltinTheme::Luna => "Luna",
        }
    }
}

impl SelectedTheme {
    pub fn slug(&self) -> &'static str {
        match self {
            SelectedTheme::None => "none",
            SelectedTheme::Builtin(t) => t.slug(),
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            SelectedTheme::None => "no theme",
            SelectedTheme::Builtin(t) => t.display_name(),
        }
    }

    /// The full ordered list: `None` first, then every entry in
    /// `BuiltinTheme::all()` in canonical order.
    #[allow(dead_code)] // convention API; the theme picker rolls its own filter
    fn ordered_list() -> Vec<SelectedTheme> {
        let mut themes: Vec<SelectedTheme> = Vec::with_capacity(BuiltinTheme::all().len() + 1);
        themes.push(SelectedTheme::None);
        for t in BuiltinTheme::all() {
            themes.push(SelectedTheme::Builtin(t));
        }
        themes
    }

    /// Parse a slug back into a `SelectedTheme`. Unknown slugs
    /// (including ones from a future theme that was removed)
    /// fall back to `None` so the TUI can always start.
    pub fn from_slug(s: &str) -> Self {
        let normalized: String = s
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == '-')
            .collect();
        if normalized == "none" || normalized.is_empty() {
            return SelectedTheme::None;
        }
        for t in BuiltinTheme::all() {
            if t.slug() == normalized {
                return SelectedTheme::Builtin(t);
            }
        }
        SelectedTheme::None
    }
}

// --- Palette runtime ---

/// Determine if a `Color` is "light" using the ITU-R BT.601
/// perceived-brightness formula (the same one
/// `ratatui_themes::ThemePalette::is_light()` uses). This is
/// used by the `syntect`-based color-highlighting paths (see
/// `crate::highlight::resolve_theme`) to pick the light or dark
/// theme variant, and by the zsh dropdown's `bat --theme=light` /
/// `--theme=dark` selection, so syntax-highlighted source previews
/// match the active theme's background either way.
pub(crate) fn is_color_light(color: Color) -> bool {
    if let Color::Rgb(r, g, b) = color {
        let brightness = (u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) / 1000;
        brightness > 127
    } else {
        matches!(
            color,
            Color::White | Color::LightRed | Color::LightGreen | Color::LightYellow
                | Color::LightBlue | Color::LightMagenta | Color::LightCyan | Color::Gray
        )
    }
}

/// The "dimmer" slot: a step below `dim`, for text that should
/// recede further (month/year ages, rule labels). Derived by mixing
/// `fg` toward `bg` so it tracks the theme instead of being a fixed
/// `DarkGray` — on a light theme a hardcoded dark gray is nearly
/// invisible, and on any theme it was the one palette slot that
/// ignored the palette around it.
pub(crate) fn derive_dimmer(fg: Color, bg: Color) -> Color {
    match (fg, bg) {
        (Color::Rgb(fr, fgg, fb), Color::Rgb(br, bgg, bb)) => {
            // 35% of the way from `fg` to `bg`: still readable, but
            // clearly quieter than `dim`.
            let mix = |f: u8, b: u8| -> u8 {
                let f = u16::from(f);
                let b = u16::from(b);
                ((f * 65 + b * 35) / 100) as u8
            };
            Color::Rgb(mix(fr, br), mix(fgg, bgg), mix(fb, bb))
        }
        // Non-RGB palettes (16-colour themes, `Color::Reset`): stay on
        // the ANSI ladder, picking the quieter neighbour of `fg`.
        _ => {
            if is_color_light(bg) {
                Color::Gray
            } else {
                Color::DarkGray
            }
        }
    }
}

/// Whether the terminal can actually paint 24-bit color. A theme's
/// palette is RGB; on a 256-colour terminal (`COLORTERM` unset and a
/// plain `xterm-256color` TERM — an ssh session, `tmux` without
/// `terminal-overrides`, a serial console) those RGB values are what
/// the terminal will *approximate*, badly and differently per
/// terminal. Quantizing once here means the whole UI degrades to the
/// nearest palette entry instead of every renderer separately
/// guessing.
pub(crate) fn supports_truecolor() -> bool {
    // Any of these means the terminal advertises 24-bit.
    if let Ok(ct) = std::env::var("COLORTERM") {
        let ct = ct.to_ascii_lowercase();
        if ct.contains("truecolor") || ct.contains("24bit") {
            return true;
        }
    }
    // Terminals that emit truecolor without setting COLORTERM.
    if let Ok(term) = std::env::var("TERM") {
        let term = term.to_ascii_lowercase();
        if term.contains("direct") || term.contains("truecolor") || term.contains("24bit") {
            return true;
        }
    }
    // WezTerm / kitty / iTerm2 / Ghostty all set at least one of
    // these even when the user runs a plain xterm TERM.
    ["TERM_PROGRAM", "KITTY_WINDOW_ID", "WEZTERM_EXECUTABLE", "GHOSTTY_RESOURCES_DIR"]
        .iter()
        .any(|k| std::env::var_os(k).is_some())
}

/// Nearest xterm-256 palette entry for an RGB triple (the standard
/// 6x6x6 colour cube plus the 24-step gray ramp — the same table
/// every terminal uses, so the choice is portable).
pub(crate) fn rgb_to_256(r: u8, g: u8, b: u8) -> u8 {
    // Compare against every cube entry and every gray, and take the
    // closest in simple RGB distance. 240 candidates is cheap and
    // this runs once per palette slot, not per frame.
    let mut best = 0u8;
    let mut best_dist = u32::MAX;
    let mut consider = |idx: u8, cr: u8, cg: u8, cb: u8| {
        let d = u32::from(r).abs_diff(u32::from(cr)).pow(2)
            + u32::from(g).abs_diff(u32::from(cg)).pow(2)
            + u32::from(b).abs_diff(u32::from(cb)).pow(2);
        if d < best_dist {
            best_dist = d;
            best = idx;
        }
    };
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    for (ri, &cr) in LEVELS.iter().enumerate() {
        for (gi, &cg) in LEVELS.iter().enumerate() {
            for (bi, &cb) in LEVELS.iter().enumerate() {
                consider(16 + (36 * ri + 6 * gi + bi) as u8, cr, cg, cb);
            }
        }
    }
    for i in 0..24u8 {
        let v = 8 + i * 10;
        consider(232 + i, v, v, v);
    }
    best
}

/// Downgrade a palette to indexed colour when the terminal can't do
/// 24-bit. Non-RGB slots (the 16 ANSI names, `Color::Reset`) pass
/// through untouched — they are already portable.
fn quantize_for_terminal(p: Palette) -> Palette {
    if supports_truecolor() {
        return p;
    }
    let q = |c: Color| match c {
        Color::Rgb(r, g, b) => Color::Indexed(rgb_to_256(r, g, b)),
        other => other,
    };
    Palette {
        bg: q(p.bg),
        fg: q(p.fg),
        accent: q(p.accent),
        success: q(p.success),
        error: q(p.error),
        warning: q(p.warning),
        dim: q(p.dim),
        dimmer: q(p.dimmer),
        highlight: q(p.highlight),
        info: q(p.info),
        selection: q(p.selection),
        badge_fg: q(p.badge_fg),
        list_bg: q(p.list_bg),
        details_bg: q(p.details_bg),
        input_bg: q(p.input_bg),
        status_bg: q(p.status_bg),
        agent_waiting: q(p.agent_waiting),
        is_light_theme: p.is_light_theme,
    }
}

pub(crate) fn resolve_color(s: &str) -> Color {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix('#').or_else(|| s.strip_prefix("0x"))
        && hex.len() == 6
        && let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&hex[0..2], 16),
            u8::from_str_radix(&hex[2..4], 16),
            u8::from_str_radix(&hex[4..6], 16),
        )
    {
        return Color::Rgb(r, g, b);
    }
    match s.to_ascii_lowercase().as_str() {
        "black" => Color::Black,
        "red" => Color::Red,
        "green" => Color::Green,
        "yellow" => Color::Yellow,
        "blue" => Color::Blue,
        "magenta" => Color::Magenta,
        "cyan" => Color::Cyan,
        "gray" | "grey" => Color::Gray,
        "darkgray" | "darkgrey" => Color::DarkGray,
        "lightred" => Color::LightRed,
        "lightgreen" => Color::LightGreen,
        "lightyellow" => Color::LightYellow,
        "lightblue" => Color::LightBlue,
        "lightmagenta" => Color::LightMagenta,
        "lightcyan" => Color::LightCyan,
        "white" => Color::White,
        "reset" => Color::Reset,
        _ => Color::Reset,
    }
}

/// Inverse of `resolve_color`: convert a `ratatui::style::Color`
/// back into a CSS-color-name or `#rrggbb` string. Used by
/// `Config::resolved_palette` so the line-editor dropdown
/// widget can render with the same palette the TUI is using
/// without re-implementing the resolution logic.
///
/// Output shape mirrors `resolve_color`'s accepted input:
/// 16-color names for the standard ANSI variants (`black`,
/// `lightred`, …), `#rrggbb` for `Rgb(r, g, b)`, and the
/// literal `"reset"` for `Color::Reset`. Indexed colors fall
/// back to `white` — `ratatui::themes` only emits `Rgb` and
/// the 16 standard variants from its palette, so this branch
/// is unreachable in practice, but a safe fallback keeps the
/// widget from silently emitting an empty SGR code.
pub(crate) fn color_to_css(c: Color) -> String {
    match c {
        Color::Black => "black".to_string(),
        Color::Red => "red".to_string(),
        Color::Green => "green".to_string(),
        Color::Yellow => "yellow".to_string(),
        Color::Blue => "blue".to_string(),
        Color::Magenta => "magenta".to_string(),
        Color::Cyan => "cyan".to_string(),
        Color::Gray => "gray".to_string(),
        Color::DarkGray => "darkgray".to_string(),
        Color::LightRed => "lightred".to_string(),
        Color::LightGreen => "lightgreen".to_string(),
        Color::LightYellow => "lightyellow".to_string(),
        Color::LightBlue => "lightblue".to_string(),
        Color::LightMagenta => "lightmagenta".to_string(),
        Color::LightCyan => "lightcyan".to_string(),
        Color::White => "white".to_string(),
        Color::Reset => "reset".to_string(),
        Color::Rgb(r, g, b) => format!("#{:02x}{:02x}{:02x}", r, g, b),
        Color::Indexed(_) => "white".to_string(),
    }
}

/// Filter by exit status. Cycled with Ctrl+S in the TUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // `label` kept for future use (e.g. larger displays)
enum ExitFilter {
    /// No exit-code filter.
    All,
    /// Only successful commands (exit_code == 0).
    Success,
    /// Only failed commands (exit_code != 0).
    Failed,
}

impl ExitFilter {
    #[allow(dead_code)]
    pub fn next(self) -> Self {
        match self {
            ExitFilter::All => ExitFilter::Success,
            ExitFilter::Success => ExitFilter::Failed,
            ExitFilter::Failed => ExitFilter::All,
        }
    }
}

/// Active TUI palette. Holds the resolved colors used by the draw
/// helpers below. Populated once at TUI startup from the user's
/// `Config::theme()` (via `tuicolor.<field>=<value>` overrides), then
/// read through the `Theme::*` style helpers that the rest of the
/// TUI code already calls. This indirection keeps the call sites
/// unchanged while allowing per-user theming.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub(crate) bg: Color,
    pub(crate) fg: Color,
    pub(crate) accent: Color,
    pub(crate) success: Color,
    pub(crate) error: Color,
    pub(crate) warning: Color,
    pub(crate) dim: Color,
    #[allow(dead_code)]
    pub(crate) dimmer: Color,
    pub(crate) highlight: Color,
    /// Foreground color used for the "output search" mode
    /// tint (the `+...` query prefix). Distinct from
    /// `accent` (LLM), `success` (fuzzy), and `warning`
    /// (regex). Sourced from the theme's `info` slot in
    /// built-in palettes and from `tuicolor.info=` in the
    /// manual-config case.
    pub(crate) info: Color,
    /// Background color for the currently-selected row in the list.
    pub(crate) selection: Color,
    /// Foreground color used for badge text. Defaults to `bg` so
    /// the text always contrasts with the bright badge background.
    pub(crate) badge_fg: Color,
    /// Background color for the history list pane. Defaults to
    /// `bg` when the user does not set `tuicolor.listbg=`.
    pub(crate) list_bg: Color,
    /// Background color for the details pane.
    pub(crate) details_bg: Color,
    /// Background color for the search/comment input pane.
    pub(crate) input_bg: Color,
    /// Background color for the status bar.
    pub(crate) status_bg: Color,
    /// Foreground color for an AI agent pane waiting for input in
    /// the `*` view (`tuicolor.agentwaiting=`).
    pub(crate) agent_waiting: Color,
    /// Whether the active theme is a light theme (for the
    /// `syntect` theme-variant selection in the Rust-side
    /// color-highlighting paths, and the zsh dropdown's
    /// `bat --theme=light` / `--theme=dark` selection).
    /// Computed from the theme's `bg` color brightness
    /// via the ITU-R BT.601 perceived-brightness
    /// formula, matching the `ratatui-themes`
    /// `ThemePalette::is_light()` method. Light themes
    /// (Leuven, Catppuccin Latte, GitHub Light, etc.)
    /// set this to `true`; dark themes set `false`.
    pub(crate) is_light_theme: bool,
}

impl Palette {
    fn builtin() -> Self {
        Palette {
            bg: Color::Black,
            fg: Color::Gray,
            accent: Color::Cyan,
            success: Color::Green,
            error: Color::Red,
            warning: Color::Yellow,
            dim: Color::Gray,
            dimmer: Color::DarkGray,
            highlight: Color::Yellow,
            info: Color::Blue,
            selection: Color::DarkGray,
            badge_fg: Color::Black,
            list_bg: Color::Black,
            details_bg: Color::Black,
            input_bg: Color::Black,
            status_bg: Color::Black,
            agent_waiting: Color::Magenta,
            is_light_theme: false,
        }
    }

    /// Construct the resolved palette for the manually-configured
    /// "no theme" case. All fallbacks come from the user's own
    /// `tuicolor.*` settings (so the manual-config defaults are
    /// self-consistent even without any user override).
    fn from_manual(theme: &crate::TuiTheme, _cfg: &Config) -> Self {
        let fallback = Palette::builtin();
        let bg = if theme.bg.is_empty() { fallback.bg } else { resolve_color(&theme.bg) };
        let fg = if theme.fg.is_empty() { fallback.fg } else { resolve_color(&theme.fg) };
        // The user can pin this slot with `tuicolor.dimmer=`; without
        // an override it follows the theme's own fg/bg instead of a
        // hardcoded DarkGray.
        let dimmer = if theme.dimmer.is_empty() {
            derive_dimmer(fg, bg)
        } else {
            resolve_color(&theme.dimmer)
        };
        Palette {
            bg,
            fg,
            accent: if theme.accent.is_empty() { fallback.accent } else { resolve_color(&theme.accent) },
            success: if theme.success.is_empty() { fallback.success } else { resolve_color(&theme.success) },
            error: if theme.error.is_empty() { fallback.error } else { resolve_color(&theme.error) },
            warning: if theme.warning.is_empty() { fallback.warning } else { resolve_color(&theme.warning) },
            dim: if theme.dim.is_empty() { fallback.dim } else { resolve_color(&theme.dim) },
            dimmer,
            highlight: if theme.highlight.is_empty() { fallback.highlight } else { resolve_color(&theme.highlight) },
            info: if theme.info.is_empty() { fallback.info } else { resolve_color(&theme.info) },
            selection: if theme.selection.is_empty() { fallback.selection } else { resolve_color(&theme.selection) },
            badge_fg: if theme.badge_fg.is_empty() { fallback.badge_fg } else { resolve_color(&theme.badge_fg) },
            list_bg: if theme.list_bg.is_empty() { fallback.list_bg } else { resolve_color(&theme.list_bg) },
            details_bg: if theme.details_bg.is_empty() { fallback.details_bg } else { resolve_color(&theme.details_bg) },
            input_bg: if theme.input_bg.is_empty() { fallback.input_bg } else { resolve_color(&theme.input_bg) },
            status_bg: if theme.status_bg.is_empty() { fallback.status_bg } else { resolve_color(&theme.status_bg) },
            agent_waiting: if theme.agent_waiting.is_empty() { fallback.agent_waiting } else { resolve_color(&theme.agent_waiting) },
            is_light_theme: is_color_light(
                if theme.bg.is_empty() { fallback.bg } else { resolve_color(&theme.bg) }
            ),
        }
    }
}

/// Rebuild the active palette for the chosen theme and store it in
/// the `PALETTE` thread-local. When `theme` is `SelectedTheme::None`
/// the palette is rebuilt from the user's manually-configured
/// `tuicolor.*` settings. Otherwise the `ratatui-themes` palette
/// for the matching `ThemeName` supplies the **base** bg / fg /
/// selection / badge-fg / per-pane-bg values, and the user's
/// manual `tuicolor.*` settings override them where set. This way
/// built-in light themes (Gruvbox Light, Catppuccin Latte, …)
/// actually look light in the TUI — not painted on top of the
/// dark defaults that the manual config ships with.
pub fn install_palette(theme: SelectedTheme) {
    let cfg = Config::load();
    let palette = match theme {
        SelectedTheme::None => Palette::from_manual(cfg.theme(), &cfg),
        SelectedTheme::Builtin(name) => {
            let p = name.palette();
            // Build the palette with the theme's own colors as the
            // fallbacks for every slot. The user's `tuicolor.*`
            // overrides still win where set, so fine-tuning is
            // preserved.
            let cfg_theme = cfg.theme();
            Palette {
                bg: if cfg_theme.bg.is_empty() {
                    p.bg
                } else {
                    resolve_color(&cfg_theme.bg)
                },
                fg: if cfg_theme.fg.is_empty() {
                    p.fg
                } else {
                    resolve_color(&cfg_theme.fg)
                },
                accent: if cfg_theme.accent.is_empty() {
                    p.accent
                } else {
                    resolve_color(&cfg_theme.accent)
                },
                success: if cfg_theme.success.is_empty() {
                    p.success
                } else {
                    resolve_color(&cfg_theme.success)
                },
                error: if cfg_theme.error.is_empty() {
                    p.error
                } else {
                    resolve_color(&cfg_theme.error)
                },
                warning: if cfg_theme.warning.is_empty() {
                    p.warning
                } else {
                    resolve_color(&cfg_theme.warning)
                },
                dim: if cfg_theme.dim.is_empty() {
                    p.muted
                } else {
                    resolve_color(&cfg_theme.dim)
                },
                // Same derivation as the manual path, from the
                // fully-resolved fg/bg of this theme.
                dimmer: if cfg_theme.dimmer.is_empty() {
                    derive_dimmer(
                        if cfg_theme.fg.is_empty() { p.fg } else { resolve_color(&cfg_theme.fg) },
                        if cfg_theme.bg.is_empty() { p.bg } else { resolve_color(&cfg_theme.bg) },
                    )
                } else {
                    resolve_color(&cfg_theme.dimmer)
                },
                highlight: if cfg_theme.highlight.is_empty() {
                    // No `tuicolor.highlight=` override.
                    // Use the theme's own `accent` (there's
                    // no separate `highlight` slot in
                    // `ThemePalette`) so highlighted matches
                    // and the selected-row markers pick up
                    // the theme's primary accent.
                    p.accent
                } else {
                    resolve_color(&cfg_theme.highlight)
                },
                // `info` is sourced from the theme's own
                // `info` slot when the theme is built-in.
                // The user's `tuicolor.info=` override wins
                // when set. (We don't gate on a "has info
                // override" check the way bg/fg do, because
                // `info` is a pure-foreground accent and the
                // manual config sets it to "blue" by default
                // — there's no meaningful fallback case
                // where the user *should* inherit the
                // theme's slot.)
                info: if cfg_theme.info.is_empty() {
                    p.info
                } else {
                    resolve_color(&cfg_theme.info)
                },
                selection: if cfg_theme.selection.is_empty() {
                    p.selection
                } else {
                    resolve_color(&cfg_theme.selection)
                },
                badge_fg: if cfg_theme.badge_fg.is_empty() {
                    p.bg
                } else {
                    resolve_color(&cfg_theme.badge_fg)
                },
                list_bg: if cfg_theme.list_bg.is_empty() {
                    p.bg
                } else {
                    resolve_color(&cfg_theme.list_bg)
                },
                details_bg: if cfg_theme.details_bg.is_empty() {
                    p.bg
                } else {
                    resolve_color(&cfg_theme.details_bg)
                },
                input_bg: if cfg_theme.input_bg.is_empty() {
                    p.bg
                } else {
                    resolve_color(&cfg_theme.input_bg)
                },
                status_bg: if cfg_theme.status_bg.is_empty() {
                    p.bg
                } else {
                    resolve_color(&cfg_theme.status_bg)
                },
                agent_waiting: if cfg_theme.agent_waiting.is_empty() {
                    p.warning
                } else {
                    resolve_color(&cfg_theme.agent_waiting)
                },
                // Use `ThemePalette::is_light()` for the built-in
                // theme (the crate supplies the classification).
                // When the user overrides `bg` via `tuicolor.bg=`,
                // recompute from the resolved `bg` Color
                // instead.
                is_light_theme: if cfg_theme.bg.is_empty() {
                    p.is_light()
                } else {
                    is_color_light(resolve_color(&cfg_theme.bg))
                },
            }
        }
    };
    PALETTE.with(|c| *c.borrow_mut() = quantize_for_terminal(palette));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// End-to-end check that a curated theme loads the same
    /// colors the inline code used to. Catches mistakes in
    /// either the TOML files or the dispatch glue that maps
    /// `BuiltinTheme` to a curated palette.
    #[test]
    fn doom_one_palette_matches_inline_baseline() {
        let p = BuiltinTheme::DoomOne.palette();
        // #73bfff = (115, 191, 255)
        assert_eq!(p.accent, ratatui_themes::Color::Rgb(115, 191, 255));
        // #282c34 = (40, 44, 52)
        assert_eq!(p.bg, ratatui_themes::Color::Rgb(40, 44, 52));
    }

    /// `Luna` round-trips through `slug()`/`display_name()`/`as_upstream()`
    /// (must be a curated theme, not upstream) and resolves to the
    /// same palette `luna.toml` defines, end-to-end through the
    /// `BuiltinTheme` dispatch (not just the TOML parser directly,
    /// which `curated::tests::parses_luna_round_trip` already
    /// covers).
    #[test]
    fn luna_slug_display_name_and_palette() {
        assert_eq!(BuiltinTheme::Luna.slug(), "luna");
        assert_eq!(BuiltinTheme::Luna.display_name(), "Luna");
        assert_eq!(BuiltinTheme::Luna.as_upstream(), None);
        let p = BuiltinTheme::Luna.palette();
        // accent = `func` #75a1c7 = (117, 161, 199)
        assert_eq!(p.accent, ratatui_themes::Color::Rgb(117, 161, 199));
        // bg = `bg` #060606 = (6, 6, 6)
        assert_eq!(p.bg, ratatui_themes::Color::Rgb(6, 6, 6));
    }

    /// `Luna` is listed among the curated themes (so it shows up in
    /// the theme picker and `BuiltinTheme::all()`), not accidentally
    /// left out of `curated()` while still having a working
    /// `slug()`/`palette()`.
    #[test]
    fn luna_is_in_curated_list() {
        assert!(BuiltinTheme::curated().contains(&BuiltinTheme::Luna));
        assert!(BuiltinTheme::all().contains(&BuiltinTheme::Luna));
    }

    /// The 256-colour quantizer must map pure primaries onto the cube
    /// entries the xterm palette puts them at, and round-trip a
    /// non-RGB colour untouched.
    #[test]
    fn rgb_to_256_maps_the_cube_and_grays() {
        // Pure red is cube index 16 + 36*5 = 196.
        assert_eq!(rgb_to_256(255, 0, 0), 196);
        // Pure green: 16 + 6*5 = 46.
        assert_eq!(rgb_to_256(0, 255, 0), 46);
        // Pure blue: 16 + 5 = 21.
        assert_eq!(rgb_to_256(0, 0, 255), 21);
        // Near-black gray falls in the 24-step ramp, not the cube.
        let blackish = rgb_to_256(8, 8, 8);
        assert!(
            (232..=255).contains(&blackish),
            "near-black belongs to the gray ramp, got {blackish}"
        );
        // A mid gray is a ramp entry too.
        let mid = rgb_to_256(128, 128, 128);
        assert!((232..=255).contains(&mid), "got {mid}");
    }

    /// `derive_dimmer` moves toward the background and stays distinct
    /// from `fg`, so light themes get a readable quiet colour instead
    /// of a hardcoded dark gray.
    #[test]
    fn dimmer_is_derived_between_fg_and_bg() {
        let white = Color::Rgb(255, 255, 255);
        let black = Color::Rgb(0, 0, 0);
        // Light theme: fg is black-ish on white -> dimmer sits between.
        let light = derive_dimmer(Color::Rgb(0, 0, 0), white);
        match light {
            Color::Rgb(r, _, _) => {
                assert!(r > 0 && r < 255, "dimmer must be between fg and bg, got {r}");
            }
            other => panic!("expected RGB, got {other:?}"),
        }
        // Dark theme too.
        let dark = derive_dimmer(white, black);
        match dark {
            Color::Rgb(r, _, _) => assert!(r < 255 && r > 0, "got {r}"),
            other => panic!("expected RGB, got {other:?}"),
        }
    }
}

mod curated;
pub mod glyphs;
pub mod palette_storage;
mod picker;
mod styles;

pub use picker::ThemePicker;
pub use styles::Theme;

#[cfg(test)]
mod scheme_tests {
    use super::ColorScheme;

    /// `ColorScheme::other()` returns the opposite
    /// scheme. Used by the theme picker to compute
    /// "the OTHER slot's value" when displaying the
    /// active scheme's slot — so the picker can show
    /// "you're about to change the LIGHT theme; the
    /// DARK theme is currently gruvbox-light".
    #[test]
    fn other_returns_dark_for_light_and_vice_versa() {
        assert_eq!(ColorScheme::Light.other(), ColorScheme::Dark);
        assert_eq!(ColorScheme::Dark.other(), ColorScheme::Light);
    }

    /// `ColorScheme::label()` returns the lowercased
    /// ASCII label used in config-file keys
    /// (`theme.light` / `theme.dark`), the session
    /// file's `colorscheme=` line, status messages,
    /// and the theme picker. This is the single
    /// source of truth for the wire format.
    #[test]
    fn label_matches_config_key() {
        assert_eq!(ColorScheme::Light.label(), "light");
        assert_eq!(ColorScheme::Dark.label(), "dark");
    }

    /// The default scheme is `Dark` (the historical
    /// smarthistory look, the most common modern
    /// terminal default). The test pins the default so
    /// a future refactor doesn't accidentally flip it
    /// to `Light` (which would surprise every dark-
    /// terminal user on first run).
    #[test]
    fn default_is_dark() {
        assert_eq!(ColorScheme::default(), ColorScheme::Dark);
    }

    /// `ColorScheme::parse()` round-trips `label()`
    /// and is case-insensitive; anything else is
    /// rejected so a hand-edited session/config file
    /// can't wedge the TUI on startup.
    #[test]
    fn parse_accepts_labels_case_insensitively() {
        assert_eq!(ColorScheme::parse("light"), Some(ColorScheme::Light));
        assert_eq!(ColorScheme::parse("Dark"), Some(ColorScheme::Dark));
        assert_eq!(ColorScheme::parse("DARK"), Some(ColorScheme::Dark));
    }

    #[test]
    fn parse_rejects_garbage() {
        assert_eq!(ColorScheme::parse("unknown"), None);
        assert_eq!(ColorScheme::parse(""), None);
        assert_eq!(ColorScheme::parse("blue"), None);
    }
}
