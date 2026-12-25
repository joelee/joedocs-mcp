//! The side menu's icons (JD-103), and those of buttons (JD-159): one
//! inline SVG sprite per page.
//!
//! Each icon in `assets/icons/menu_<name>.svg` becomes a `<symbol
//! id="icon-<name>">`, used by `<use href="#icon-<name>">` beside its menu
//! item. The icons colour themselves with the `--icon-*` tokens in
//! `app.css`, which reach an SVG only inside the page (as an `<img>` it
//! would show its light fallbacks in both themes). A button's icon,
//! `assets/icons/button_<name>.svg`, is drawn in `currentColor`, its
//! button's text colour.

use std::sync::LazyLock;

/// Each icon's name (its symbol is `icon-<name>`) and its SVG file.
const ICONS: [(&str, &str); 12] = [
    ("overview", include_str!("assets/icons/menu_overview.svg")),
    ("board", include_str!("assets/icons/menu_board.svg")),
    ("documents", include_str!("assets/icons/menu_documents.svg")),
    ("projects", include_str!("assets/icons/menu_projects.svg")),
    ("api_keys", include_str!("assets/icons/menu_api_keys.svg")),
    ("users", include_str!("assets/icons/menu_users.svg")),
    ("skills", include_str!("assets/icons/menu_skills.svg")),
    ("audit", include_str!("assets/icons/menu_audit.svg")),
    ("archive", include_str!("assets/icons/menu_archive.svg")),
    (
        "maintenance",
        include_str!("assets/icons/menu_maintenance.svg"),
    ),
    ("new", include_str!("assets/icons/button_new.svg")),
    ("upload", include_str!("assets/icons/button_upload.svg")),
];

static SPRITE: LazyLock<String> = LazyLock::new(|| {
    let symbols: Vec<String> = ICONS
        .iter()
        .filter_map(|(name, svg)| symbol(name, svg))
        .collect();
    format!(
        "<svg class=\"sprite\" aria-hidden=\"true\" focusable=\"false\">\n{}\n</svg>",
        symbols.join("\n")
    )
});

/// The sprite: a hidden `<svg>` holding every icon as a `<symbol>`.
pub(crate) fn sprite() -> &'static str {
    &SPRITE
}

/// An icon's `<svg>` as a `<symbol>`: its `viewBox` and its shapes, without
/// its size, so the menu's CSS sizes it. `None` for a file that is not one
/// `<svg>` element with a `viewBox` (the tests check every icon is there).
fn symbol(name: &str, svg: &str) -> Option<String> {
    let start = svg.find("<svg")?;
    let open_end = start + svg[start..].find('>')?;
    let close = svg.rfind("</svg>")?;
    let open = &svg[start..open_end];
    let view_box = open.split("viewBox=\"").nth(1)?.split('"').next()?;
    let body: Vec<&str> = svg[open_end + 1..close]
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    Some(format!(
        "<symbol id=\"icon-{name}\" viewBox=\"{view_box}\" fill=\"none\">\n{}\n</symbol>",
        body.join("\n")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The menu's icons, in its order.
    const NAMES: [&str; 10] = [
        "overview",
        "board",
        "documents",
        "projects",
        "api_keys",
        "users",
        "skills",
        "audit",
        "archive",
        "maintenance",
    ];
    /// The buttons' icons.
    const BUTTONS: [&str; 2] = ["new", "upload"];

    #[test]
    fn the_sprite_holds_each_icon_once_as_a_symbol() {
        let sprite = sprite();
        assert!(
            sprite.starts_with("<svg class=\"sprite\" aria-hidden=\"true\" focusable=\"false\">"),
            "{sprite}"
        );
        assert!(sprite.ends_with("</svg>"), "{sprite}");
        assert_eq!(sprite.matches("<symbol ").count(), 12, "{sprite}");
        assert_eq!(
            sprite.matches("<svg").count(),
            1,
            "no <svg> inside a symbol"
        );
        for name in NAMES {
            let open = format!("<symbol id=\"icon-{name}\" viewBox=\"0 0 128 128\" fill=\"none\">");
            assert_eq!(sprite.matches(&open).count(), 1, "{name}: {sprite}");
        }
        for name in BUTTONS {
            let open = format!("<symbol id=\"icon-{name}\" viewBox=\"0 0 24 24\" fill=\"none\">");
            let symbol = sprite.split(&open).nth(1).unwrap_or_default();
            let symbol = symbol.split("</symbol>").next().unwrap_or_default();
            assert!(symbol.contains("stroke=\"currentColor\""), "{name}");
            assert!(!symbol.contains("--icon-"), "{name}");
        }
        let symbols: Vec<&str> = sprite.split("<symbol ").skip(1).collect();
        for symbol in symbols {
            let tag = symbol.split('>').next().unwrap_or_default();
            assert!(!tag.contains("width="), "{tag}");
            assert!(!tag.contains("height="), "{tag}");
            assert!(symbol.contains("</symbol>"), "{symbol}");
        }
        for unsafe_part in ["style=", "<script", "href=", "xmlns"] {
            assert!(!sprite.contains(unsafe_part), "{unsafe_part}");
        }
    }

    #[test]
    fn every_menu_item_has_an_icon_in_the_sprite() {
        let sprite = sprite();
        for name in crate::web::pages::menu_icons() {
            assert!(
                sprite.contains(&format!("<symbol id=\"icon-{name}\"")),
                "{name}"
            );
        }
        assert_eq!(crate::web::pages::menu_icons(), NAMES);
    }
}
