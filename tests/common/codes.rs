//! Authenticator codes for the crates that send one.

use joedocs::totp;

/// A code that is wrong for `secret` around `unix_seconds`, whichever step
/// the server takes: a fixed one is right now and then (JD-174 LOW-02).
pub fn wrong_code(secret: &[u8], unix_seconds: i64) -> String {
    let now = totp::step_at(unix_seconds);
    // A step more either way, for a clock that moves on before it is sent.
    let steps = totp::SKEW_STEPS + 1;
    let right: Vec<String> = (now - steps..=now + steps)
        .map(|step| totp::code(secret, step))
        .collect();
    (0..=right.len())
        .map(|n| format!("{n:06}"))
        .find(|code| !right.contains(code))
        .unwrap_or_default()
}
