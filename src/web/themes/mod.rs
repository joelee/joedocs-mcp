//! Themes for the web interface (JD-104, JD-105): palettes for one mode
//! each, read as data, from which the server generates its colour tokens.
//!
//! - [`colour`]: the colour arithmetic (contrast, mixing, OKLCH lightness).
//! - [`palette`]: the reader for the format `omarchy-theme-css` prints.

#![cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the generator and start-up use it from STEP-02 on"
    )
)]

pub(crate) mod colour;
pub(crate) mod palette;
