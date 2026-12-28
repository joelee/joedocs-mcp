//! The top bar's suggestions (JD-112 REQ-04): documents matching what is
//! being typed, by ID, title, close match and text, in that order; for
//! filters alone, such as `type:plans`, the newest ones (JD-168 D-17).

use std::collections::HashSet;

use super::{Error, Store};
use crate::db::{self, DocumentRow, Narrow};
use crate::document::DocumentId;
use crate::search::query::MAX_QUERY_CHARS;
use crate::search::{Query, typo};

/// Most title rows (IDs, titles and close matches).
pub const MAX_TITLE_ROWS: usize = 5;

/// Most rows for filters alone.
pub const MAX_NEWEST_ROWS: usize = 5;

/// Most text rows.
pub const MAX_TEXT_ROWS: usize = 3;

/// Below this many title documents, close matches and text matches are
/// looked for.
const FEW: usize = 3;

/// Fewest characters a query needs before anything is suggested.
pub const MIN_QUERY_CHARS: usize = 2;

/// Fewest characters a query needs before close matches are looked for.
const MIN_CLOSE_CHARS: usize = 4;

/// One suggested document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    /// The document.
    pub document: DocumentRow,
    /// The sub-file that matched best, for a file of a multi-file
    /// document; `None` for the main file.
    pub file: Option<String>,
    /// A close match: found only by allowing for a typing mistake.
    pub close: bool,
    /// For a text row, the matching part of the body, with matches between
    /// `«` and `»`.
    pub snippet: Option<String>,
}

/// What a query suggests: nothing in any list means nothing was found, or
/// that a filter is still being typed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Suggestions {
    /// Documents by ID, title, alias or sub-file path, then close matches:
    /// at most [`MAX_TITLE_ROWS`].
    pub titles: Vec<Suggestion>,
    /// Other documents whose text matches: at most [`MAX_TEXT_ROWS`].
    pub texts: Vec<Suggestion>,
    /// For filters with no words to find, the documents changed last that
    /// they let through: at most [`MAX_NEWEST_ROWS`], and nothing in the
    /// other lists.
    pub newest: Vec<Suggestion>,
    /// A filter in the text has no value yet, or one that does not exist:
    /// nothing was looked for.
    pub unfinished: bool,
}

impl Suggestions {
    /// Whether nothing was found.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.titles.is_empty() && self.texts.is_empty() && self.newest.is_empty()
    }
}

impl Store {
    /// Suggests live documents of `projects` (already authorised) for
    /// `input`, the text in the top bar's search box. Archived documents
    /// and files are never suggested.
    ///
    /// 1. A document ID, or the start of one, its dash optional (`jd1`,
    ///    JD-148 REQ-18): the exact document, then the
    ///    others whose number starts with it. Then titles, aliases and
    ///    sub-file paths, the word being typed as a prefix.
    /// 2. Below 3 documents, and with 4 or more characters typed: close
    ///    matches, within one edit of a word of 4 to 7 letters and two of 8
    ///    or more, from the title words of the projects searched.
    /// 3. Text: below 3 documents with a full word typed, or whatever the
    ///    titles found for text in double quotes or a `body:` term. Never
    ///    close matches; never a document already in the titles.
    ///
    /// A quick link typed with words narrows both to what links to it, for
    /// a reader who sees the projects `visible` (JD-164 D-14); what the
    /// link itself names is the caller's to offer. Filters in the text,
    /// such as `type:plans`, narrow every step, and alone list the newest
    /// documents (JD-168 D-17).
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`], [`Error::Invalid`] for a query
    /// over [`MAX_QUERY_CHARS`] characters, and database errors.
    pub fn suggest(
        &self,
        projects: &[String],
        visible: Option<&[String]>,
        input: &str,
    ) -> Result<Suggestions, Error> {
        if input.chars().count() > MAX_QUERY_CHARS {
            return Err(Error::invalid(
                "query",
                format!("must be at most {MAX_QUERY_CHARS} characters"),
            ));
        }
        let project_ids = self.project_ids(projects)?;
        let typed = input.trim();
        let mut found = Suggestions::default();
        if project_ids.is_empty() || typed.chars().count() < MIN_QUERY_CHARS {
            return Ok(found);
        }
        if let Some(id) = DocumentId::from_typed(typed) {
            for document in db::documents_by_number(
                &self.conn,
                id.key(),
                id.seq(),
                &project_ids,
                MAX_TITLE_ROWS,
            )? {
                found.titles.push(Suggestion {
                    document,
                    file: None,
                    close: false,
                    snippet: None,
                });
            }
        }
        found.unfinished = Query::open_filter(input).is_some() || Query::is_unfinished(input);
        if found.unfinished {
            return Ok(found);
        }
        // A query that cannot be searched (only exclusions, too many
        // terms) suggests what its ID gives.
        let Some(query) = Query::parse(input).ok().flatten() else {
            return Ok(found);
        };
        let filters = match self.query_filters(&query, visible, visible) {
            Ok(filters) => filters,
            Err(Error::Invalid { .. }) => {
                found.unfinished = true;
                return Ok(found);
            }
            Err(err) => return Err(err),
        };
        // Every step leaves out what the query's exclusions leave out of
        // the full search (JD-112 AMD01-02), and a document already listed.
        let excluded = query.excluded_fts5();
        let links = self.link_filters(&query, visible)?.files;
        let (conditions, columns) = (filters.conditions(), filters.columns());
        let narrow = Narrow {
            project_ids: &project_ids,
            excluded: excluded.as_deref(),
            links: &links,
            conditions: &conditions,
            columns: &columns,
        };
        if !filters.is_empty() && query.words().find.is_none() {
            let newest = db::newest(&self.conn, narrow, MAX_NEWEST_ROWS)?;
            found.newest = newest
                .into_iter()
                .map(|(document, file)| Suggestion {
                    document,
                    file,
                    close: false,
                    snippet: None,
                })
                .collect();
            return Ok(found);
        }
        self.suggest_matches(&query, narrow, typed, &mut found)?;
        Ok(found)
    }

    /// Adds what the words of `query`, typed as `typed`, match among what
    /// `narrow` lets through: titles, close matches, then the text.
    fn suggest_matches(
        &self,
        query: &Query,
        narrow: Narrow<'_>,
        typed: &str,
        found: &mut Suggestions,
    ) -> Result<(), Error> {
        let titles = |expr: &str, close: bool, found: &mut Suggestions| {
            let room = MAX_TITLE_ROWS.saturating_sub(found.titles.len());
            for (document, file) in
                db::title_matches(&self.conn, expr, narrow, &shown(found), room)?
            {
                found.titles.push(Suggestion {
                    document,
                    file,
                    close,
                    snippet: None,
                });
            }
            Ok::<_, Error>(())
        };
        if let Some((expr, _)) = query.titles_fts5(&mut |_, _| Vec::new()) {
            titles(&expr, false, found)?;
        }
        let chars = typed.chars().filter(|c| *c != '"').count();
        if found.titles.len() < FEW && chars >= MIN_CLOSE_CHARS {
            let words = db::title_words(&self.conn)?;
            let excluded_words = query.excluded_words();
            let held = Narrow {
                excluded: None,
                links: &[],
                ..narrow
            };
            let mut failed = None;
            let close = query.titles_fts5(&mut |word, prefix| {
                if failed.is_some() {
                    return Vec::new();
                }
                self.close_words(word, prefix, &words, &excluded_words, held)
                    .unwrap_or_else(|err| {
                        failed = Some(err);
                        Vec::new()
                    })
            });
            if let Some(err) = failed {
                return Err(err.into());
            }
            if let Some((expr, true)) = close {
                titles(&expr, true, found)?;
            }
        }

        let forced = query.wants_text();
        if (forced || found.titles.len() < FEW)
            && let Some(expr) = query.text_fts5(forced)
        {
            for ((document, file), snippet) in
                db::text_matches(&self.conn, &expr, narrow, &shown(found), MAX_TEXT_ROWS)?
            {
                found.texts.push(Suggestion {
                    document,
                    file,
                    close: false,
                    snippet,
                });
            }
        }
        Ok(())
    }
}

impl Store {
    /// The close words for `word` (a prefix when `prefix`): from `words`,
    /// every project's title words, closest first then the most used,
    /// leaving out `excluded` words and words no live entry of
    /// `held` lets through holds before the limit, so words used only
    /// outside what is searched never push out one inside it (JD-116).
    fn close_words(
        &self,
        word: &str,
        prefix: bool,
        words: &[(String, i64)],
        excluded: &[String],
        held: Narrow<'_>,
    ) -> rusqlite::Result<Vec<String>> {
        let mut kept = Vec::new();
        for candidate in typo::close_candidates(word, prefix, words) {
            if kept.len() == typo::MAX_CLOSE_WORDS {
                break;
            }
            if !excluded.iter().any(|x| x.as_str() == candidate)
                && db::title_word_held(&self.conn, candidate, prefix, held)?
            {
                kept.push(candidate.to_owned());
            }
        }
        Ok(kept)
    }
}

/// The documents already in the title rows.
fn shown(found: &Suggestions) -> HashSet<String> {
    found
        .titles
        .iter()
        .map(|row| row.document.id.clone())
        .collect()
}
