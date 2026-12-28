//! Filters in a search's text (JD-168 REQ-01 to REQ-03): `type:`, `status:`,
//! `project:` and `tag:`, their values checked against the settings and the
//! projects the caller sees, as conditions on what a search finds.

use super::{Error, Store};
use crate::db::{self, ColumnFilter, DocumentColumn};
use crate::document::front_matter::check_tag;
use crate::search::filter::Condition;
use crate::search::{FilterKey, Query, TextFilter, typo};

/// Most values an error lists (JD-168 D-13).
const MAX_LISTED: usize = 20;

/// The values one prefix asks for, as the settings, the projects or, for a
/// tag, the text write them; each once.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FilterValues {
    /// Any of these; empty for every value.
    pub wanted: Vec<String>,
    /// None of these.
    pub excluded: Vec<String>,
}

/// What the filters in a search's text ask for: all of it must hold.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextFilters {
    /// From `type:`.
    pub types: FilterValues,
    /// From `status:`, of the file itself.
    pub statuses: FilterValues,
    /// From `project:`, by name.
    pub projects: FilterValues,
    /// From `tag:` or `tags:`, of the file itself.
    pub tags: FilterValues,
}

impl TextFilters {
    /// Whether the text has no filter.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    fn values(&mut self, key: FilterKey) -> &mut FilterValues {
        match key {
            FilterKey::Type => &mut self.types,
            FilterKey::Status => &mut self.statuses,
            FilterKey::Project => &mut self.projects,
            FilterKey::Tag => &mut self.tags,
        }
    }

    /// The conditions on the document. Nothing wanted gives none, since an
    /// empty list finds nothing.
    pub(super) fn columns(&self) -> Vec<ColumnFilter> {
        [
            (DocumentColumn::Type, &self.types),
            (DocumentColumn::Project, &self.projects),
        ]
        .into_iter()
        .flat_map(|(column, values)| {
            [(&values.wanted, false), (&values.excluded, true)]
                .into_iter()
                .filter(|(values, _)| !values.is_empty())
                .map(move |(values, excluded)| ColumnFilter {
                    column,
                    values: values.clone(),
                    excluded,
                })
        })
        .collect()
    }

    /// The conditions on the file's own front matter.
    pub(super) fn conditions(&self) -> Vec<Condition> {
        [("status", &self.statuses), ("tags", &self.tags)]
            .into_iter()
            .flat_map(|(key, values)| {
                let wanted =
                    (!values.wanted.is_empty()).then(|| Condition::any_of(key, &values.wanted));
                let excluded = values.excluded.iter().map(|v| Condition::not(key, v));
                wanted.into_iter().chain(excluded)
            })
            .collect()
    }
}

impl Store {
    /// What the filters in `text`, a search's query, ask for, for a reader
    /// who sees the projects `visible` and is offered those of them in
    /// `offered`, their project set (JD-100). Nothing is searched.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a query that cannot be read and for a
    /// value that does not exist, saying which do, and database errors. A
    /// project the reader may not see is like one that does not exist; one
    /// they see but are not offered is only not listed.
    pub fn text_filters(
        &self,
        text: &str,
        visible: &[String],
        offered: &[String],
    ) -> Result<TextFilters, Error> {
        match Query::parse(text).map_err(|e| Error::invalid("query", e.0))? {
            Some(query) => self.query_filters(&query, Some(visible), Some(offered)),
            None => Ok(TextFilters::default()),
        }
    }

    /// The values the filter `text` ends in may have, when it has none yet
    /// (`Types: home, plans` for `cache type:`), for a reader who is offered
    /// the projects `offered`. `None` for a tag, which may be any.
    #[must_use]
    pub fn values_to_type(&self, text: &str, offered: &[String]) -> Option<String> {
        let key = Query::open_filter(text)?;
        let known = match key {
            FilterKey::Type => &self.settings.types,
            FilterKey::Status => &self.settings.statuses,
            FilterKey::Project => offered,
            FilterKey::Tag => return None,
        };
        (!known.is_empty()).then(|| allowed(key, known))
    }

    /// [`Store::text_filters`] of a parsed query; `None` for every project.
    pub(super) fn query_filters(
        &self,
        query: &Query,
        visible: Option<&[String]>,
        offered: Option<&[String]>,
    ) -> Result<TextFilters, Error> {
        let mut filters = TextFilters::default();
        for filter in query.filters() {
            let known = self.known_values(filter.key, visible)?;
            for value in &filter.values {
                let value = match &known {
                    Some(known) => known
                        .iter()
                        .find(|k| k.eq_ignore_ascii_case(value))
                        .cloned()
                        .ok_or_else(|| {
                            let mut listed = known.clone();
                            if filter.key == FilterKey::Project {
                                listed.retain(|k| offered.is_none_or(|o| o.contains(k)));
                            }
                            unknown(filter, value, &listed)
                        })?,
                    None => tag(filter, value)?,
                };
                let values = filters.values(filter.key);
                let list = if filter.excluded {
                    &mut values.excluded
                } else {
                    &mut values.wanted
                };
                if !list.contains(&value) {
                    list.push(value);
                }
            }
        }
        Ok(filters)
    }

    /// The values `key` may have, for a caller who sees the projects
    /// `visible`; `None` for a tag, which may be any.
    fn known_values(
        &self,
        key: FilterKey,
        visible: Option<&[String]>,
    ) -> Result<Option<Vec<String>>, Error> {
        Ok(match key {
            FilterKey::Type => Some(self.settings.types.clone()),
            FilterKey::Status => Some(self.settings.statuses.clone()),
            FilterKey::Project => Some(
                db::list_projects(&self.conn)?
                    .into_iter()
                    .map(|project| project.name)
                    .filter(|name| visible.is_none_or(|v| v.contains(name)))
                    .collect(),
            ),
            FilterKey::Tag => None,
        })
    }
}

/// `value` as a tag, when one can be written so.
fn tag(filter: &TextFilter, value: &str) -> Result<String, Error> {
    check_tag(value).map_err(|rule| {
        let quotes = in_quotes(filter);
        Error::invalid(
            "query",
            format!("no tag can be \"{value}\": tags {rule}. {quotes}"),
        )
    })?;
    Ok(value.to_owned())
}

/// The values a filter of `key` may have: `Types: home, plans`.
fn allowed(key: FilterKey, known: &[String]) -> String {
    let plural = match key {
        FilterKey::Type => "Types",
        FilterKey::Status => "Statuses",
        FilterKey::Project => "Projects",
        FilterKey::Tag => "Tags",
    };
    format!("{plural}: {}", listed(known))
}

/// Why `value` is refused, with the values `known` to use instead (JD-168
/// D-13).
fn unknown(filter: &TextFilter, value: &str, known: &[String]) -> Error {
    let name = filter.key.name();
    let mut message = format!("no {name} \"{value}\"");
    if let Some(close) = closest(value, known) {
        message = format!("{message}; did you mean {close}?");
    } else {
        message.push('.');
    }
    if !known.is_empty() {
        message = format!("{message} {}.", allowed(filter.key, known));
    }
    Error::invalid("query", format!("{message} {}", in_quotes(filter)))
}

fn in_quotes(filter: &TextFilter) -> String {
    format!(
        "To search for the words, put \"{}\" in quotes",
        filter.written
    )
}

/// The value of `known` meant by `value`: the only one that starts with it,
/// else the closest within the edits a suggestion allows.
fn closest(value: &str, known: &[String]) -> Option<String> {
    let typed = value.to_lowercase();
    let mut starts = known
        .iter()
        .filter(|k| k.to_lowercase().starts_with(&typed));
    if let (Some(one), None) = (starts.next(), starts.next()) {
        return Some(one.clone());
    }
    let words: Vec<(String, i64)> = known.iter().map(|k| (k.clone(), 1)).collect();
    typo::close_words(&typed, false, &words)
        .first()
        .map(|&word| word.to_owned())
}

/// `values` for a message: the first [`MAX_LISTED`], and how many more.
fn listed(values: &[String]) -> String {
    let shown = values[..values.len().min(MAX_LISTED)].join(", ");
    match values.len().saturating_sub(MAX_LISTED) {
        0 => shown,
        more => format!("{shown}, and {more} more"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_closest_value_starts_with_the_text_or_is_a_typing_mistake_away() {
        let known = ["plans", "ideas", "issues", "in-progress"].map(str::to_owned);
        for (typed, meant) in [
            ("p", Some("plans")),
            ("PLAN", Some("plans")),
            ("in", Some("in-progress")),
            ("isues", Some("issues")),
            ("palns", Some("plans")),
            // Two start with it, and it is too short for a mistake.
            ("i", None),
            ("notes", None),
            ("", None),
        ] {
            assert_eq!(closest(typed, &known).as_deref(), meant, "{typed}");
        }
    }
}
