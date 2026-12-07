//! Reads a palette in the format `omarchy-theme-css <name>` prints: a CSS
//! rule whose lines are `color-scheme: light;` (or `dark`) and custom
//! properties `--oc-<key>: #rrggbb;`.
//!
//! The text is read as data, never as CSS: only those two kinds of line are
//! looked at, every other line is ignored, and nothing from the file reaches
//! a stylesheet except through the generator's own hex output (JD-104
//! R3-MED-01).

use std::collections::BTreeMap;

use super::colour::Rgb;

/// The most a palette file may hold, in bytes (JD-105 D-15).
pub(crate) const MAX_BYTES: usize = 64 * 1024;

/// The colours every palette must have.
pub(crate) const REQUIRED: [&str; 8] = [
    "background",
    "foreground",
    "accent",
    "red",
    "green",
    "yellow",
    "blue",
    "purple",
];

/// Whether a theme is for light mode or dark mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Mode {
    /// A light theme.
    Light,
    /// A dark theme.
    Dark,
}

impl Mode {
    /// `light` or `dark`.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// A palette: its mode and its colours by key (`background`, `red`, ...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Palette {
    mode: Mode,
    colours: BTreeMap<String, Rgb>,
}

impl Palette {
    /// The palette's mode.
    pub(crate) fn mode(&self) -> Mode {
        self.mode
    }

    /// A colour by key. Every key in [`REQUIRED`] is present.
    pub(crate) fn get(&self, key: &str) -> Option<Rgb> {
        self.colours.get(key).copied()
    }
}

/// Why a palette was not read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum PaletteError {
    /// The text is longer than [`MAX_BYTES`].
    #[error("larger than {MAX_BYTES} bytes")]
    TooLarge,
    /// No `color-scheme: light;` or `color-scheme: dark;` line.
    #[error("no `color-scheme: light;` or `color-scheme: dark;` line")]
    NoMode,
    /// A required colour is missing.
    #[error("no `--oc-{0}` colour")]
    Missing(&'static str),
    /// An `--oc-` line has a `#` value that is not six hex digits.
    #[error("line {line}: `--oc-{key}` is not a colour of the form #rrggbb")]
    BadColour {
        /// The line number, from 1.
        line: usize,
        /// The key on that line.
        key: String,
    },
}

/// Reads a palette from text.
///
/// # Errors
///
/// [`PaletteError`] when the text is too large, has no mode, has a `#`
/// value that is not `#rrggbb`, or lacks a required colour.
pub(crate) fn parse(text: &str) -> Result<Palette, PaletteError> {
    if text.len() > MAX_BYTES {
        return Err(PaletteError::TooLarge);
    }
    let mut mode = None;
    let mut colours = BTreeMap::new();
    for (index, line) in text.lines().enumerate() {
        let Some((name, value)) = declaration(line) else {
            continue;
        };
        if name == "color-scheme" {
            match value {
                "light" => mode = Some(Mode::Light),
                "dark" => mode = Some(Mode::Dark),
                _ => {}
            }
        } else if let Some(key) = name.strip_prefix("--oc-") {
            let is_key = !key.is_empty()
                && key
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            if !is_key || !value.starts_with('#') {
                continue;
            }
            let colour = Rgb::parse(value).ok_or_else(|| PaletteError::BadColour {
                line: index + 1,
                key: key.to_owned(),
            })?;
            colours.insert(key.to_owned(), colour);
        }
    }
    let mode = mode.ok_or(PaletteError::NoMode)?;
    if let Some(key) = REQUIRED.into_iter().find(|key| !colours.contains_key(*key)) {
        return Err(PaletteError::Missing(key));
    }
    Ok(Palette { mode, colours })
}

/// A line of the form `<name>: <value>;`, trimmed; `None` for any other.
fn declaration(line: &str) -> Option<(&str, &str)> {
    let body = line.trim().strip_suffix(';')?;
    let (name, value) = body.split_once(':')?;
    Some((name.trim(), value.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NORD: &str = "/* Omarchy theme: nord */
:root {
  color-scheme: dark;
  --oc-accent: #81a1c1;
  --oc-background: #2e3440;
  --oc-blue: #81A1C1;
  --oc-foreground: #d8dee9;
  --oc-green: #a3be8c;
  --oc-mode: dark;
  --oc-muted: #4c566a;
  --oc-purple: #b48ead;
  --oc-red: #bf616a;
  --oc-theme_type: dark;
  --oc-yellow: #ebcb8b;
}
";

    fn without(key: &str) -> String {
        NORD.lines()
            .filter(|line| !line.trim_start().starts_with(&format!("--oc-{key}:")))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn reads_the_script_format() {
        let palette = parse(NORD).unwrap();
        assert_eq!(palette.mode(), Mode::Dark);
        assert_eq!(palette.get("background").unwrap().to_string(), "#2e3440");
        assert_eq!(palette.get("blue").unwrap().to_string(), "#81a1c1");
        assert_eq!(palette.get("muted").unwrap().to_string(), "#4c566a");
        // Values that are not colours are not colours.
        assert_eq!(palette.get("mode"), None);
        assert_eq!(palette.get("theme_type"), None);
        let light = NORD.replace("color-scheme: dark;", "color-scheme: light;");
        assert_eq!(parse(&light).unwrap().mode(), Mode::Light);
    }

    #[test]
    fn ignores_everything_else() {
        let noisy = NORD.replace(
            "  --oc-red: #bf616a;\n",
            "  --oc-red: #bf616a;\n  background: url(https://example.com/x.png);\n\
             body { color: red; }\n  --other: #123456;\n  @import \"x.css\";\n",
        );
        let palette = parse(&noisy).unwrap();
        assert_eq!(palette, parse(NORD).unwrap());
        assert_eq!(palette.get("other"), None);
    }

    #[test]
    fn refuses_a_colour_that_is_not_six_digits() {
        let short = NORD.replace("--oc-red: #bf616a;", "--oc-red: #b66;");
        assert_eq!(
            parse(&short),
            Err(PaletteError::BadColour {
                line: 12,
                key: "red".into()
            })
        );
        assert_eq!(
            parse(&short).unwrap_err().to_string(),
            "line 12: `--oc-red` is not a colour of the form #rrggbb"
        );
    }

    #[test]
    fn refuses_a_palette_without_its_mode() {
        let none = NORD.replace("  color-scheme: dark;\n", "");
        assert_eq!(parse(&none), Err(PaletteError::NoMode));
        let odd = NORD.replace("color-scheme: dark;", "color-scheme: light dark;");
        assert_eq!(parse(&odd), Err(PaletteError::NoMode));
    }

    #[test]
    fn refuses_a_palette_without_a_required_colour() {
        for key in REQUIRED {
            assert_eq!(
                parse(&without(key)),
                Err(PaletteError::Missing(key)),
                "{key}"
            );
        }
        assert_eq!(
            parse(&without("red")).unwrap_err().to_string(),
            "no `--oc-red` colour"
        );
    }

    #[test]
    fn refuses_text_over_the_limit() {
        let mut big = NORD.to_owned();
        big.push_str(&" ".repeat(MAX_BYTES - big.len()));
        assert!(parse(&big).is_ok());
        big.push(' ');
        assert_eq!(parse(&big), Err(PaletteError::TooLarge));
    }
}
