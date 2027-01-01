//! The interface's static files, compiled into the binary. Each is served at
//! `/admin/assets/<hash>/<name>`, where `<hash>` is the first 16 hex digits
//! of its SHA-256, so a file can be cached for a year and a new release
//! still loads its own copy. `themes.css` and the web app manifest are made
//! when the server starts ([`Generated`]) and served the same way.

use std::sync::{Arc, LazyLock};

use axum::body::Bytes;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse as _, Response};
use sha2::{Digest as _, Sha256};

use super::themes::{PageColours, Slots};

/// One embedded file.
struct Asset {
    name: &'static str,
    content_type: &'static str,
    bytes: &'static [u8],
}

const FILES: &[Asset] = &[
    Asset {
        name: "app.css",
        content_type: "text/css; charset=utf-8",
        bytes: include_bytes!("assets/app.css"),
    },
    Asset {
        name: "app.js",
        content_type: "text/javascript; charset=utf-8",
        bytes: include_bytes!("assets/app.js"),
    },
    Asset {
        name: "board.js",
        content_type: "text/javascript; charset=utf-8",
        bytes: include_bytes!("assets/board.js"),
    },
    Asset {
        name: "filters.js",
        content_type: "text/javascript; charset=utf-8",
        bytes: include_bytes!("assets/filters.js"),
    },
    Asset {
        name: "document.js",
        content_type: "text/javascript; charset=utf-8",
        bytes: include_bytes!("assets/document.js"),
    },
    Asset {
        name: "answers.js",
        content_type: "text/javascript; charset=utf-8",
        bytes: include_bytes!("assets/answers.js"),
    },
    Asset {
        name: "editor.js",
        content_type: "text/javascript; charset=utf-8",
        bytes: include_bytes!("assets/editor.js"),
    },
    Asset {
        name: "htmx.min.js",
        content_type: "text/javascript; charset=utf-8",
        bytes: include_bytes!("assets/vendor/htmx.min.js"),
    },
    Asset {
        name: "favicon.ico",
        content_type: "image/x-icon",
        bytes: include_bytes!("assets/favicon.ico"),
    },
    Asset {
        name: "favicon.svg",
        content_type: "image/svg+xml",
        bytes: include_bytes!("assets/favicon.svg"),
    },
    Asset {
        name: "apple-touch-icon.png",
        content_type: "image/png",
        bytes: include_bytes!("assets/apple-touch-icon.png"),
    },
    Asset {
        name: "android-chrome-192x192.png",
        content_type: "image/png",
        bytes: include_bytes!("assets/android/android-chrome-192x192.png"),
    },
    Asset {
        name: "android-chrome-512x512.png",
        content_type: "image/png",
        bytes: include_bytes!("assets/android/android-chrome-512x512.png"),
    },
    Asset {
        name: "pele.global.js",
        content_type: "text/javascript; charset=utf-8",
        bytes: include_bytes!("assets/vendor/pele.global.js"),
    },
    Asset {
        name: "highlight.min.js",
        content_type: "text/javascript; charset=utf-8",
        bytes: include_bytes!("assets/vendor/highlight.min.js"),
    },
];

/// Where each file is served.
static PATHS: LazyLock<Vec<String>> = LazyLock::new(|| {
    FILES
        .iter()
        .map(|asset| {
            let digest = Sha256::digest(asset.bytes);
            let hash = crate::auth::hex(&digest[..8]);
            format!("/admin/assets/{hash}/{}", asset.name)
        })
        .collect()
});

/// The URL of the embedded file `name`, or `""` for an unknown name.
#[must_use]
pub fn url(name: &str) -> &'static str {
    FILES
        .iter()
        .position(|asset| asset.name == name)
        .and_then(|i| PATHS.get(i))
        .map_or("", String::as_str)
}

/// The URLs the base template links, and the theme names it puts on
/// `<html>`.
#[derive(Debug, Clone)]
pub struct Urls {
    /// `app.css`.
    pub css: &'static str,
    /// `themes.css`, generated when the server started.
    pub themes: Arc<str>,
    /// The page's `data-light` and `data-dark`.
    pub(crate) slots: Slots,
    /// `app.js`.
    pub js: &'static str,
    /// `htmx.min.js`.
    pub htmx: &'static str,
    /// `pele.global.js`, loaded only by pages with a Mermaid diagram.
    pub pele: &'static str,
    /// `board.js`, loaded only by the Board.
    pub board: &'static str,
    /// `filters.js`, the filter parts (JD-71), loaded by the Board and by
    /// Documents, Search and Archive (their project picker).
    pub filters: &'static str,
    /// `document.js`, loaded only by a document's latest revision.
    pub document: &'static str,
    /// `answers.js`, loaded by a document's latest revision for a person
    /// who may answer its questions.
    pub answers: &'static str,
    /// `editor.js`, the Markdown editor (JD-141), loaded only by pages
    /// with one.
    pub editor: &'static str,
    /// `favicon.ico`: 16, 32 and 48 pixels, transparent, drawn from
    /// `favicon.svg` with `rsvg-convert` and `magick` (the developer guide's
    /// Icons has the commands).
    pub icon: &'static str,
    /// `favicon.svg`, the maintainer's, with a transparent background, for
    /// browsers that draw it at any size.
    pub icon_svg: &'static str,
    /// `apple-touch-icon.png`, 180 pixels and opaque, from the maintainer's
    /// icon set, for phone home screens.
    pub touch_icon: &'static str,
    /// The web app manifest, generated when the server started.
    pub manifest: Arc<str>,
}

/// The URLs of the files every page links, with `look`'s themes.
#[must_use]
pub(crate) fn urls(look: &Look) -> Urls {
    Urls {
        css: url("app.css"),
        themes: Arc::clone(&look.themes),
        slots: look.slots.clone(),
        js: url("app.js"),
        htmx: url("htmx.min.js"),
        pele: url("pele.global.js"),
        board: url("board.js"),
        filters: url("filters.js"),
        document: url("document.js"),
        answers: url("answers.js"),
        editor: url("editor.js"),
        icon: url("favicon.ico"),
        icon_svg: url("favicon.svg"),
        touch_icon: url("apple-touch-icon.png"),
        manifest: Arc::clone(&look.manifest),
    }
}

/// How a page looks: the address of `themes.css`, the page's theme names,
/// and the address of the web app manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Look {
    /// Where `themes.css` is served.
    pub(crate) themes: Arc<str>,
    /// The page's `data-light` and `data-dark`.
    pub(crate) slots: Slots,
    /// Where the manifest is served.
    pub(crate) manifest: Arc<str>,
}

/// A file made when the server starts (`themes.css`, the manifest), served
/// at `/admin/assets/<hash>/<name>` as the embedded files are.
#[derive(Debug)]
pub(crate) struct Generated {
    path: Arc<str>,
    content_type: &'static str,
    /// Shared, so serving it clones a reference count, not the text.
    bytes: Bytes,
}

impl Generated {
    /// `text`, served as the stylesheet `name`.
    pub(crate) fn stylesheet(name: &str, text: String) -> Self {
        Self::new(name, "text/css; charset=utf-8", text)
    }

    /// The web app manifest (JD-156 REQ-08): it lets a phone install the
    /// interface as an app, in the `colours` of the default light theme.
    pub(crate) fn manifest(colours: &PageColours) -> Self {
        let icon = |name: &str, sizes: &str| serde_json::json!({ "src": url(name), "sizes": sizes, "type": "image/png" });
        let manifest = serde_json::json!({
            "name": "JoeDocs",
            "short_name": "JoeDocs",
            "start_url": "/admin/",
            "scope": "/admin/",
            "display": "standalone",
            "theme_color": colours.bar,
            "background_color": colours.page,
            "icons": [
                icon("android-chrome-192x192.png", "192x192"),
                icon("android-chrome-512x512.png", "512x512"),
            ],
        });
        Self::new(
            "manifest.webmanifest",
            "application/manifest+json",
            manifest.to_string(),
        )
    }

    fn new(name: &str, content_type: &'static str, text: String) -> Self {
        let digest = Sha256::digest(text.as_bytes());
        let hash = crate::auth::hex(&digest[..8]);
        Self {
            path: format!("/admin/assets/{hash}/{name}").into(),
            content_type,
            bytes: Bytes::from(text.into_bytes()),
        }
    }

    /// Where it is served.
    pub(crate) fn path(&self) -> &Arc<str> {
        &self.path
    }
}

/// Whether `path` is under the assets prefix.
#[must_use]
pub fn is_asset_path(path: &str) -> bool {
    path.starts_with("/admin/assets/")
}

/// The reply for an asset `path`: the file with a year-long immutable cache,
/// one of `generated` included, or `404` for an unknown file or a stale
/// hash.
#[must_use]
pub(crate) fn serve(path: &str, generated: &[&Generated]) -> Response {
    if let Some(file) = generated.iter().find(|file| path == &*file.path) {
        return reply(file.bytes.clone(), file.content_type);
    }
    let Some(i) = PATHS.iter().position(|p| p == path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let asset = &FILES[i];
    reply(Bytes::from_static(asset.bytes), asset.content_type)
}

/// `bytes` with the asset headers. An embedded file's bytes are borrowed
/// from the binary and a generated file's are shared, so neither is copied.
fn reply(bytes: Bytes, content_type: &'static str) -> Response {
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_grids_fold_away_empty_columns_so_cards_widen_with_the_page() {
        // auto-fill would keep empty columns on a wide page (full width,
        // JD-103), so the cards would get narrower as the page got wider.
        let css = include_str!("assets/app.css");
        for selector in [".cards {", ".key-cards {"] {
            let rule = css
                .lines()
                .find(|line| line.starts_with(selector))
                .unwrap_or_else(|| panic!("no {selector} rule"));
            assert!(rule.contains("repeat(auto-fit,"), "{rule}");
        }
    }

    fn look(generated: &Generated) -> Look {
        Look {
            themes: Arc::clone(generated.path()),
            slots: Slots {
                light: "joedocs".to_owned(),
                dark: "nord".to_owned(),
            },
            manifest: "/admin/assets/0/manifest.webmanifest".into(),
        }
    }

    #[test]
    fn every_file_has_a_hashed_url() {
        let generated = Generated::stylesheet("themes.css", ":root {}\n".to_owned());
        let urls = urls(&look(&generated));
        for (url, name) in [
            (urls.css, "app.css"),
            (urls.js, "app.js"),
            (urls.htmx, "htmx.min.js"),
            (url("highlight.min.js"), "highlight.min.js"),
            (urls.editor, "editor.js"),
            (urls.icon, "favicon.ico"),
            (urls.icon_svg, "favicon.svg"),
            (urls.touch_icon, "apple-touch-icon.png"),
        ] {
            assert!(url.starts_with("/admin/assets/"), "{url}");
            assert!(url.ends_with(&format!("/{name}")), "{url}");
            assert_eq!(url.len(), "/admin/assets/".len() + 16 + 1 + name.len());
            assert_eq!(serve(url, &[&generated]).status(), StatusCode::OK);
        }
        assert_eq!(url("nope"), "");
        assert_eq!(
            serve("/admin/assets/x/app.css", &[&generated]).status(),
            StatusCode::NOT_FOUND
        );
    }

    /// The body of `reply`, as the server sends it.
    async fn body(reply: Response) -> axum::body::Bytes {
        axum::body::to_bytes(reply.into_body(), usize::MAX)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn assets_are_served_without_copying_their_bytes() {
        // Two replies held at once share one buffer; copies would need two.
        let generated = Generated::stylesheet("themes.css", ":root {}\n".to_owned());
        let embedded = PATHS[0].as_str();
        let one = body(serve(embedded, &[&generated])).await;
        let two = body(serve(embedded, &[&generated])).await;
        assert_eq!(&one[..], FILES[0].bytes);
        assert_eq!(one.as_ptr(), two.as_ptr(), "the embedded bytes, borrowed");
        let path = generated.path().to_string();
        let first = body(serve(&path, &[&generated])).await;
        let second = body(serve(&path, &[&generated])).await;
        assert_eq!(&first[..], b":root {}\n");
        assert_eq!(first.as_ptr(), second.as_ptr(), "one stylesheet, shared");
    }

    #[test]
    fn a_generated_stylesheet_is_served_at_its_hash() {
        let generated = Generated::stylesheet("themes.css", ":root {}\n".to_owned());
        let path = generated.path().to_string();
        assert!(path.starts_with("/admin/assets/"), "{path}");
        assert!(path.ends_with("/themes.css"), "{path}");
        assert_eq!(
            path.len(),
            "/admin/assets/".len() + 16 + "/themes.css".len()
        );
        let other = Generated::stylesheet("themes.css", ":root { }\n".to_owned());
        assert_ne!(other.path(), generated.path(), "the hash follows the text");
        let urls = urls(&look(&generated));
        assert_eq!(&*urls.themes, path);
        assert_eq!(urls.slots.dark, "nord");
        let reply = serve(&path, &[&generated]);
        assert_eq!(reply.status(), StatusCode::OK);
        assert_eq!(
            reply
                .headers()
                .get(header::CONTENT_TYPE)
                .map(HeaderValue::as_bytes),
            Some(&b"text/css; charset=utf-8"[..])
        );
        assert_eq!(
            serve(&path, &[&other]).status(),
            StatusCode::NOT_FOUND,
            "another server's stylesheet"
        );
    }
}
