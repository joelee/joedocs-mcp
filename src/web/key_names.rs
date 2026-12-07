//! A renamed API key's current name, where documents and history record an
//! earlier one (JD-108 REQ-09), behind `admin.web_current_key_names`.
//!
//! A page that shows authors reads every key's names once
//! ([`KeyNames::load`]): no cache, because `joedocs key rename` on the
//! host changes them from another process (D-05). A recorded name is
//! matched through the key ID a document records (`created_by_key`,
//! `updated_by_key`), or else through the names keys gave up, but never
//! when a user or admin token has that name (D-08), nor for `admin`, the
//! name admin commands record. Names are never reused (JD-102 D-01), so an
//! earlier name leads to one key. A key ID counts only for the revision its
//! main file was written in: a sub-file write leaves the main file, and its
//! key, as they were (JD-108 amendment 01).

use std::collections::{HashMap, HashSet};
use std::fmt;

use crate::admin::ADMIN_AUTHOR;
use crate::db::KeyNameRows;
use crate::store::{self, Store};

/// The names to show, read for one page; empty when the option is off.
#[derive(Debug, Clone, Default)]
pub(crate) struct KeyNames {
    /// Key ID to current name.
    by_id: HashMap<String, String>,
    /// An earlier key name to its key's current name.
    by_past: HashMap<String, String>,
    /// The names of users and admin tokens, and `admin` (the command
    /// line's), which are never mapped by name.
    people: HashSet<String>,
    /// Document ID to the key ID that wrote its latest revision (its main
    /// file's `updated_by_key`, when the main file was written in that
    /// revision), for the list pages ([`KeyNames::load_with_writers`]).
    writers: HashMap<String, String>,
}

/// How an author shows: the name, and the recorded one when that differs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Author {
    /// The name shown: the key's current name, or the recorded one.
    pub(crate) name: String,
    /// The name the document or revision recorded, when `name` is a
    /// renamed key's current one.
    pub(crate) recorded: Option<String>,
}

/// `new-name (recorded as old-name)`, or the name alone, as the document
/// page and History show it (D-09).
impl fmt::Display for Author {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.recorded {
            Some(recorded) => write!(f, "{} (recorded as {recorded})", self.name),
            None => f.write_str(&self.name),
        }
    }
}

impl KeyNames {
    /// The names for a page: none (every author as recorded) when `on` is
    /// false, which reads nothing; otherwise one query.
    pub(crate) fn load(store: &Store, on: bool) -> Result<Self, store::Error> {
        if on {
            Ok(Self::from_rows(store.key_name_rows()?))
        } else {
            Ok(Self::default())
        }
    }

    /// As [`KeyNames::load`], with the key that wrote each live document's
    /// latest revision read from the index in one more query, for pages
    /// that list many documents and do not read their front matter.
    pub(crate) fn load_with_writers(store: &Store, on: bool) -> Result<Self, store::Error> {
        let mut names = Self::load(store, on)?;
        if on {
            names.writers = store.main_writer_keys()?.into_iter().collect();
        }
        Ok(names)
    }

    /// How the latest writer of the document `id`, recorded as `recorded`,
    /// shows, through its `updated_by_key` when it has one.
    pub(crate) fn last_writer(&self, id: &str, recorded: &str) -> Author {
        self.author(recorded, self.writers.get(id).map(String::as_str))
    }

    fn from_rows(rows: KeyNameRows) -> Self {
        let by_id: HashMap<String, String> = rows.keys.into_iter().collect();
        let by_past = rows
            .past
            .into_iter()
            .filter_map(|(id, name)| by_id.get(&id).map(|current| (name, current.clone())))
            .collect();
        let mut people: HashSet<String> = rows.people.into_iter().collect();
        people.insert(ADMIN_AUTHOR.to_owned());
        Self {
            by_id,
            by_past,
            people,
            writers: HashMap::new(),
        }
    }

    /// How `recorded`, written with the key `key_id` when known, shows.
    pub(crate) fn author(&self, recorded: &str, key_id: Option<&str>) -> Author {
        let current = match key_id {
            Some(id) => self.by_id.get(id),
            None if self.people.contains(recorded) => None,
            None => self.by_past.get(recorded),
        };
        match current {
            Some(name) if name != recorded => Author {
                name: name.clone(),
                recorded: Some(recorded.to_owned()),
            },
            _ => Author {
                name: recorded.to_owned(),
                recorded: None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> KeyNames {
        KeyNames::from_rows(KeyNameRows {
            keys: vec![
                ("k1".into(), "laptop-3".into()),
                ("k2".into(), "desktop".into()),
            ],
            past: vec![
                ("k1".into(), "laptop".into()),
                ("k1".into(), "laptop-2".into()),
                ("k2".into(), "alice".into()),
            ],
            people: vec!["alice".into(), "admin".into()],
        })
    }

    fn renamed(name: &str, recorded: &str) -> Author {
        Author {
            name: name.into(),
            recorded: Some(recorded.into()),
        }
    }

    fn as_recorded(name: &str) -> Author {
        Author {
            name: name.into(),
            recorded: None,
        }
    }

    #[test]
    fn an_earlier_name_maps_to_its_keys_current_one() {
        let names = names();
        assert_eq!(names.author("laptop", None), renamed("laptop-3", "laptop"));
        assert_eq!(
            names.author("laptop-2", None),
            renamed("laptop-3", "laptop-2")
        );
        // A current name, and a name no key had, stay as they are.
        assert_eq!(names.author("laptop-3", None), as_recorded("laptop-3"));
        assert_eq!(names.author("dev", None), as_recorded("dev"));
    }

    #[test]
    fn the_id_wins_over_the_name() {
        let names = names();
        assert_eq!(
            names.author("laptop", Some("k1")),
            renamed("laptop-3", "laptop")
        );
        assert_eq!(names.author("desktop", Some("k2")), as_recorded("desktop"));
        // An ID no key has leaves the name as recorded.
        assert_eq!(names.author("laptop", Some("k9")), as_recorded("laptop"));
    }

    #[test]
    fn a_name_a_user_or_admin_token_holds_maps_only_through_the_id() {
        let names = names();
        assert_eq!(names.author("alice", None), as_recorded("alice"));
        assert_eq!(
            names.author("alice", Some("k2")),
            renamed("desktop", "alice")
        );
    }

    #[test]
    fn the_command_lines_author_maps_only_through_the_id() {
        // No user or admin token is named `admin`, but a key once was.
        let names = KeyNames::from_rows(KeyNameRows {
            keys: vec![("k1".into(), "laptop".into())],
            past: vec![("k1".into(), "admin".into())],
            people: vec![],
        });
        assert_eq!(names.author("admin", None), as_recorded("admin"));
        assert_eq!(
            names.author("admin", Some("k1")),
            renamed("laptop", "admin")
        );
    }

    #[test]
    fn a_documents_writer_maps_through_its_recorded_key() {
        let mut names = names();
        names.writers.insert("JD-1".into(), "k2".into());
        assert_eq!(
            names.last_writer("JD-1", "alice"),
            renamed("desktop", "alice")
        );
        assert_eq!(names.last_writer("JD-2", "alice"), as_recorded("alice"));
        assert_eq!(
            names.last_writer("JD-2", "laptop"),
            renamed("laptop-3", "laptop")
        );
    }

    #[test]
    fn off_shows_every_name_as_recorded() {
        let off = KeyNames::default();
        assert_eq!(off.author("laptop", None), as_recorded("laptop"));
        assert_eq!(off.author("laptop", Some("k1")), as_recorded("laptop"));
    }

    #[test]
    fn shows_the_recorded_name_beside_the_current_one() {
        assert_eq!(
            renamed("laptop-3", "laptop").to_string(),
            "laptop-3 (recorded as laptop)"
        );
        assert_eq!(as_recorded("dev").to_string(), "dev");
    }
}
