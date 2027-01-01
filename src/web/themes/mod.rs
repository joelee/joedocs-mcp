//! Themes for the web interface (JD-104, JD-105): palettes for one mode
//! each, read as data, from which the server generates its colour tokens.
//!
//! - `colour`: the colour arithmetic (contrast, mixing, OKLCH lightness).
//! - `palette`: the reader for the palette format.
//! - `generate`: the tokens from a palette, and the pair list.
//! - [`Catalogue`]: every theme the server offers: the built-in pair
//!   (`joedocs`), the bundled palettes, and the themes directory's
//!   (`admin.web_themes_dir`), read when the server starts.

pub(crate) mod colour;
pub(crate) mod generate;
pub(crate) mod palette;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::config::AdminConfig;
use crate::fs::FileSystem;
use generate::{Token, Tokens, generate};
use palette::{MAX_BYTES, Mode, parse};

/// A palette compiled into the binary (JD-105 REQ-04): an Omarchy theme's
/// `colors.toml` colours, unchanged, in `palettes/<name>.css`, with the notice
/// of the project its colours come from in `palettes/<name>.LICENSE`.
#[derive(Debug)]
pub(crate) struct Bundled {
    /// The theme's name, a config value (`admin.web_theme_dark = "nord"`).
    pub(crate) name: &'static str,
    /// The name people see.
    pub(crate) title: &'static str,
    /// The palette's text.
    pub(crate) palette: &'static str,
}

/// The bundled palettes. Their names are stable once shipped.
pub(crate) const BUNDLED: [Bundled; 10] = [
    Bundled {
        name: "catppuccin",
        title: "Catppuccin",
        palette: include_str!("palettes/catppuccin.css"),
    },
    Bundled {
        name: "catppuccin-latte",
        title: "Catppuccin Latte",
        palette: include_str!("palettes/catppuccin-latte.css"),
    },
    Bundled {
        name: "flexoki-light",
        title: "Flexoki Light",
        palette: include_str!("palettes/flexoki-light.css"),
    },
    Bundled {
        name: "gruvbox-material",
        title: "Gruvbox Material",
        palette: include_str!("palettes/gruvbox-material.css"),
    },
    Bundled {
        name: "jade-horse",
        title: "Jade Horse",
        palette: include_str!("palettes/jade-horse.css"),
    },
    Bundled {
        name: "lupine",
        title: "Lupine",
        palette: include_str!("palettes/lupine.css"),
    },
    Bundled {
        name: "nord",
        title: "Nord",
        palette: include_str!("palettes/nord.css"),
    },
    Bundled {
        name: "rose-pine",
        title: "Rosé Pine Dawn",
        palette: include_str!("palettes/rose-pine.css"),
    },
    Bundled {
        name: "tokyo-night",
        title: "Tokyo Night",
        palette: include_str!("palettes/tokyo-night.css"),
    },
    Bundled {
        name: "white",
        title: "White",
        palette: include_str!("palettes/white.css"),
    },
];

/// The name of the built-in theme, in both modes: the colours `app.css`
/// declares, so it sets no variables.
pub const JOEDOCS: &str = "joedocs";

/// The longest theme name.
const MAX_NAME: usize = 40;

/// The theme keys of `[admin]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// `admin.web_theme_light`.
    pub light: String,
    /// `admin.web_theme_dark`.
    pub dark: String,
    /// `admin.web_themes_dir`.
    pub dir: PathBuf,
}

impl Settings {
    /// The theme keys of `admin`.
    #[must_use]
    pub fn of(admin: &AdminConfig) -> Self {
        Self {
            light: admin.web_theme_light.clone(),
            dark: admin.web_theme_dark.clone(),
            dir: admin.web_themes_dir.clone(),
        }
    }
}

/// One theme: a palette for one mode, its tokens generated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Theme {
    /// Its name: a config value, and the value of `data-light` or
    /// `data-dark`.
    pub(crate) name: String,
    /// The name people see.
    pub(crate) title: String,
    /// Light or dark.
    pub(crate) mode: Mode,
    /// Its tokens; `None` for `joedocs`, whose colours are `app.css`'s own.
    pub(crate) tokens: Option<Tokens>,
    /// Whether it came from the themes directory.
    pub(crate) from_dir: bool,
}

/// Every theme the server offers, and the server's default for each mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalogue {
    themes: Vec<Theme>,
    light: String,
    dark: String,
}

/// Why the themes cannot be loaded: one line each, naming the key or the
/// file and the fault. The server does not start; `joedocs check` reports
/// them as problems.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the themes cannot be loaded: {}", .0.join("; "))]
pub struct Problems(pub Vec<String>);

impl Catalogue {
    /// The built-in and bundled themes only, with the configured defaults
    /// when they name one of them and `joedocs` otherwise. For servers
    /// started without [`Catalogue::load`] (tests).
    #[must_use]
    pub fn bundled(settings: &Settings) -> Self {
        let themes = built_in();
        let pick = |name: &str, mode: Mode| {
            let known = themes.iter().any(|t| t.name == name && t.mode == mode);
            if known { name } else { JOEDOCS }.to_owned()
        };
        Self {
            light: pick(&settings.light, Mode::Light),
            dark: pick(&settings.dark, Mode::Dark),
            themes,
        }
    }

    /// Loads every theme: the built-in and bundled ones, and the themes
    /// directory's, then checks the two keys against them.
    ///
    /// The directory is `settings.dir` when set, otherwise `themes` beside
    /// `config_file`, otherwise none. Its `*.css` files are read as
    /// palettes; other files, hidden files and sub-directories are ignored.
    ///
    /// # Errors
    ///
    /// [`Problems`], every one found: a set directory that is missing or
    /// not a directory; a file with a bad name, a bundled theme's name,
    /// over 64 KiB, unreadable, not a palette, or refused by the generator;
    /// a key that names no theme of its mode.
    pub fn load(
        settings: &Settings,
        config_file: Option<&Path>,
        fs: &dyn FileSystem,
    ) -> Result<Self, Problems> {
        let mut themes = built_in();
        let mut problems = Vec::new();
        if !settings.dir.as_os_str().is_empty() {
            let dir = &settings.dir;
            if fs.is_dir(dir) {
                read_dir(dir, fs, &mut themes, &mut problems);
            } else {
                let fault = if fs.is_file(dir) {
                    "is not a directory"
                } else {
                    "does not exist"
                };
                problems.push(format!(
                    "admin.web_themes_dir: \"{}\" {fault}",
                    dir.display()
                ));
            }
        } else if let Some(file) = config_file {
            let dir = file.parent().unwrap_or(Path::new("")).join("themes");
            if fs.is_dir(&dir) {
                read_dir(&dir, fs, &mut themes, &mut problems);
            }
        }
        for (key, mode, value) in [
            ("admin.web_theme_light", Mode::Light, &settings.light),
            ("admin.web_theme_dark", Mode::Dark, &settings.dark),
        ] {
            if themes.iter().any(|t| &t.name == value && t.mode == mode) {
                continue;
            }
            let names: Vec<&str> = themes
                .iter()
                .filter(|t| t.mode == mode)
                .map(|t| t.name.as_str())
                .collect();
            let which = mode.as_str();
            let fault = match themes.iter().find(|t| &t.name == value) {
                Some(other) => format!("\"{value}\" is a {} theme", other.mode.as_str()),
                None => format!("there is no {which} theme \"{value}\""),
            };
            problems.push(format!(
                "{key}: {fault}; the {which} themes are {}",
                names.join(", ")
            ));
        }
        if problems.is_empty() {
            Ok(Self {
                themes,
                light: settings.light.clone(),
                dark: settings.dark.clone(),
            })
        } else {
            Err(Problems(problems))
        }
    }

    /// The themes of a mode, `joedocs` first, then the bundled ones, then
    /// the directory's, each by name.
    pub(crate) fn of_mode(&self, mode: Mode) -> impl Iterator<Item = &Theme> {
        self.themes.iter().filter(move |t| t.mode == mode)
    }

    /// The theme `name` of a mode.
    pub(crate) fn find(&self, name: &str, mode: Mode) -> Option<&Theme> {
        self.of_mode(mode).find(|t| t.name == name)
    }

    /// The server's default theme for a mode.
    pub(crate) fn default_name(&self, mode: Mode) -> &str {
        match mode {
            Mode::Light => &self.light,
            Mode::Dark => &self.dark,
        }
    }

    /// The names of the themes read from the themes directory.
    #[must_use]
    pub fn from_directory(&self) -> Vec<&str> {
        self.themes
            .iter()
            .filter(|t| t.from_dir)
            .map(|t| t.name.as_str())
            .collect()
    }
}

impl Catalogue {
    /// `themes.css`: for each theme but `joedocs`, its tokens as
    /// `--l-<token>` under `:root[data-light="<name>"]` (a light theme) or
    /// `--d-<token>` under `:root[data-dark="<name>"]` (a dark one), which
    /// `app.css`'s tokens read before their own values.
    #[must_use]
    pub(crate) fn stylesheet(&self) -> String {
        let mut css = String::from(
            "/* JoeDocs themes, generated from their palettes when the server started. */\n",
        );
        for theme in &self.themes {
            let Some(tokens) = &theme.tokens else {
                continue;
            };
            let (slot, prefix) = match theme.mode {
                Mode::Light => ("data-light", "l"),
                Mode::Dark => ("data-dark", "d"),
            };
            let _ = writeln!(css, ":root[{slot}=\"{}\"] {{", theme.name);
            for token in Token::ALL {
                let _ = writeln!(css, "  --{prefix}-{}: {};", token.name(), tokens.get(token));
            }
            css.push_str("}\n");
        }
        css
    }

    /// The slots for a user's own choice: each a theme of its mode when
    /// the user chose one the server has, else the server's default.
    #[must_use]
    pub(crate) fn slots(&self, choice: &crate::store::ThemeChoice) -> Slots {
        let pick = |chosen: Option<&str>, mode: Mode| {
            chosen
                .filter(|name| self.find(name, mode).is_some())
                .unwrap_or(self.default_name(mode))
                .to_owned()
        };
        Slots {
            light: pick(choice.light.as_deref(), Mode::Light),
            dark: pick(choice.dark.as_deref(), Mode::Dark),
        }
    }

    /// The colours of the server's default light theme.
    #[must_use]
    pub(crate) fn page_colours(&self) -> PageColours {
        let tokens = self
            .find(&self.light, Mode::Light)
            .and_then(|theme| theme.tokens.as_ref());
        // `joedocs` sets no tokens: its colours are app.css's own.
        let colour = |token: Token, own: &str| {
            tokens.map_or_else(|| own.to_owned(), |t| t.get(token).to_string())
        };
        PageColours {
            bar: colour(Token::Surface, "#ffffff"),
            page: colour(Token::Bg, "#f6f6f4"),
        }
    }

    /// The server's default slots.
    #[must_use]
    pub(crate) fn default_slots(&self) -> Slots {
        Slots {
            light: self.light.clone(),
            dark: self.dark.clone(),
        }
    }
}

/// The colours the web app manifest names, as `#rrggbb`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PageColours {
    /// The top bar's: `--surface`.
    pub(crate) bar: String,
    /// The page's: `--bg`.
    pub(crate) page: String,
}

/// The theme names a page carries on `<html>`, as `data-light` and
/// `data-dark`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Slots {
    /// The light theme's name.
    pub(crate) light: String,
    /// The dark theme's name.
    pub(crate) dark: String,
}

/// What stops the themes loading with `settings`, one line each, read
/// from the directory now; none when they load. `joedocs check`, the
/// admin API's `check` and Maintenance's **Run check** report these.
#[must_use]
pub fn problems(
    settings: &Settings,
    config_file: Option<&Path>,
    fs: &dyn FileSystem,
) -> Vec<String> {
    Catalogue::load(settings, config_file, fs)
        .err()
        .map(|problems| problems.0)
        .unwrap_or_default()
}

/// `joedocs` in both modes, then the bundled themes.
fn built_in() -> Vec<Theme> {
    let mut themes = vec![
        Theme {
            name: JOEDOCS.to_owned(),
            title: "JoeDocs".to_owned(),
            mode: Mode::Light,
            tokens: None,
            from_dir: false,
        },
        Theme {
            name: JOEDOCS.to_owned(),
            title: "JoeDocs".to_owned(),
            mode: Mode::Dark,
            tokens: None,
            from_dir: false,
        },
    ];
    for bundled in &BUNDLED {
        // The unit tests hold every bundled palette to reading and
        // generating cleanly.
        let Ok(palette) = parse(bundled.palette) else {
            continue;
        };
        let Ok(tokens) = generate(&palette) else {
            continue;
        };
        themes.push(Theme {
            name: bundled.name.to_owned(),
            title: bundled.title.to_owned(),
            mode: palette.mode(),
            tokens: Some(tokens),
            from_dir: false,
        });
    }
    themes
}

/// Whether `name` is a theme name: 1 to 40 of `a-z`, `0-9` and `-`.
pub(crate) fn is_theme_name(name: &str) -> bool {
    (1..=MAX_NAME).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Reads the palettes of the themes directory `dir` into `themes`.
fn read_dir(dir: &Path, fs: &dyn FileSystem, themes: &mut Vec<Theme>, problems: &mut Vec<String>) {
    let entries = match fs.read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            problems.push(format!(
                "admin.web_themes_dir: cannot read \"{}\": {error}",
                dir.display()
            ));
            return;
        }
    };
    for entry in entries {
        if entry.name.starts_with('.') || !entry.is_file {
            continue;
        }
        let Some(name) = entry.name.strip_suffix(".css") else {
            continue;
        };
        let path = dir.join(&entry.name);
        match read_theme(name, &path, entry.len, fs) {
            Ok(theme) => themes.push(theme),
            Err(fault) => problems.push(format!("{}: {fault}", path.display())),
        }
    }
}

/// One palette file of the themes directory.
fn read_theme(name: &str, path: &Path, len: u64, fs: &dyn FileSystem) -> Result<Theme, String> {
    if !is_theme_name(name) {
        return Err(format!(
            "the theme name \"{name}\" is not 1 to {MAX_NAME} of a-z, 0-9 and -"
        ));
    }
    if name == JOEDOCS || BUNDLED.iter().any(|b| b.name == name) {
        return Err(format!(
            "\"{name}\" is a bundled theme's name; rename the file"
        ));
    }
    if len > u64::try_from(MAX_BYTES).unwrap_or(u64::MAX) {
        return Err(format!("larger than {MAX_BYTES} bytes"));
    }
    let text = fs
        .read_to_string_limited(path, MAX_BYTES)
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::FileTooLarge => format!("larger than {MAX_BYTES} bytes"),
            _ => format!("cannot be read: {error}"),
        })?;
    let palette = parse(&text).map_err(|error| error.to_string())?;
    let tokens = generate(&palette).map_err(|refused| format!("refused: {refused}"))?;
    Ok(Theme {
        name: name.to_owned(),
        title: name.to_owned(),
        mode: palette.mode(),
        tokens: Some(tokens),
        from_dir: true,
    })
}

#[cfg(test)]
mod tests {
    use super::palette::{Mode, parse};
    use super::*;
    use crate::fs::MemFs;

    const CONFIG: &str = "/etc/joedocs/config.toml";
    const DIR: &str = "/etc/joedocs/themes";

    fn settings() -> Settings {
        Settings {
            light: JOEDOCS.to_owned(),
            dark: JOEDOCS.to_owned(),
            dir: PathBuf::new(),
        }
    }

    fn nord() -> &'static str {
        BUNDLED.iter().find(|b| b.name == "nord").unwrap().palette
    }

    fn names(catalogue: &Catalogue, mode: Mode) -> Vec<&str> {
        catalogue.of_mode(mode).map(|t| t.name.as_str()).collect()
    }

    fn load(settings: &Settings, fs: &MemFs) -> Result<Catalogue, Problems> {
        Catalogue::load(settings, Some(Path::new(CONFIG)), fs)
    }

    #[test]
    fn without_a_directory_offers_joedocs_and_the_bundled_themes() {
        let catalogue = Catalogue::load(&settings(), None, &MemFs::new()).unwrap();
        assert_eq!(
            names(&catalogue, Mode::Light),
            [
                "joedocs",
                "catppuccin-latte",
                "flexoki-light",
                "lupine",
                "rose-pine",
                "white"
            ]
        );
        assert_eq!(
            names(&catalogue, Mode::Dark),
            [
                "joedocs",
                "catppuccin",
                "gruvbox-material",
                "jade-horse",
                "nord",
                "tokyo-night"
            ]
        );
        assert_eq!(catalogue.default_name(Mode::Light), "joedocs");
        assert_eq!(catalogue.default_name(Mode::Dark), "joedocs");
        assert_eq!(catalogue.from_directory(), Vec::<&str>::new());
        assert_eq!(catalogue.find("joedocs", Mode::Dark).unwrap().tokens, None);
        assert!(catalogue.find("nord", Mode::Dark).unwrap().tokens.is_some());
        assert_eq!(catalogue.find("nord", Mode::Light), None);
        // The default directory need not exist.
        assert_eq!(load(&settings(), &MemFs::new()).unwrap(), catalogue);
    }

    #[test]
    fn a_set_directory_must_exist_and_be_a_directory() {
        let mut set = settings();
        set.dir = PathBuf::from("/srv/themes");
        let problems = load(&set, &MemFs::new()).unwrap_err();
        assert_eq!(
            problems.0,
            ["admin.web_themes_dir: \"/srv/themes\" does not exist"]
        );
        let file = MemFs::new().with("/srv/themes", "");
        assert_eq!(
            load(&set, &file).unwrap_err().0,
            ["admin.web_themes_dir: \"/srv/themes\" is not a directory"]
        );
        let dir = MemFs::new()
            .with_dir("/srv/themes")
            .with("/srv/themes/arctic.css", nord());
        assert_eq!(load(&set, &dir).unwrap().from_directory(), ["arctic"]);
    }

    #[test]
    fn reads_the_default_directory_beside_the_config_file() {
        let fs = MemFs::new()
            .with_dir(DIR)
            .with(format!("{DIR}/arctic.css"), nord())
            .with(format!("{DIR}/README.md"), "notes")
            .with(format!("{DIR}/.hidden.css"), "not read")
            .with_dir(format!("{DIR}/old.css"))
            .with(format!("{DIR}/old.css/x.css"), "not read");
        let catalogue = load(&settings(), &fs).unwrap();
        assert_eq!(catalogue.from_directory(), ["arctic"]);
        let arctic = catalogue.find("arctic", Mode::Dark).unwrap();
        assert_eq!(arctic.title, "arctic");
        assert!(arctic.from_dir);
        assert_eq!(
            arctic.tokens,
            catalogue.find("nord", Mode::Dark).unwrap().tokens
        );
        assert_eq!(names(&catalogue, Mode::Dark).last(), Some(&"arctic"));
        // A key may name it.
        let mut set = settings();
        set.dark = "arctic".to_owned();
        assert_eq!(load(&set, &fs).unwrap().default_name(Mode::Dark), "arctic");
    }

    #[test]
    fn each_bad_file_is_a_problem_naming_it() {
        let short = nord().replace("--oc-red: #bf616a;", "--oc-red: #b66;");
        let modeless = nord().replace("color-scheme: dark;", "");
        let failing = "color-scheme: dark;\n--oc-background: #1a1a1a;\n--oc-foreground: #808080;\n\
                       --oc-accent: #8888ff;\n--oc-red: #ff8888;\n--oc-green: #88ff88;\n\
                       --oc-yellow: #ffff88;\n--oc-blue: #8888ff;\n--oc-purple: #ff88ff;\n";
        let fs = MemFs::new()
            .with_dir(DIR)
            .with(format!("{DIR}/Arctic.css"), nord())
            .with(format!("{DIR}/big.css"), " ".repeat(MAX_BYTES + 1))
            .with(format!("{DIR}/dim.css"), failing)
            .with(format!("{DIR}/joedocs.css"), nord())
            .with(format!("{DIR}/modeless.css"), modeless)
            .with(format!("{DIR}/nord.css"), nord())
            .with(format!("{DIR}/short.css"), short)
            .with(format!("{DIR}/{}.css", "a".repeat(41)), nord())
            .with(format!("{DIR}/fine.css"), nord());
        let problems = load(&settings(), &fs).unwrap_err().0;
        let long = "a".repeat(41);
        assert_eq!(
            problems,
            [
                format!(
                    "{DIR}/Arctic.css: the theme name \"Arctic\" is not 1 to 40 of a-z, 0-9 and -"
                ),
                format!(
                    "{DIR}/{long}.css: the theme name \"{long}\" is not 1 to 40 of a-z, 0-9 and -"
                ),
                format!("{DIR}/big.css: larger than 65536 bytes"),
                format!(
                    "{DIR}/dim.css: refused: pair 1, --text on --bg, cannot reach 4.5:1 (it is 4.41:1)"
                ),
                format!(
                    "{DIR}/joedocs.css: \"joedocs\" is a bundled theme's name; rename the file"
                ),
                format!(
                    "{DIR}/modeless.css: no `color-scheme: light;` or `color-scheme: dark;` line"
                ),
                format!("{DIR}/nord.css: \"nord\" is a bundled theme's name; rename the file"),
                format!("{DIR}/short.css: line 55: `--oc-red` is not a colour of the form #rrggbb"),
            ]
        );
        assert_eq!(
            load(
                &settings(),
                &MemFs::new()
                    .with_dir(DIR)
                    .with(format!("{DIR}/fine.css"), nord())
            )
            .unwrap()
            .from_directory(),
            ["fine"]
        );
    }

    /// A store whose listing says every file is 10 bytes, as one that
    /// grew after it was listed would, and whose unbounded read fails.
    struct GrewAfterListing(MemFs);

    impl FileSystem for GrewAfterListing {
        fn is_file(&self, path: &Path) -> bool {
            self.0.is_file(path)
        }
        fn read_to_string(&self, _: &Path) -> std::io::Result<String> {
            Err(std::io::Error::other("an unbounded read"))
        }
        fn read_to_string_limited(&self, path: &Path, limit: usize) -> std::io::Result<String> {
            self.0.read_to_string_limited(path, limit)
        }
        fn is_dir(&self, path: &Path) -> bool {
            self.0.is_dir(path)
        }
        fn read_dir(&self, path: &Path) -> std::io::Result<Vec<crate::fs::DirEntry>> {
            let mut entries = self.0.read_dir(path)?;
            for entry in &mut entries {
                entry.len = 10;
            }
            Ok(entries)
        }
    }

    #[test]
    fn a_file_larger_than_its_listing_is_read_only_to_the_limit() {
        let big = format!("{}{}", nord(), " ".repeat(MAX_BYTES));
        let fs = GrewAfterListing(
            MemFs::new()
                .with_dir(DIR)
                .with(format!("{DIR}/big.css"), big),
        );
        let problems = Catalogue::load(&settings(), Some(Path::new(CONFIG)), &fs)
            .unwrap_err()
            .0;
        assert_eq!(
            problems,
            [format!("{DIR}/big.css: larger than 65536 bytes")]
        );
    }

    #[test]
    fn the_keys_must_name_a_theme_of_their_mode() {
        let mut set = settings();
        set.light = "nope".to_owned();
        set.dark = "catppuccin-latte".to_owned();
        let problems = load(&set, &MemFs::new()).unwrap_err();
        assert_eq!(
            problems.0,
            [
                "admin.web_theme_light: there is no light theme \"nope\"; \
                 the light themes are joedocs, catppuccin-latte, flexoki-light, lupine, \
                 rose-pine, white",
                "admin.web_theme_dark: \"catppuccin-latte\" is a light theme; \
                 the dark themes are joedocs, catppuccin, gruvbox-material, jade-horse, nord, \
                 tokyo-night",
            ]
        );
        assert!(
            problems
                .to_string()
                .starts_with("the themes cannot be loaded: admin.web_theme_light:")
        );
        let mut good = settings();
        good.light = "catppuccin-latte".to_owned();
        good.dark = "tokyo-night".to_owned();
        let catalogue = load(&good, &MemFs::new()).unwrap();
        assert_eq!(catalogue.default_name(Mode::Light), "catppuccin-latte");
        assert_eq!(catalogue.default_name(Mode::Dark), "tokyo-night");
    }

    #[test]
    fn the_keys_take_the_newer_bundled_themes() {
        // JD-105 amendment 01: White and Jade Horse as the server's default.
        let mut set = settings();
        set.light = "white".to_owned();
        set.dark = "jade-horse".to_owned();
        let catalogue = load(&set, &MemFs::new()).unwrap();
        assert_eq!(
            catalogue.default_slots(),
            Slots {
                light: "white".to_owned(),
                dark: "jade-horse".to_owned()
            }
        );
    }

    #[test]
    fn the_bundled_catalogue_falls_back_to_joedocs() {
        let mut set = settings();
        set.light = "catppuccin-latte".to_owned();
        set.dark = "arctic".to_owned();
        let catalogue = Catalogue::bundled(&set);
        assert_eq!(catalogue.default_name(Mode::Light), "catppuccin-latte");
        assert_eq!(catalogue.default_name(Mode::Dark), "joedocs");
        assert_eq!(Settings::of(&AdminConfig::default()), settings());
    }

    #[test]
    fn the_stylesheet_sets_each_themes_slot_variables() {
        let fs = MemFs::new()
            .with_dir(DIR)
            .with(format!("{DIR}/arctic.css"), nord());
        let catalogue = load(&settings(), &fs).unwrap();
        let css = catalogue.stylesheet();
        let nord = catalogue
            .find("nord", Mode::Dark)
            .unwrap()
            .tokens
            .clone()
            .unwrap();
        let mut block = String::from(":root[data-dark=\"nord\"] {\n");
        for token in Token::ALL {
            let _ = writeln!(block, "  --d-{}: {};", token.name(), nord.get(token));
        }
        block.push_str("}\n");
        assert!(css.contains(&block), "{css}");
        assert!(css.contains(":root[data-light=\"catppuccin-latte\"] {\n  --l-bg: #eff1f5;\n"));
        assert!(css.contains(":root[data-dark=\"arctic\"] {\n"));
        assert!(!css.contains("joedocs\""));
        // One block per theme with tokens: five bundled dark, five bundled
        // light, and the directory's.
        assert_eq!(css.matches(" {\n").count(), 11);
        assert_eq!(css.matches(";\n").count(), 11 * Token::ALL.len());
        assert_eq!(
            catalogue.default_slots(),
            Slots {
                light: "joedocs".to_owned(),
                dark: "joedocs".to_owned()
            }
        );
    }

    /// The value `themes.css` gives a theme's `variable`.
    fn value(catalogue: &Catalogue, theme: &str, variable: &str) -> String {
        let css = catalogue.stylesheet();
        let (_, block) = css.split_once(&format!("=\"{theme}\"] {{\n")).unwrap();
        let (block, _) = block.split_once("}\n").unwrap();
        block
            .lines()
            .find_map(|line| line.trim().strip_prefix(&format!("{variable}: ")))
            .and_then(|value| value.strip_suffix(';'))
            .unwrap_or_else(|| panic!("{theme} has no {variable}"))
            .to_owned()
    }

    /// A theme named `mine`, from Nord (dark) or Catppuccin Latte (light)
    /// with `lines` added.
    fn mine(mode: Mode, lines: &str) -> Result<Catalogue, Problems> {
        let from = match mode {
            Mode::Dark => "nord",
            Mode::Light => "catppuccin-latte",
        };
        let from = BUNDLED.iter().find(|b| b.name == from).unwrap().palette;
        let fs = MemFs::new()
            .with_dir(DIR)
            .with(format!("{DIR}/mine.css"), format!("{lines}\n{from}"));
        load(&settings(), &fs)
    }

    /// JD-179 D-22: a theme that sets neither colour has the orange of a
    /// request for approval that 0.7.9 had, and the blue-green of questions.
    #[test]
    fn a_theme_without_the_two_lines_has_the_built_in_colours() {
        let catalogue = Catalogue::bundled(&settings());
        for bundled in &BUNDLED {
            let mode = parse(bundled.palette).unwrap().mode();
            let (slot, request, questions) = match mode {
                Mode::Light => ("l", "#e65100", "#007c91"),
                Mode::Dark => ("d", "#ff7a00", "#2fd4f0"),
            };
            let of = |token| value(&catalogue, bundled.name, &format!("--{slot}-{token}"));
            assert_eq!(of("request"), request, "{}", bundled.name);
            assert_eq!(of("questions"), questions, "{}", bundled.name);
        }
        // A line whose value is no colour was let through before, and is.
        let css = "--oc-request: orange;\n--oc-questions: var(--x);";
        let catalogue = mine(Mode::Dark, css).unwrap();
        assert_eq!(value(&catalogue, "mine", "--d-request"), "#ff7a00");
        assert_eq!(value(&catalogue, "mine", "--d-questions"), "#2fd4f0");
    }

    #[test]
    fn a_theme_file_can_set_either_colour_or_both() {
        let of = |mode, lines: &str| {
            let catalogue = mine(mode, lines).unwrap();
            let slot = if mode == Mode::Light { "l" } else { "d" };
            ["request", "questions"]
                .map(|token| value(&catalogue, "mine", &format!("--{slot}-{token}")))
        };
        assert_eq!(
            of(Mode::Dark, "--oc-request: #FFB000;"),
            ["#ffb000", "#2fd4f0"]
        );
        assert_eq!(
            of(Mode::Dark, "--oc-questions: #c0a0ff;"),
            ["#ff7a00", "#c0a0ff"]
        );
        assert_eq!(
            of(
                Mode::Light,
                "--oc-request: #b04000;\n--oc-questions: #5030c0;"
            ),
            ["#b04000", "#5030c0"]
        );
        // The rest of the theme stays as it was.
        let plain = mine(Mode::Dark, "").unwrap();
        let set = mine(Mode::Dark, "--oc-request: #ffb000;").unwrap();
        assert_eq!(
            value(&plain, "mine", "--d-accent"),
            value(&set, "mine", "--d-accent")
        );
    }

    /// Too light on a light page, too dark on a dark one: moved until it
    /// reaches 3:1 on the page and on a card, and not further.
    #[test]
    fn a_colour_that_is_too_faint_is_moved_until_it_is_seen() {
        use super::colour::{Rgb, contrast};
        for (mode, slot, lines) in [
            (Mode::Light, "l", "--oc-request: #ffd9a0;"),
            (Mode::Dark, "d", "--oc-request: #402000;"),
        ] {
            let catalogue = mine(mode, lines).unwrap();
            let rgb = |token: &str| {
                Rgb::parse(&value(&catalogue, "mine", &format!("--{slot}-{token}"))).unwrap()
            };
            assert!(!lines.contains(&rgb("request").to_string()));
            let least = ["bg", "surface"]
                .map(|ground| contrast(rgb("request"), rgb(ground)))
                .into_iter()
                .fold(f64::MAX, f64::min);
            assert!((3.0..3.2).contains(&least), "{mode:?}: {least:.2}");
        }
    }

    /// A file that says `dark` over a white page moves its colours lighter,
    /// where none can be seen: they become the text's colour, and the theme
    /// is taken as before.
    #[test]
    fn a_colour_that_no_step_can_mend_takes_the_texts_colour() {
        let text = "color-scheme: dark;\n--oc-background: #ffffff;\n--oc-foreground: #101010;\n\
                    --oc-accent: #0000a0;\n--oc-red: #900000;\n--oc-green: #004000;\n\
                    --oc-yellow: #403000;\n--oc-blue: #0000a0;\n--oc-purple: #500050;\n";
        let fs = MemFs::new()
            .with_dir(DIR)
            .with(format!("{DIR}/mine.css"), text);
        let catalogue = load(&settings(), &fs).unwrap();
        for token in ["request", "questions"] {
            let token = format!("--d-{token}");
            assert_eq!(value(&catalogue, "mine", &token), "#101010", "{token}");
        }
    }

    #[test]
    fn a_line_with_a_broken_colour_is_a_problem_that_names_it() {
        for (key, broken) in [("request", "#e65"), ("questions", "#00zz91")] {
            let problems = mine(Mode::Light, &format!("--oc-{key}: {broken};")).unwrap_err();
            assert_eq!(
                problems.0,
                [format!(
                    "{DIR}/mine.css: line 1: `--oc-{key}` is not a colour of the form #rrggbb"
                )]
            );
        }
    }

    #[test]
    fn the_page_colours_are_the_default_light_themes() {
        let mut set = settings();
        set.light = JOEDOCS.to_owned();
        let (own, _) = generate::tests::joedocs();
        assert_eq!(
            Catalogue::bundled(&set).page_colours(),
            PageColours {
                bar: own.get(Token::Surface).to_string(),
                page: own.get(Token::Bg).to_string(),
            }
        );
        set.light = "catppuccin-latte".to_owned();
        let catalogue = Catalogue::bundled(&set);
        let theme = catalogue.find("catppuccin-latte", Mode::Light).unwrap();
        let tokens = theme.tokens.as_ref().unwrap();
        assert_eq!(
            catalogue.page_colours().page,
            tokens.get(Token::Bg).to_string()
        );
    }

    #[test]
    fn a_users_choice_takes_a_slot_only_when_it_names_a_theme_of_its_mode() {
        let mut set = settings();
        set.dark = "tokyo-night".to_owned();
        let catalogue = load(&set, &MemFs::new()).unwrap();
        let choice = |light: Option<&str>, dark: Option<&str>| crate::store::ThemeChoice {
            light: light.map(str::to_owned),
            dark: dark.map(str::to_owned),
        };
        let slots = |light: &str, dark: &str| Slots {
            light: light.to_owned(),
            dark: dark.to_owned(),
        };
        assert_eq!(
            catalogue.slots(&choice(None, None)),
            slots("joedocs", "tokyo-night")
        );
        assert_eq!(
            catalogue.slots(&choice(Some("catppuccin-latte"), Some("nord"))),
            slots("catppuccin-latte", "nord")
        );
        assert_eq!(
            catalogue.slots(&choice(Some("nord"), Some("arctic"))),
            slots("joedocs", "tokyo-night"),
            "nord is dark only; arctic is no theme"
        );
        assert_eq!(
            catalogue.slots(&choice(Some("joedocs"), Some("joedocs"))),
            slots("joedocs", "joedocs")
        );
    }

    #[test]
    fn theme_names_are_short_slugs() {
        assert!(is_theme_name("tokyo-night"));
        assert!(is_theme_name(&"a".repeat(40)));
        for bad in ["", "Nord", "a b", "a_b", "a.b", "é"] {
            assert!(!is_theme_name(bad), "{bad:?}");
        }
        assert!(!is_theme_name(&"a".repeat(41)));
    }

    #[test]
    fn bundles_ten_named_palettes_of_the_right_modes() {
        let mut names: Vec<_> = BUNDLED.iter().map(|b| b.name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), BUNDLED.len());
        for bundled in &BUNDLED {
            assert!(
                bundled
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
                "{}",
                bundled.name
            );
            assert!(bundled.title.len() >= 3, "{}", bundled.name);
            let mode = parse(bundled.palette).unwrap().mode();
            let light = [
                "catppuccin-latte",
                "flexoki-light",
                "lupine",
                "rose-pine",
                "white",
            ]
            .contains(&bundled.name);
            assert_eq!(
                mode,
                if light { Mode::Light } else { Mode::Dark },
                "{}",
                bundled.name
            );
        }
    }
}
