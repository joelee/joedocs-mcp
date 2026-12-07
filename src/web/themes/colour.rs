//! The colour arithmetic themes need: sRGB colours, WCAG contrast, mixing
//! in sRGB as CSS `color-mix(in srgb, ...)` does, and moving a colour along
//! OKLCH lightness. Plain `f64` code, no dependency.
//!
//! The figures match the generator of the JD-104 mockup exactly, so a
//! colour it moved is moved to the same hex value here. Rounding to a
//! byte is to the nearest, ties to even, as that generator's does.

use std::fmt;

/// An sRGB colour, one byte a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Rgb(pub(crate) [u8; 3]);

impl Rgb {
    /// Black.
    pub(crate) const BLACK: Self = Self([0, 0, 0]);
    /// White.
    #[cfg(test)]
    pub(crate) const WHITE: Self = Self([255, 255, 255]);

    /// Parses `#rrggbb` (exactly six hex digits, either case).
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let digits = text.strip_prefix('#')?;
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&digits[i..i + 2], 16).ok();
        Some(Self([byte(0)?, byte(2)?, byte(4)?]))
    }

    /// The channels as linear light, 0 to 1.
    fn linear(self) -> [f64; 3] {
        self.0.map(|v| to_linear(f64::from(v)))
    }

    /// A colour from channels on the 0 to 255 scale, rounded and clamped.
    fn from_channels(channels: [f64; 3]) -> Self {
        Self(channels.map(to_byte))
    }

    /// WCAG relative luminance.
    pub(crate) fn luminance(self) -> f64 {
        let [r, g, b] = self.linear();
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [r, g, b] = self.0;
        write!(f, "#{r:02x}{g:02x}{b:02x}")
    }
}

/// A channel value rounded to a byte: nearest, ties to even, then clamped.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is clamped to 0..=255 first"
)]
fn to_byte(v: f64) -> u8 {
    v.round_ties_even().clamp(0.0, 255.0) as u8
}

/// An sRGB channel (0 to 255) as linear light.
fn to_linear(v: f64) -> f64 {
    let v = v / 255.0;
    if v <= 0.040_45 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// Linear light as an sRGB channel (0 to 255).
fn from_linear(v: f64) -> f64 {
    let v = if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    v * 255.0
}

/// The WCAG contrast ratio of two colours, 1 to 21.
pub(crate) fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (a.luminance(), b.luminance());
    let (hi, lo) = if la < lb { (lb, la) } else { (la, lb) };
    (hi + 0.05) / (lo + 0.05)
}

/// `color-mix(in srgb, <with> <share>, <base>)`: `base` with a share
/// (0 to 1) of `with`.
pub(crate) fn mix(base: Rgb, with: Rgb, share: f64) -> Rgb {
    let mut out = [0.0; 3];
    for (o, (x, y)) in out.iter_mut().zip(base.0.iter().zip(with.0.iter())) {
        *o = f64::from(*x) * (1.0 - share) + f64::from(*y) * share;
    }
    Rgb::from_channels(out)
}

/// A colour in OKLCH: lightness 0 to 1, chroma, and hue in radians.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Oklch {
    pub(crate) l: f64,
    pub(crate) c: f64,
    pub(crate) h: f64,
}

/// The OKLCH form of a colour.
#[expect(
    clippy::many_single_char_names,
    reason = "the names of Björn Ottosson's published formulas"
)]
pub(crate) fn oklch(colour: Rgb) -> Oklch {
    let [r, g, b] = colour.linear();
    let third = 1.0 / 3.0;
    let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).powf(third);
    let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).powf(third);
    let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).powf(third);
    let big_l = 0.210_454_255_3 * l + 0.793_617_785 * m - 0.004_072_046_8 * s;
    let a = 1.977_998_495_1 * l - 2.428_592_205 * m + 0.450_593_709_9 * s;
    let bb = 0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766 * s;
    Oklch {
        l: big_l,
        c: a.hypot(bb),
        h: bb.atan2(a),
    }
}

/// An OKLCH colour as sRGB. When it falls outside sRGB, its chroma is
/// lowered in steps of 0.004, hue and lightness kept, until it fits.
pub(crate) fn from_oklch(colour: Oklch) -> Rgb {
    let Oklch { l, mut c, h } = colour;
    loop {
        let (a, b) = (c * h.cos(), c * h.sin());
        let lc = (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powf(3.0);
        let mc = (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powf(3.0);
        let sc = (l - 0.089_484_177_5 * a - 1.291_485_548 * b).powf(3.0);
        let rgb = [
            4.076_741_662_1 * lc - 3.307_711_591_3 * mc + 0.230_969_929_2 * sc,
            -1.268_438_004_6 * lc + 2.609_757_401_1 * mc - 0.341_319_396_5 * sc,
            -0.004_196_086_3 * lc - 0.703_418_614_7 * mc + 1.707_614_701 * sc,
        ];
        if rgb.iter().all(|v| (-0.0005..=1.0005).contains(v)) || c <= 0.0 {
            return Rgb::from_channels(rgb.map(|v| from_linear(v.clamp(0.0, 1.0))));
        }
        c = (c - 0.004).max(0.0);
    }
}

/// Which way a colour moves to gain contrast: lighter on a dark theme,
/// darker on a light one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Towards {
    /// Towards full lightness.
    Light,
    /// Towards zero lightness.
    Dark,
}

/// `colour` moved `step` per cent of the way along OKLCH lightness to full
/// lightness or to zero; step 0 is the colour itself.
pub(crate) fn move_lightness(colour: Rgb, step: u8, towards: Towards) -> Rgb {
    if step == 0 {
        return colour;
    }
    let mut lch = oklch(colour);
    let share = f64::from(step) / 100.0;
    lch.l = match towards {
        Towards::Light => lch.l + (1.0 - lch.l) * share,
        Towards::Dark => lch.l * (1.0 - share),
    };
    from_oklch(lch)
}

/// CIE L*a*b* (D65) of a colour.
#[cfg(test)]
#[expect(
    clippy::many_single_char_names,
    reason = "the names of the CIE formulas"
)]
pub(crate) fn lab(colour: Rgb) -> [f64; 3] {
    let [r, g, b] = colour.linear();
    let x = (0.412_456_4 * r + 0.357_576_1 * g + 0.180_437_5 * b) / 0.950_47;
    let y = 0.212_672_9 * r + 0.715_152_2 * g + 0.072_175 * b;
    let z = (0.019_333_9 * r + 0.119_192 * g + 0.950_304_1 * b) / 1.088_83;
    let f = |t: f64| {
        if t > 216.0 / 24389.0 {
            t.powf(1.0 / 3.0)
        } else {
            (24389.0 / 27.0 * t + 16.0) / 116.0
        }
    };
    let (fx, fy, fz) = (f(x), f(y), f(z));
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

/// CIEDE2000 colour difference of two L*a*b* colours (test-only: the
/// status-colour floor is a test, JD-105 D-16).
#[cfg(test)]
pub(crate) fn delta_e_2000(first: [f64; 3], second: [f64; 3]) -> f64 {
    let [l1, a1, b1] = first;
    let [l2, a2, b2] = second;
    let c_mean = f64::midpoint(a1.hypot(b1), a2.hypot(b2));
    let g = 0.5 * (1.0 - (c_mean.powi(7) / (c_mean.powi(7) + 25f64.powi(7))).sqrt());
    let (a1p, a2p) = ((1.0 + g) * a1, (1.0 + g) * a2);
    let (c1p, c2p) = (a1p.hypot(b1), a2p.hypot(b2));
    let hue = |b: f64, a: f64, c: f64| {
        if c == 0.0 {
            0.0
        } else {
            b.atan2(a).to_degrees().rem_euclid(360.0)
        }
    };
    let (h1p, h2p) = (hue(b1, a1p, c1p), hue(b2, a2p, c2p));
    let (dl, dc) = (l2 - l1, c2p - c1p);
    let product = c1p * c2p;
    let dh = if product == 0.0 {
        0.0
    } else if (h2p - h1p).abs() <= 180.0 {
        h2p - h1p
    } else if h2p - h1p > 180.0 {
        h2p - h1p - 360.0
    } else {
        h2p - h1p + 360.0
    };
    let big_dh = 2.0 * product.sqrt() * (dh / 2.0).to_radians().sin();
    let (lm, cpm) = (f64::midpoint(l1, l2), f64::midpoint(c1p, c2p));
    let hm = if product == 0.0 {
        h1p + h2p
    } else if (h1p - h2p).abs() <= 180.0 {
        f64::midpoint(h1p, h2p)
    } else if h1p + h2p < 360.0 {
        (h1p + h2p + 360.0) / 2.0
    } else {
        (h1p + h2p - 360.0) / 2.0
    };
    let t = 1.0 - 0.17 * (hm - 30.0).to_radians().cos()
        + 0.24 * (2.0 * hm).to_radians().cos()
        + 0.32 * (3.0 * hm + 6.0).to_radians().cos()
        - 0.20 * (4.0 * hm - 63.0).to_radians().cos();
    let dt = 30.0 * (-((hm - 275.0) / 25.0).powi(2)).exp();
    let rc = 2.0 * (cpm.powi(7) / (cpm.powi(7) + 25f64.powi(7))).sqrt();
    let sl = 1.0 + 0.015 * (lm - 50.0).powi(2) / (20.0 + (lm - 50.0).powi(2)).sqrt();
    let (sc, sh) = (1.0 + 0.045 * cpm, 1.0 + 0.015 * cpm * t);
    let rt = -(2.0 * dt).to_radians().sin() * rc;
    ((dl / sl).powi(2) + (dc / sc).powi(2) + (big_dh / sh).powi(2) + rt * (dc / sc) * (big_dh / sh))
        .sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb(text: &str) -> Rgb {
        Rgb::parse(text).unwrap()
    }

    #[test]
    fn parses_and_prints_six_digit_hex_only() {
        assert_eq!(rgb("#81A1c1"), Rgb([0x81, 0xa1, 0xc1]));
        assert_eq!(rgb("#81a1c1").to_string(), "#81a1c1");
        for bad in [
            "#abc", "81a1c1", "#81a1c", "#81a1c1f", "#81a1cg", "#ffffff ", "",
        ] {
            assert_eq!(Rgb::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn contrast_follows_wcag() {
        assert!((contrast(Rgb::BLACK, Rgb::WHITE) - 21.0).abs() < 1e-9);
        assert!((contrast(Rgb::WHITE, Rgb::BLACK) - 21.0).abs() < 1e-9);
        // JoeDocs' light text on its light page.
        let ratio = contrast(rgb("#1b1d21"), rgb("#f6f6f4"));
        assert_eq!(format!("{ratio:.2}"), "15.60");
    }

    #[test]
    fn mixes_in_srgb_as_color_mix_does() {
        let (bg, fg) = (rgb("#2e3440"), rgb("#d8dee9"));
        assert_eq!(mix(bg, fg, 0.0), bg);
        assert_eq!(mix(bg, fg, 1.0), fg);
        assert_eq!(mix(bg, fg, 0.04).to_string(), "#353b47");
        assert_eq!(mix(bg, fg, 0.5).to_string(), "#838994");
    }

    #[test]
    fn oklch_round_trips() {
        let colour = rgb("#81a1c1");
        let lch = oklch(colour);
        assert!((lch.l - 0.696_515_941_393_166_2).abs() < 1e-9);
        assert!((lch.c - 0.059_108_219_091_490_82).abs() < 1e-9);
        assert_eq!(from_oklch(lch), colour);
        for text in ["#000000", "#ffffff", "#ea6962", "#40a02b", "#1e66f5"] {
            assert_eq!(from_oklch(oklch(rgb(text))), rgb(text), "{text}");
        }
    }

    #[test]
    fn moves_along_lightness_lowering_chroma_out_of_gamut() {
        // The JD-104 mockup's figures.
        assert_eq!(
            move_lightness(rgb("#bf616a"), 43, Towards::Light).to_string(),
            "#f9959d"
        );
        assert_eq!(
            move_lightness(rgb("#ea6962"), 18, Towards::Light).to_string(),
            "#ff7b73"
        );
        assert_eq!(
            move_lightness(rgb("#df8e1d"), 30, Towards::Dark).to_string(),
            "#8b5501"
        );
        assert_eq!(
            move_lightness(rgb("#df8e1d"), 0, Towards::Dark),
            rgb("#df8e1d")
        );
        assert_eq!(
            move_lightness(rgb("#df8e1d"), 100, Towards::Dark),
            Rgb::BLACK
        );
        assert_eq!(
            move_lightness(rgb("#df8e1d"), 100, Towards::Light),
            Rgb::WHITE
        );
    }

    #[test]
    fn delta_e_2000_matches_sharma_wu_dalal() {
        // From "The CIEDE2000 Color-Difference Formula: Implementation
        // Notes, Supplementary Test Data, and Mathematical Observations"
        // (Sharma, Wu and Dalal, 2005), pairs 1, 2, 3, 7, 13, 17 to 20, 25, 33.
        let pairs = [
            ([50.0, 2.6772, -79.7751], [50.0, 0.0, -82.7485], 2.0425),
            ([50.0, 3.1571, -77.2803], [50.0, 0.0, -82.7485], 2.8615),
            ([50.0, 2.8361, -74.0200], [50.0, 0.0, -82.7485], 3.4412),
            ([50.0, 0.0, 0.0], [50.0, -1.0, 2.0], 2.3669),
            ([50.0, 2.4900, -0.0010], [50.0, -2.4900, 0.0009], 7.1792),
            ([50.0, 2.5, 0.0], [73.0, 25.0, -18.0], 27.1492),
            ([50.0, 2.5, 0.0], [61.0, -5.0, 29.0], 22.8977),
            ([50.0, 2.5, 0.0], [56.0, -27.0, -3.0], 31.9030),
            ([50.0, 2.5, 0.0], [58.0, 24.0, 15.0], 19.4535),
            (
                [60.2574, -34.0099, 36.2677],
                [60.4626, -34.1751, 39.4387],
                1.2644,
            ),
            (
                [2.0776, 0.0795, -1.1350],
                [0.9033, -0.0636, -0.5514],
                0.9082,
            ),
        ];
        for (first, second, expected) in pairs {
            let got = delta_e_2000(first, second);
            assert!((got - expected).abs() < 5e-5, "{first:?} {second:?}: {got}");
            assert!((delta_e_2000(second, first) - expected).abs() < 5e-5);
        }
        assert!(delta_e_2000(lab(Rgb::BLACK), lab(Rgb::BLACK)).abs() < 1e-9);
    }
}
