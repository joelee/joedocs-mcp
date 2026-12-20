//! Project keys and document IDs such as `JD-42`.

use std::fmt;
use std::str::FromStr;

/// Longest accepted project key, in bytes.
pub const MAX_KEY_LEN: usize = 10;

/// Whether `value` is a project key: 1 to [`MAX_KEY_LEN`] upper-case ASCII
/// letters and digits, starting with a letter (for example `JD`).
///
/// # Examples
///
/// ```
/// use joedocs::document::is_project_key;
///
/// assert!(is_project_key("JD"));
/// assert!(!is_project_key("jd"));
/// ```
#[must_use]
pub fn is_project_key(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.first().is_some_and(u8::is_ascii_uppercase)
        && bytes.len() <= MAX_KEY_LEN
        && bytes
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// A document ID: the project key and a per-project sequence number.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DocumentId {
    key: String,
    seq: u64,
}

impl DocumentId {
    /// Builds an ID from a key already known to be valid and a sequence
    /// number.
    #[must_use]
    pub fn new(key: impl Into<String>, seq: u64) -> Self {
        Self {
            key: key.into(),
            seq,
        }
    }

    /// The project key, e.g. `JD`.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The sequence number within the project, starting at 1.
    #[must_use]
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// The ID typed into the web interface's search box (JD-148 REQ-18):
    /// `KEY-N` in any case, or two to four letters and digits with no dash
    /// (`/^([a-z]{2,4})-?([0-9]+)$/i`), so `jd123` is `JD-123`. Spaces
    /// around it are ignored; `None` for anything else, and for a number
    /// no ID has (`jd01`).
    #[must_use]
    pub fn from_typed(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Ok(id) = text.parse() {
            return Some(id);
        }
        let letters = text.bytes().take_while(u8::is_ascii_alphabetic).count();
        let (key, digits) = text.split_at(letters);
        let digits = digits.strip_prefix('-').unwrap_or(digits);
        if !(2..=4).contains(&letters)
            || digits.is_empty()
            || !digits.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        format!("{key}-{digits}").parse().ok()
    }
}

impl fmt::Display for DocumentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.key, self.seq)
    }
}

/// A string that is not a document ID.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("\"{0}\" is not a document ID like JD-42")]
pub struct InvalidId(pub String);

impl FromStr for DocumentId {
    type Err = InvalidId;

    /// Parses `JD-42`. The key is matched case-insensitively, so `jd-42`
    /// is accepted too.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidId(value.to_owned());
        let (key, seq) = value.trim().split_once('-').ok_or_else(invalid)?;
        let key = key.to_ascii_uppercase();
        if !is_project_key(&key)
            || seq.is_empty()
            || seq.starts_with('0')
            || !seq.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(invalid());
        }
        let seq = seq.parse().map_err(|_| invalid())?;
        Ok(Self { key, seq })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_keys_are_short_upper_case_and_start_with_a_letter() {
        for ok in ["J", "JD", "X1", "ABCDEFGHIJ"] {
            assert!(is_project_key(ok), "{ok}");
        }
        for bad in ["", "jd", "1D", "J-D", "ABCDEFGHIJK", "JÉ"] {
            assert!(!is_project_key(bad), "{bad}");
        }
    }

    #[test]
    fn ids_round_trip_through_display() {
        let id: DocumentId = "JD-42".parse().unwrap();
        assert_eq!(id, DocumentId::new("JD", 42));
        assert_eq!((id.key(), id.seq()), ("JD", 42));
        assert_eq!(id.to_string(), "JD-42");
        assert_eq!(" jd-7 ".parse::<DocumentId>().unwrap().to_string(), "JD-7");
    }

    #[test]
    fn a_typed_id_may_leave_out_its_dash() {
        // JD-148 REQ-18: /^([a-z]{2,4})\-?([0-9]+)$/i, the letters upper-cased.
        for (typed, id) in [
            ("jd123", "JD-123"),
            ("jDd-4566", "JDD-4566"),
            ("JD-1", "JD-1"),
            ("abcd7", "ABCD-7"),
            (" jd12 ", "JD-12"),
            // The KEY-N form keeps working, in any case.
            ("x1-5", "X1-5"),
            ("abcdefghij-3", "ABCDEFGHIJ-3"),
        ] {
            assert_eq!(
                DocumentId::from_typed(typed).map(|id| id.to_string()),
                Some(id.to_owned()),
                "{typed}"
            );
        }
        for not in [
            "j123", "abcde1", "jd-", "jd 12", "jd--1", "jd", "123", "jd01", "jd-0", "",
        ] {
            assert_eq!(DocumentId::from_typed(not), None, "{not}");
        }
    }

    #[test]
    fn malformed_ids_are_rejected() {
        for bad in [
            "",
            "JD",
            "JD-",
            "JD-0",
            "JD-01",
            "JD-4a",
            "-4",
            "J_D-4",
            "JD-99999999999999999999",
        ] {
            assert_eq!(
                bad.parse::<DocumentId>(),
                Err(InvalidId(bad.to_owned())),
                "{bad}"
            );
        }
        assert_eq!(
            InvalidId("x".into()).to_string(),
            "\"x\" is not a document ID like JD-42"
        );
    }
}
