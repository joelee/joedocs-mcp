//! Themes for the web interface (JD-104, JD-105): palettes for one mode
//! each, read as data, from which the server generates its colour tokens.
//!
//! - [`colour`]: the colour arithmetic (contrast, mixing, OKLCH lightness).
//! - [`palette`]: the reader for the format `omarchy-theme-css` prints.
//! - [`generate`]: the tokens from a palette, and the pair list.

#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the generator and start-up use it from STEP-02 on"
    )
)]

pub(crate) mod colour;
pub(crate) mod generate;
pub(crate) mod palette;

/// A palette compiled into the binary (JD-105 REQ-04): the output of
/// `omarchy-theme-css` in `palettes/<name>.css`, unchanged, with the notice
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
pub(crate) const BUNDLED: [Bundled; 5] = [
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
        name: "gruvbox-material",
        title: "Gruvbox Material",
        palette: include_str!("palettes/gruvbox-material.css"),
    },
    Bundled {
        name: "nord",
        title: "Nord",
        palette: include_str!("palettes/nord.css"),
    },
    Bundled {
        name: "tokyo-night",
        title: "Tokyo Night",
        palette: include_str!("palettes/tokyo-night.css"),
    },
];

#[cfg(test)]
mod tests {
    use super::palette::{Mode, parse};
    use super::*;

    #[test]
    fn bundles_five_named_palettes_of_the_right_modes() {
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
            let light = bundled.name == "catppuccin-latte";
            assert_eq!(
                mode,
                if light { Mode::Light } else { Mode::Dark },
                "{}",
                bundled.name
            );
        }
    }
}
