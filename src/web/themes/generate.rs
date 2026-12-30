//! Generates the interface's colour tokens from a palette (JD-104 r7 § 9), and
//! keeps the pair list: which text token sits on which background token,
//! and the contrast it needs.
//!
//! Most tokens are mixes of the palette's background, foreground and
//! colours. Six colours are the palette's own (`--accent`, `--ok`,
//! `--warn`, `--bad`, `--callout-info`, `--callout-example`): each is kept
//! exactly when every pair it is in passes, and otherwise moved along
//! OKLCH lightness, 1% of the way at a time, until they all do. `--muted`
//! is the mix of foreground into background nearest the background that
//! passes. A palette for which that cannot be done is refused.
//!
//! Two colours light a card (`--request`, `--questions`). A palette may set
//! them and need not. They never refuse a palette: one that no step makes
//! visible takes the text's colour.
//!
//! **A new colour use adds its pair here** (`DESIGN.md` § Themes): the
//! unit tests hold every pair, in the built-in colours and every bundled
//! theme, to its figure.

use std::fmt;

use super::colour::{Rgb, Towards, contrast, mix, move_lightness};
use super::palette::{Mode, Palette};
use Ground::{Callout, On};
use Token as T;

/// A colour token of `app.css`, `--<name>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Token {
    Bg,
    Surface,
    Surface2,
    Text,
    Muted,
    Border,
    Accent,
    AccentText,
    AccentSoft,
    Ok,
    OkSoft,
    Warn,
    WarnSoft,
    Bad,
    BadSoft,
    Added,
    Removed,
    Mark,
    PillAll,
    PillAllOn,
    PillEdge,
    IconPrimary,
    IconSecondary,
    IconAccent,
    IconSurface,
    CalloutInfo,
    CalloutExample,
    NavBg,
    NavHover,
    Request,
    Questions,
}

impl Token {
    /// Every token, in the order `app.css` declares them.
    pub(crate) const ALL: [Self; 31] = [
        Self::Bg,
        Self::Surface,
        Self::Surface2,
        Self::Text,
        Self::Muted,
        Self::Border,
        Self::Accent,
        Self::AccentText,
        Self::AccentSoft,
        Self::Ok,
        Self::OkSoft,
        Self::Warn,
        Self::WarnSoft,
        Self::Bad,
        Self::BadSoft,
        Self::Added,
        Self::Removed,
        Self::Mark,
        Self::PillAll,
        Self::PillAllOn,
        Self::PillEdge,
        Self::IconPrimary,
        Self::IconSecondary,
        Self::IconAccent,
        Self::IconSurface,
        Self::CalloutInfo,
        Self::CalloutExample,
        Self::NavBg,
        Self::NavHover,
        Self::Request,
        Self::Questions,
    ];

    /// The token's name, without the leading `--`.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Bg => "bg",
            Self::Surface => "surface",
            Self::Surface2 => "surface-2",
            Self::Text => "text",
            Self::Muted => "muted",
            Self::Border => "border",
            Self::Accent => "accent",
            Self::AccentText => "accent-text",
            Self::AccentSoft => "accent-soft",
            Self::Ok => "ok",
            Self::OkSoft => "ok-soft",
            Self::Warn => "warn",
            Self::WarnSoft => "warn-soft",
            Self::Bad => "bad",
            Self::BadSoft => "bad-soft",
            Self::Added => "added",
            Self::Removed => "removed",
            Self::Mark => "mark",
            Self::PillAll => "pill-all",
            Self::PillAllOn => "pill-all-on",
            Self::PillEdge => "pill-edge",
            Self::IconPrimary => "icon-primary",
            Self::IconSecondary => "icon-secondary",
            Self::IconAccent => "icon-accent",
            Self::IconSurface => "icon-surface",
            Self::CalloutInfo => "callout-info",
            Self::CalloutExample => "callout-example",
            Self::NavBg => "nav-bg",
            Self::NavHover => "nav-hover",
            Self::Request => "request",
            Self::Questions => "questions",
        }
    }

    /// The position in [`Token::ALL`].
    fn index(self) -> usize {
        self as usize
    }
}

/// What a pair's text sits on: a token, or a callout box of a colour
/// (`color-mix(in srgb, <colour> 8%, var(--surface))`, `app.css` `.callout`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ground {
    /// A token used as a background.
    On(Token),
    /// A callout box of this colour.
    Callout(Token),
}

impl fmt::Display for Ground {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::On(token) => write!(f, "--{}", token.name()),
            Self::Callout(token) => write!(f, "a callout box of --{}", token.name()),
        }
    }
}

/// One pair of the list.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pair {
    /// The text colour.
    pub(crate) text: Token,
    /// What it sits on.
    pub(crate) ground: Ground,
    /// The contrast it needs.
    pub(crate) needs: f64,
    /// Where `app.css` puts them together.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "it documents the pair; the tests print it")
    )]
    pub(crate) used: &'static str,
}

/// The contrast text needs (WCAG 1.4.3).
const TEXT: f64 = 4.5;
/// The contrast a control's edge or a mark needs (WCAG 1.4.11).
const EDGE: f64 = 3.0;

const fn pair(text: Token, ground: Ground, needs: f64, used: &'static str) -> Pair {
    Pair {
        text,
        ground,
        needs,
        used,
    }
}

/// The pair list (JD-104 r7 § 9, read again against 0.6.5's `app.css` for
/// JD-105). The numbers in errors are positions in this list, from 1.
#[rustfmt::skip]
pub(crate) const PAIRS: [Pair; 66] = [
    pair(T::Text, On(T::Bg), TEXT, "body; headings and text outside cards"),
    pair(T::Text, On(T::Surface), TEXT, "cards, the top bar, tables, inputs, dialogs, menus, the document body"),
    pair(T::Text, On(T::Surface2), TEXT, "code and pre, table heads, a hovered row or menu item, the draft badge, the editor's toolbar"),
    pair(T::Text, On(T::AccentSoft), TEXT, "a hovered or focused menu item and picker row, an editor toolbar button or .qpick-option; .id-match; a card's flash"),
    pair(T::Text, On(T::WarnSoft), TEXT, ".notice.warn (the AGENTS.md notice), .token-reveal"),
    pair(T::Text, On(T::Mark), TEXT, "mark (a search hit's matched words)"),
    pair(T::Text, On(T::Added), TEXT, ".diff-add"),
    pair(T::Text, On(T::Removed), TEXT, ".diff-del"),
    pair(T::Text, On(T::PillAll), TEXT, "button.pill-all"),
    pair(T::Text, On(T::PillAllOn), TEXT, "button.pill-all, pressed"),
    pair(T::Text, Callout(T::Accent), TEXT, "a callout's body (note and the default type)"),
    pair(T::Text, Callout(T::CalloutInfo), TEXT, "a callout's body (abstract, info, todo)"),
    pair(T::Text, Callout(T::Ok), TEXT, "a callout's body (tip, success)"),
    pair(T::Text, Callout(T::Warn), TEXT, "a callout's body (question, warning)"),
    pair(T::Text, Callout(T::Bad), TEXT, "a callout's body (failure, danger, bug)"),
    pair(T::Text, Callout(T::CalloutExample), TEXT, "a callout's body (example)"),
    pair(T::Text, Callout(T::Muted), TEXT, "a callout's body (quote)"),
    pair(T::Muted, On(T::Bg), TEXT, ".lede, .hint, .crumbs, .tabs a, .board-row-title, .board-count, .doc-side h2, .editor-status"),
    pair(T::Muted, On(T::Surface), TEXT, ".card h2, .facts dt, .pill, .bcard-meta, .flabel, .session-set, blockquote, .hint in a card, .qpick-meta"),
    pair(T::Muted, On(T::Surface2), TEXT, ".code-lang on pre; highlighted comments (.hljs-comment); .hint in a hovered row; a folded Board cell's count (draft)"),
    pair(T::Muted, On(T::AccentSoft), TEXT, ".fchip-facet; .picker-meta in a hovered row; a folded Board cell's count (parked)"),
    pair(T::Muted, On(T::WarnSoft), TEXT, ".hint in the AGENTS.md notice; a folded Board cell's count (review)"),
    pair(T::Muted, On(T::OkSoft), TEXT, "a folded Board cell's count (approved, done)"),
    pair(T::Muted, On(T::BadSoft), TEXT, "a folded Board cell's count (rejected, superseded)"),
    pair(T::Muted, Callout(T::Muted), TEXT, ".callout-quote's title"),
    pair(T::Accent, On(T::Bg), TEXT, "links on the page; the current tab"),
    pair(T::Accent, On(T::Surface), TEXT, "links in cards, tables and the document body; button.link"),
    pair(T::Accent, On(T::Surface2), TEXT, "links in a hovered row; highlighted titles (.hljs-title)"),
    pair(T::Accent, On(T::AccentSoft), TEXT, "the current menu item, .chip, .fchip, a ticked pill, .seg, .diff-hunk, the parked badge"),
    pair(T::Accent, On(T::WarnSoft), TEXT, "links in the AGENTS.md notice"),
    pair(T::Accent, Callout(T::Accent), TEXT, "a note callout's title, and links in it"),
    pair(T::Accent, Callout(T::CalloutInfo), TEXT, "links in an info callout"),
    pair(T::Accent, Callout(T::Ok), TEXT, "links in a tip callout"),
    pair(T::Accent, Callout(T::Warn), TEXT, "links in a warning callout"),
    pair(T::Accent, Callout(T::Bad), TEXT, "links in a danger callout"),
    pair(T::Accent, Callout(T::CalloutExample), TEXT, "links in an example callout"),
    pair(T::Accent, Callout(T::Muted), TEXT, "links in a quote callout"),
    pair(T::AccentText, On(T::Accent), TEXT, "button, .skip-link, .fbar-count, a chip's x when hovered"),
    pair(T::Surface, On(T::Bad), TEXT, "button.danger"),
    pair(T::Ok, On(T::OkSoft), TEXT, ".badge-ok, the approved and done badges and pills, .notice.ok"),
    pair(T::Ok, On(T::Surface), TEXT, ".report h3.ok (in a panel)"),
    pair(T::Ok, On(T::Surface2), TEXT, "code in .notice.ok; highlighted strings (.hljs-string)"),
    pair(T::Ok, On(T::Bg), TEXT, "no rule today: a status colour passes on all three surfaces"),
    pair(T::Ok, Callout(T::Ok), TEXT, "a tip or success callout's title"),
    pair(T::Warn, On(T::WarnSoft), TEXT, ".badge-warn, the review badge and pill, .switch-count"),
    pair(T::Warn, On(T::Surface), TEXT, ".bcard-reason; the star on a card and in a table"),
    pair(T::Warn, On(T::Surface2), TEXT, "the star in a hovered row; highlighted numbers and literals (.hljs-number)"),
    pair(T::Warn, On(T::Bg), TEXT, "the star beside a document's title"),
    pair(T::Warn, Callout(T::Warn), TEXT, "a question or warning callout's title"),
    pair(T::Bad, On(T::BadSoft), TEXT, ".badge-bad, the rejected and superseded badges and pills, .notice.error"),
    pair(T::Bad, On(T::Surface), TEXT, ".menu-danger, .report h3.bad, .diagram-error, a comment's Remove (button.link-danger)"),
    pair(T::Bad, On(T::AccentSoft), TEXT, ".menu-danger, hovered or focused"),
    pair(T::Bad, On(T::Surface2), TEXT, "code in .notice.error; highlighted keywords (.hljs-keyword)"),
    pair(T::Bad, On(T::Bg), TEXT, "no rule today: a status colour passes on all three surfaces"),
    pair(T::Bad, Callout(T::Bad), TEXT, "a failure, danger or bug callout's title"),
    pair(T::CalloutInfo, Callout(T::CalloutInfo), TEXT, "an abstract, info or todo callout's title"),
    pair(T::CalloutExample, Callout(T::CalloutExample), TEXT, "an example callout's title"),
    pair(T::PillEdge, On(T::Surface), EDGE, "a pill's edge against the filter panel (WCAG 1.4.11)"),
    pair(T::Text, On(T::NavBg), TEXT, "the side menu's links (JD-108)"),
    pair(T::Muted, On(T::NavBg), TEXT, "muted text in the side menu (JD-108)"),
    pair(T::Accent, On(T::NavBg), TEXT, "links and the collapse button's icon in the side menu (JD-108)"),
    pair(T::Text, On(T::NavHover), TEXT, "a hovered link in the side menu (JD-108)"),
    pair(T::Request, On(T::Bg), EDGE, "the edge of a card or notice that asks for an approval (JD-173)"),
    pair(T::Request, On(T::Surface), EDGE, "the mark of a request for an approval"),
    pair(T::Questions, On(T::Bg), EDGE, "the edge of a card with open questions, and of the bar below them (JD-179)"),
    pair(T::Questions, On(T::Surface), EDGE, "the mark and the buttons of a question"),
];

/// The six colours that are the palette's own, and the key each comes from.
const SOURCES: [(Token, &str); 6] = [
    (T::Accent, "accent"),
    (T::Ok, "green"),
    (T::Warn, "yellow"),
    (T::Bad, "red"),
    (T::CalloutInfo, "blue"),
    (T::CalloutExample, "purple"),
];

/// A colour that lights a card: a palette may set it, and it has a value of
/// its own when the palette does not (JD-179 D-22).
struct Light {
    token: Token,
    /// The palette's key, `--oc-<key>`.
    key: &'static str,
    /// Its value on a light theme, then on a dark one, as in `app.css`.
    own: (Rgb, Rgb),
}

/// The colours that light a card. Omarchy's own `orange` is not taken for a
/// request: in Lupine it is the blue of a flag.
const LIGHTS: [Light; 2] = [
    Light {
        token: T::Request,
        key: "request",
        own: (Rgb([0xe6, 0x51, 0x00]), Rgb([0xff, 0x7a, 0x00])),
    },
    Light {
        token: T::Questions,
        key: "questions",
        own: (Rgb([0x00, 0x7c, 0x91]), Rgb([0x2f, 0xd4, 0xf0])),
    },
];

/// The share of the foreground mixed into the background for the side
/// menu's panel, and for a hovered link in it (JD-108): a step towards the
/// foreground, darker on light themes and lighter on dark ones.
const NAV: f64 = 0.03;
const NAV_HOVER: f64 = 0.09;
/// The share of a colour mixed into `--surface` for its soft form.
const SOFT: f64 = 0.10;
/// The share of green or red mixed into `--surface` for a diff's lines.
const DIFF: f64 = 0.14;
/// The largest share of yellow in `--mark`, lowered until text passes.
const MARK: u8 = 30;
/// Passes of the adjustment: the callout boxes depend on the colours.
const ROUNDS: usize = 6;

/// A full set of token values for one mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tokens([Rgb; 31]);

impl Tokens {
    /// A token's value.
    pub(crate) fn get(&self, token: Token) -> Rgb {
        self.0[token.index()]
    }

    fn set(&mut self, token: Token, value: Rgb) {
        self.0[token.index()] = value;
    }

    /// The colour a pair's text sits on.
    ///
    /// A callout's background is the tint `mix` gives, rounded to whole sRGB
    /// steps, because that is what browsers paint for the `color-mix` in the
    /// stylesheet, and contrast is a property of the colours seen. The
    /// maintainer accepted this as an exception to measuring at full
    /// precision (JD-106 MED-01): Catppuccin Latte's example callout title
    /// is 4.4854:1 on the unrounded tint and 4.5032:1 on the painted one,
    /// (227, 221, 231), as read from Chrome and Firefox screenshots.
    pub(crate) fn ground(&self, ground: Ground) -> Rgb {
        match ground {
            Ground::On(token) => self.get(token),
            Ground::Callout(token) => mix(self.get(T::Surface), self.get(token), 0.08),
        }
    }

    /// A pair's contrast in these colours.
    pub(crate) fn contrast(&self, pair: &Pair) -> f64 {
        contrast(self.get(pair.text), self.ground(pair.ground))
    }

    /// The first pair under its figure, with its position from 1.
    pub(crate) fn first_failure(&self) -> Option<(usize, &'static Pair)> {
        PAIRS
            .iter()
            .enumerate()
            .find(|(_, pair)| self.contrast(pair) < pair.needs)
            .map(|(i, pair)| (i + 1, pair))
    }
}

/// Why a palette was refused.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error(
    "pair {number}, --{name} on {ground}, cannot reach {needs}:1 (it is {contrast:.2}:1)",
    name = .text.name()
)]
pub(crate) struct Refused {
    /// The pair's position in [`PAIRS`], from 1.
    pub(crate) number: usize,
    /// Its text token.
    pub(crate) text: Token,
    /// What the text sits on.
    pub(crate) ground: Ground,
    /// The contrast it needs.
    pub(crate) needs: f64,
    /// The contrast it has, after every adjustment.
    pub(crate) contrast: f64,
}

impl Refused {
    fn of(tokens: &Tokens, number: usize, pair: &Pair) -> Self {
        Self {
            number,
            text: pair.text,
            ground: pair.ground,
            needs: pair.needs,
            contrast: tokens.contrast(pair),
        }
    }
}

/// The required colour `key` of a palette. The reader guarantees the
/// required keys; black stands in, and fails its pairs, if one is missing.
fn colour(palette: &Palette, key: &str) -> Rgb {
    palette.get(key).unwrap_or(Rgb::BLACK)
}

/// Generates the tokens for a palette.
///
/// # Errors
///
/// [`Refused`], naming the first pair that does not pass: pair 1 when the
/// palette's foreground is under 4.5:1 on its background, or a pair no
/// lightness step can bring to its figure.
pub(crate) fn generate(palette: &Palette) -> Result<Tokens, Refused> {
    let bg = colour(palette, "background");
    let fg = colour(palette, "foreground");
    let towards = match palette.mode() {
        Mode::Dark => Towards::Light,
        Mode::Light => Towards::Dark,
    };
    let mut tokens = Tokens([bg; 31]);
    tokens.set(T::Text, fg);
    if let Some(first) = PAIRS.first()
        && tokens.contrast(first) < first.needs
    {
        return Err(Refused::of(&tokens, 1, first));
    }

    let share = |t: u8| f64::from(t) / 100.0;
    let surface = mix(bg, fg, 0.04);
    tokens.set(T::Surface, surface);
    tokens.set(T::Surface2, mix(bg, fg, 0.08));
    tokens.set(T::Border, mix(bg, fg, 0.15));
    tokens.set(T::NavBg, mix(bg, fg, NAV));
    tokens.set(T::NavHover, mix(bg, fg, NAV_HOVER));
    let pill_all = mix(bg, fg, 0.12);
    tokens.set(T::PillAll, pill_all);
    tokens.set(T::PillAllOn, mix(pill_all, colour(palette, "accent"), 0.18));
    tokens.set(T::AccentSoft, mix(surface, colour(palette, "accent"), SOFT));
    tokens.set(T::OkSoft, mix(surface, colour(palette, "green"), SOFT));
    tokens.set(T::WarnSoft, mix(surface, colour(palette, "yellow"), SOFT));
    tokens.set(T::BadSoft, mix(surface, colour(palette, "red"), SOFT));
    tokens.set(T::Added, mix(surface, colour(palette, "green"), DIFF));
    tokens.set(T::Removed, mix(surface, colour(palette, "red"), DIFF));
    let yellow = colour(palette, "yellow");
    let mark = (0..=MARK)
        .rev()
        .map(|t| mix(surface, yellow, share(t)))
        .find(|c| contrast(fg, *c) >= TEXT)
        .unwrap_or(surface);
    tokens.set(T::Mark, mark);
    tokens.set(T::IconAccent, yellow);
    for (token, key) in SOURCES {
        tokens.set(token, colour(palette, key));
    }
    // A pill's edge: the mix nearest the background at 3:1 on the panel.
    let edge = (10..=100)
        .map(|t| mix(bg, fg, share(t)))
        .find(|c| contrast(*c, surface) >= EDGE)
        .unwrap_or(fg);
    tokens.set(T::PillEdge, edge);
    tokens.set(T::Muted, fg);
    finish(&mut tokens, bg, fg);

    let mut steps = [0u8; 6];
    for _ in 0..ROUNDS {
        let before = tokens.clone();
        for t in 20..=100 {
            tokens.set(T::Muted, mix(bg, fg, share(t)));
            if passes(&mut tokens, T::Muted, bg, fg) {
                break;
            }
        }
        for ((token, key), step) in SOURCES.iter().zip(steps.iter_mut()) {
            let source = colour(palette, key);
            for s in *step..=100 {
                tokens.set(*token, move_lightness(source, s, towards));
                if passes(&mut tokens, *token, bg, fg) {
                    *step = s;
                    break;
                }
            }
        }
        finish(&mut tokens, bg, fg);
        if tokens == before {
            break;
        }
    }
    for light in &LIGHTS {
        let own = match palette.mode() {
            Mode::Light => light.own.0,
            Mode::Dark => light.own.1,
        };
        let source = palette.get(light.key).unwrap_or(own);
        let seen = (0..=100)
            .map(|step| move_lightness(source, step, towards))
            .find(|c| [bg, surface].iter().all(|on| contrast(*c, *on) >= EDGE));
        // The text reaches more than that on both, or pair 1 or 2 failed.
        tokens.set(light.token, seen.unwrap_or(fg));
    }
    match tokens.first_failure() {
        Some((number, pair)) => Err(Refused::of(&tokens, number, pair)),
        None => Ok(tokens),
    }
}

/// The tokens that follow from others.
fn finish(tokens: &mut Tokens, bg: Rgb, fg: Rgb) {
    let accent = tokens.get(T::Accent);
    // The one of background and foreground with more contrast on the
    // accent; the background when they tie.
    let text = if contrast(fg, accent) > contrast(bg, accent) {
        fg
    } else {
        bg
    };
    tokens.set(T::AccentText, text);
    tokens.set(T::IconPrimary, accent);
    tokens.set(T::IconSecondary, tokens.get(T::Muted));
    tokens.set(T::IconSurface, tokens.get(T::Surface));
}

/// Whether every pair `token` is in passes, its followers brought up to date.
fn passes(tokens: &mut Tokens, token: Token, bg: Rgb, fg: Rgb) -> bool {
    finish(tokens, bg, fg);
    PAIRS
        .iter()
        .filter(|pair| {
            pair.text == token || matches!(pair.ground, On(t) | Callout(t) if t == token)
        })
        .all(|pair| tokens.contrast(pair) >= pair.needs)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::colour::{delta_e_2000, lab};
    use super::super::palette::parse;
    use super::super::{BUNDLED, Bundled};
    use super::*;

    /// The built-in light and dark values, read from `app.css`.
    pub(crate) fn joedocs() -> (Tokens, Tokens) {
        let css = include_str!("../assets/app.css");
        let mut light = Tokens([Rgb::BLACK; 31]);
        let mut dark = Tokens([Rgb::BLACK; 31]);
        for token in Token::ALL {
            let start = format!("--{}:", token.name());
            let line = css
                .lines()
                .map(str::trim)
                .find(|line| line.starts_with(&start))
                .unwrap_or_else(|| panic!("app.css has no --{}", token.name()));
            let hexes: Vec<Rgb> = line
                .match_indices('#')
                .filter_map(|(i, _)| line.get(i..i + 7).and_then(Rgb::parse))
                .collect();
            assert_eq!(hexes.len(), 2, "{line}");
            light.set(token, hexes[0]);
            dark.set(token, hexes[1]);
        }
        (light, dark)
    }

    #[test]
    fn app_css_declares_every_token_in_both_slots() {
        let css = include_str!("../assets/app.css");
        let (light, dark) = joedocs();
        for token in Token::ALL {
            let name = token.name();
            let line = format!(
                "  --{name}: light-dark(var(--l-{name}, {}), var(--d-{name}, {}));\n",
                light.get(token),
                dark.get(token)
            );
            assert_eq!(css.matches(&line).count(), 1, "{line}");
        }
        // Nothing else in app.css sets a slot variable.
        assert_eq!(css.matches("var(--l-").count(), Token::ALL.len());
        assert_eq!(css.matches("var(--d-").count(), Token::ALL.len());
        assert!(css.contains(
            ".callout-abstract, .callout-info, .callout-todo { --callout: var(--callout-info); }"
        ));
        assert!(css.contains(".callout-example { --callout: var(--callout-example); }"));
    }

    fn bundled(name: &str) -> &'static Bundled {
        BUNDLED.iter().find(|b| b.name == name).unwrap()
    }

    fn tokens_of(name: &str) -> Tokens {
        generate(&parse(bundled(name).palette).unwrap()).unwrap()
    }

    /// Every token of every bundled theme, in the order of [`Token::ALL`]:
    /// the first five as the JD-104 mockup's generator gave them (variant
    /// `lch`), the rest as this generator gave them when they were bundled
    /// (JD-105 amendment 01, recorded in its work log).
    #[rustfmt::skip]
    const EXPECTED: [(&str, [&str; 31]); 10] = [
        ("catppuccin", ["#1e1e2e", "#252536", "#2c2d3e", "#cdd6f4", "#9ca2bd", "#383a4c", "#89b4fa", "#1e1e2e", "#2f334a", "#a6e3a1", "#323841", "#f9e2af", "#3a3842", "#f38ba8", "#3a2f41", "#374045", "#423346", "#625c59", "#333446", "#424b66", "#6b6f85", "#89b4fa", "#9ca2bd", "#f9e2af", "#252536", "#89b4fa", "#f5c2e7", "#232434", "#2e2f40", "#ff7a00", "#2fd4f0"]),
        ("catppuccin-latte", ["#eff1f5", "#e8ebef", "#e2e4ea", "#4c4f69", "#5b5e76", "#d7d9e0", "#0853e1", "#eff1f5", "#d4def0", "#1b7200", "#d7e4db", "#8b5501", "#e7e2da", "#c00532", "#e6d5dd", "#d0e0d4", "#e5ccd6", "#e5cfb0", "#dbdee4", "#b9c8e7", "#838699", "#0853e1", "#5b5e76", "#df8e1d", "#e8ebef", "#0a55e3", "#a5368b", "#eaecf1", "#e0e2e8", "#e65100", "#007c91"]),
        ("nord", ["#2e3440", "#353b47", "#3c424e", "#d8dee9", "#b3b9c4", "#484e59", "#9abbdc", "#2e3440", "#3d4553", "#a3be8c", "#40484e", "#ebcb8b", "#47494e", "#f9959d", "#433f4a", "#444d51", "#48404c", "#646059", "#424854", "#4d5868", "#808691", "#9abbdc", "#b3b9c4", "#ebcb8b", "#353b47", "#94b5d6", "#cca5c4", "#333945", "#3d434f", "#ff7a00", "#2fd4f0"]),
        ("gruvbox-material", ["#282828", "#2f2e2c", "#363431", "#d4be98", "#b5a384", "#423e39", "#7daea3", "#282828", "#373b38", "#a9b665", "#3b3c32", "#d8a657", "#403a30", "#ff7b73", "#423431", "#404134", "#493634", "#5b4d37", "#3d3a35", "#494f49", "#817662", "#7daea3", "#b5a384", "#d8a657", "#2f2e2c", "#7daea3", "#d6899e", "#2d2c2b", "#373632", "#ff7a00", "#2fd4f0"]),
        ("tokyo-night", ["#1a1b26", "#20212d", "#252734", "#a9b1d6", "#9198b8", "#2f3240", "#7aa2f7", "#1a1b26", "#292e41", "#9ece6a", "#2d3233", "#e0af68", "#332f33", "#f7768e", "#362a37", "#323936", "#3e2d3b", "#4e433b", "#2b2d3b", "#39425d", "#666a83", "#7aa2f7", "#9198b8", "#e0af68", "#20212d", "#7aa2f7", "#ad8ee6", "#1e1f2b", "#272836", "#ff7a00", "#2fd4f0"]),
        ("flexoki-light", ["#fffcf0", "#f5f3e7", "#ece9de", "#100f0f", "#666460", "#dbd8ce", "#205ea6", "#fffcf0", "#e0e4e0", "#5e6e00", "#eaead6", "#806309", "#f1ebd2", "#b8352c", "#f1e2d6", "#e6e7cf", "#f0dcd0", "#eadba8", "#e2e0d5", "#bfc9cd", "#8c8a84", "#205ea6", "#666460", "#d0a215", "#f5f3e7", "#205ea6", "#ac3d79", "#f8f5e9", "#e9e7dc", "#e65100", "#007c91"]),
        ("jade-horse", ["#142620", "#1c2e28", "#243630", "#dfede5", "#98a7a0", "#32443e", "#8bcbb1", "#142620", "#273e36", "#8bcbb1", "#273e36", "#c5cc91", "#2d3e32", "#d98e92", "#2f3832", "#2c443b", "#363b37", "#4f5d48", "#2c3e38", "#3d574e", "#677871", "#8bcbb1", "#98a7a0", "#c5cc91", "#1c2e28", "#96b7d0", "#b7a1c8", "#1a2c26", "#263832", "#ff7a00", "#2fd4f0"]),
        ("lupine", ["#fafafa", "#f1f1f1", "#e9e9e9", "#212121", "#626262", "#d9d9d9", "#2857de", "#fafafa", "#dee3f0", "#4a2fd0", "#e0deee", "#0363c6", "#d9e4ef", "#b100ad", "#edd9ec", "#dad6ec", "#ebcfeb", "#a9caeb", "#e0e0e0", "#c1cae2", "#8b8b8b", "#2857de", "#626262", "#026fde", "#f1f1f1", "#2b5be1", "#8343cf", "#f3f3f3", "#e6e6e6", "#e65100", "#007c91"]),
        ("rose-pine", ["#faf4ed", "#f3eee8", "#ede7e4", "#575279", "#645f82", "#e2dcdc", "#2f6e79", "#faf4ed", "#e3e5e1", "#286983", "#dfe1de", "#8f5a04", "#f2e6d6", "#9b4c64", "#ede0dd", "#d7dbda", "#eadbd9", "#f0d6b2", "#e6e1df", "#ccd3d3", "#8b869e", "#2f6e79", "#645f82", "#ea9d34", "#f3eee8", "#2f6e79", "#715c89", "#f5efea", "#ebe5e3", "#e65100", "#007c91"]),
        ("white", ["#ffffff", "#f5f5f5", "#ebebeb", "#000000", "#636363", "#d9d9d9", "#636363", "#ffffff", "#e8e8e8", "#3a3a3a", "#e2e2e2", "#4a4a4a", "#e4e4e4", "#2a2a2a", "#e1e1e1", "#dbdbdb", "#d9d9d9", "#c2c2c2", "#e0e0e0", "#cbcbcb", "#8c8c8c", "#636363", "#636363", "#4a4a4a", "#f5f5f5", "#1a1a1a", "#2e2e2e", "#f7f7f7", "#e8e8e8", "#e65100", "#007c91"]),
    ];

    #[test]
    fn matches_the_mockup_for_every_bundled_theme() {
        assert_eq!(EXPECTED.len(), BUNDLED.len());
        for (name, values) in EXPECTED {
            let tokens = tokens_of(name);
            for (token, value) in Token::ALL.into_iter().zip(values) {
                assert_eq!(
                    tokens.get(token).to_string(),
                    value,
                    "{name} --{}",
                    token.name()
                );
            }
        }
    }

    #[test]
    fn moves_only_the_colours_that_fail() {
        let nord = tokens_of("nord");
        assert_eq!(nord.get(T::Bad).to_string(), "#f9959d");
        assert_eq!(nord.get(T::Accent).to_string(), "#9abbdc");
        assert_eq!(nord.get(T::CalloutInfo).to_string(), "#94b5d6");
        assert_eq!(nord.get(T::CalloutExample).to_string(), "#cca5c4");
        assert_eq!(
            tokens_of("catppuccin-latte").get(T::Warn).to_string(),
            "#8b5501"
        );
        let moved = |name: &str| {
            let palette = parse(bundled(name).palette).unwrap();
            let tokens = generate(&palette).unwrap();
            SOURCES
                .iter()
                .filter(|(token, key)| tokens.get(*token) != palette.get(key).unwrap())
                .count()
        };
        assert_eq!(moved("catppuccin"), 0);
        assert_eq!(moved("tokyo-night"), 0);
        assert_eq!(moved("nord"), 4);
        assert_eq!(moved("catppuccin-latte"), 6);
        assert_eq!(moved("gruvbox-material"), 2);
    }

    #[test]
    fn derives_muted_from_foreground_and_background() {
        for (name, expected) in [
            ("catppuccin", 72),
            ("catppuccin-latte", 91),
            ("nord", 78),
            ("gruvbox-material", 82),
            ("tokyo-night", 83),
        ] {
            let palette = parse(bundled(name).palette).unwrap();
            let tokens = generate(&palette).unwrap();
            let (bg, fg) = (
                palette.get("background").unwrap(),
                palette.get("foreground").unwrap(),
            );
            let share = (0..=100u8)
                .find(|t| mix(bg, fg, f64::from(*t) / 100.0) == tokens.get(T::Muted))
                .unwrap();
            assert_eq!(share, expected, "{name}");
            assert_ne!(Some(tokens.get(T::Muted)), palette.get("muted"), "{name}");
        }
    }

    #[test]
    fn every_pair_passes_in_joedocs_own_colours_and_every_bundled_theme() {
        let (light, dark) = joedocs();
        let mut themes = vec![
            ("joedocs light".to_owned(), light),
            ("joedocs dark".to_owned(), dark),
        ];
        themes.extend(
            BUNDLED
                .iter()
                .map(|b| (b.name.to_owned(), tokens_of(b.name))),
        );
        assert_eq!(themes.len(), 12);
        for (name, tokens) in &themes {
            for (number, pair) in PAIRS.iter().enumerate() {
                let ratio = tokens.contrast(pair);
                assert!(
                    ratio >= pair.needs,
                    "{name}: pair {}, --{} on {} ({}), is {ratio:.2}:1",
                    number + 1,
                    pair.text.name(),
                    pair.ground,
                    pair.used
                );
            }
        }
    }

    /// A bundled theme whose status colours may be closer than the floor:
    /// the pairs it covers, its own lower bound, and why.
    struct Closer {
        name: &'static str,
        pairs: &'static [(T, T)],
        floor: f64,
        why: &'static str,
    }

    /// The exceptions to the floor (JD-105 amendment 01, A01-D-01 and
    /// A01-D-02, the maintainer's). A pair not listed is held to 15.
    const CLOSER: [Closer; 2] = [
        Closer {
            name: "white",
            pairs: &[(T::Ok, T::Warn), (T::Ok, T::Bad), (T::Warn, T::Bad)],
            floor: 5.0,
            why: "greyscale by design",
        },
        Closer {
            name: "flexoki-light",
            pairs: &[(T::Ok, T::Warn)],
            floor: 14.6,
            why: "Flexoki's green and yellow, darkened for contrast, are 14.7 apart",
        },
    ];

    #[test]
    fn status_colours_stay_apart_in_every_bundled_theme() {
        // JD-105 D-16: CIEDE2000 of 15 or more between each two.
        for closer in &CLOSER {
            assert!(
                BUNDLED.iter().any(|b| b.name == closer.name),
                "{}",
                closer.name
            );
        }
        for bundled in &BUNDLED {
            let tokens = tokens_of(bundled.name);
            let status = [T::Ok, T::Warn, T::Bad];
            for (i, first) in status.iter().enumerate() {
                for second in &status[i + 1..] {
                    let (floor, why) = CLOSER
                        .iter()
                        .find(|c| c.name == bundled.name && c.pairs.contains(&(*first, *second)))
                        .map_or((15.0, "the floor"), |c| (c.floor, c.why));
                    let distance = delta_e_2000(lab(tokens.get(*first)), lab(tokens.get(*second)));
                    assert!(
                        distance >= floor,
                        "{}: --{} and --{} are {distance:.1} apart, under {floor} ({why})",
                        bundled.name,
                        first.name(),
                        second.name()
                    );
                }
            }
        }
    }

    /// JD-173 AMD01-D-08 and JD-179 D-22: the colours that light a card are
    /// seen on the page and on a card, and told from the flag's yellow, the
    /// errors' red and each other. A notice's ground keeps the text and the
    /// links readable.
    #[test]
    fn the_colours_that_light_a_card_stand_out_in_every_theme() {
        let (light, dark) = joedocs();
        let mut themes = vec![("joedocs light", light), ("joedocs dark", dark)];
        themes.extend(BUNDLED.iter().map(|b| (b.name, tokens_of(b.name))));
        assert_eq!(themes.len(), 12);
        for (name, tokens) in &themes {
            for token in [T::Request, T::Questions] {
                let (colour, own) = (tokens.get(token), token.name());
                for ground in [T::Bg, T::Surface] {
                    let ratio = contrast(colour, tokens.get(ground));
                    let ground = ground.name();
                    assert!(ratio >= EDGE, "{name}: --{own}, {ratio:.2}:1 on --{ground}");
                }
                for other in [T::Warn, T::Bad, T::Request, T::Questions] {
                    if other == token {
                        continue;
                    }
                    let distance = delta_e_2000(lab(colour), lab(tokens.get(other)));
                    let other = other.name();
                    assert!(
                        distance >= 15.0,
                        "{name}: --{own}, {distance:.1} from --{other}"
                    );
                }
                // `.approval-notice` mixes 8% into the card's colour, as a
                // callout does.
                let ground = tokens.ground(Callout(token));
                for words in [T::Text, T::Accent] {
                    let ratio = contrast(tokens.get(words), ground);
                    let words = words.name();
                    assert!(ratio >= TEXT, "{name}: --{words}, {ratio:.2}:1 on --{own}");
                }
            }
        }
        let css = include_str!("../assets/app.css");
        assert!(css.contains("color-mix(in srgb, var(--request) 8%, var(--surface))"));
    }

    /// The values a palette without the two lines gets are the ones
    /// `app.css` has for the `joedocs` theme.
    #[test]
    fn the_colours_that_light_a_card_have_one_value_of_their_own() {
        let (light, dark) = joedocs();
        for own in &LIGHTS {
            let css = (light.get(own.token), dark.get(own.token));
            assert_eq!(css, own.own, "--{}", own.token.name());
        }
    }

    #[test]
    fn refuses_a_palette_whose_own_text_fails() {
        // #808080 on #1a1a1a is 4.41:1.
        let text = "color-scheme: dark;\n--oc-background: #1a1a1a;\n--oc-foreground: #808080;\n\
                    --oc-accent: #8888ff;\n--oc-red: #ff8888;\n--oc-green: #88ff88;\n\
                    --oc-yellow: #ffff88;\n--oc-blue: #8888ff;\n--oc-purple: #ff88ff;\n";
        let refused = generate(&parse(text).unwrap()).unwrap_err();
        assert_eq!(refused.number, 1);
        assert_eq!(
            refused.to_string(),
            "pair 1, --text on --bg, cannot reach 4.5:1 (it is 4.41:1)"
        );
    }

    #[test]
    fn refuses_a_palette_no_step_can_mend() {
        // White on #767676 is 4.54:1, but the cards are lighter than the
        // page, and the text cannot move.
        let text = "color-scheme: dark;\n--oc-background: #767676;\n--oc-foreground: #ffffff;\n\
                    --oc-accent: #8888ff;\n--oc-red: #ff8888;\n--oc-green: #88ff88;\n\
                    --oc-yellow: #ffff88;\n--oc-blue: #8888ff;\n--oc-purple: #ff88ff;\n";
        let refused = generate(&parse(text).unwrap()).unwrap_err();
        assert_eq!(refused.number, 2, "{refused}");
        assert!(refused.contrast < refused.needs);
        assert!(
            refused
                .to_string()
                .starts_with("pair 2, --text on --surface, cannot reach 4.5:1")
        );
    }

    #[test]
    fn is_deterministic_and_complete() {
        for bundled in &BUNDLED {
            assert_eq!(tokens_of(bundled.name), tokens_of(bundled.name));
        }
        assert_eq!(Token::ALL.len(), 31);
        for (i, token) in Token::ALL.iter().enumerate() {
            assert_eq!(token.index(), i);
        }
    }

    /// The side menu panel is a shade apart from the page, a step towards
    /// the foreground (darker on light themes, lighter on dark ones), and
    /// its hover a further step, in the built-in colours and every bundled
    /// theme (JD-108 REQ-06).
    #[test]
    fn the_menu_panel_is_a_shade_towards_the_foreground() {
        let (light, dark) = joedocs();
        let mut all: Vec<(String, Tokens)> = vec![
            ("joedocs light".into(), light),
            ("joedocs dark".into(), dark),
        ];
        for bundled in &BUNDLED {
            all.push((bundled.name.to_owned(), tokens_of(bundled.name)));
        }
        for (name, tokens) in all {
            let text = tokens.get(T::Text);
            let on = |token| contrast(text, tokens.get(token));
            assert!(
                on(T::NavBg) < on(T::Bg),
                "{name}: --nav-bg is not towards the text"
            );
            assert!(
                on(T::NavHover) < on(T::NavBg),
                "{name}: --nav-hover is not past --nav-bg"
            );
            assert!(
                contrast(tokens.get(T::Bg), tokens.get(T::NavBg)) < 1.15,
                "{name}: --nav-bg is more than a shade"
            );
            for pair in PAIRS
                .iter()
                .filter(|p| matches!(p.ground, On(T::NavBg | T::NavHover)))
            {
                assert!(tokens.contrast(pair) >= pair.needs, "{name}: {}", pair.used);
            }
        }
    }
}
