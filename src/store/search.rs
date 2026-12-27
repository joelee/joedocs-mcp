//! Searching documents by text and front matter.

use serde_json::{Map, Value};

use super::documents::{DocumentInfo, check_member, document_info};
use super::search_links::{LinkFilters, LinkTarget};
use super::{Error, Store};
use crate::db::{self, SearchQuery};
use crate::search::{Query, Words, filter};

/// Most results one search page may return.
pub const MAX_SEARCH_LIMIT: u64 = 200;

/// What to search for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchRequest {
    /// Projects to search, already authorised. An empty list finds nothing.
    pub projects: Vec<String>,
    /// Only this type; `None` or `"all"` for every type.
    pub doc_type: Option<String>,
    /// Only these types, as well as `doc_type`: a document of any type
    /// named matches; none named (and `doc_type` unset) is every type
    /// (JD-100 D-13, the web Search's several types).
    pub doc_types: Vec<String>,
    /// Text to find, in the query grammar of [`crate::search::query`], and
    /// filters, which narrow what the other fields allow (JD-168). Empty
    /// for a pure front matter search.
    pub query: String,
    /// Front matter conditions, as described in [`crate::search::filter`].
    pub filters: Map<String, Value>,
    /// 1-based position of the first result.
    pub start: u64,
    /// Most results to return, 1 to [`MAX_SEARCH_LIMIT`].
    pub limit: u64,
    /// Only this document's files (its main file included), if set.
    pub document_id: Option<String>,
    /// The projects the caller may see, when some are hidden from them: a
    /// quick link in `query` to a document of another names nothing, as if
    /// there were no such document (JD-164 D-14), and `project:` with
    /// another's name is refused as an unknown one (JD-168 D-13). `None` when they see
    /// every project.
    pub visible: Option<Vec<String>>,
}

/// One search result.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    /// The document.
    pub document: DocumentInfo,
    /// Relevance, higher is better; `None` without a text query.
    pub score: Option<f64>,
    /// The best-matching part of the body, with matches between `«` and
    /// `»`; `None` without a text query.
    pub snippet: Option<String>,
    /// The file that matched, for a file of a multi-file document (its path
    /// inside the folder); `None` for a main file.
    pub file: Option<String>,
    /// The comment that matched, as `JD-89-12`, for a comment hit
    /// ([`Store::search_with_comments`]); `None` for a document's file.
    pub comment: Option<String>,
}

/// One page of search results.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchResults {
    /// Best first; without a text query, most recently updated first.
    pub items: Vec<SearchHit>,
    /// How many documents match in total.
    pub total: u64,
    /// `start` for the next page, if there is one.
    pub next_start: Option<u64>,
    /// What the query's quick link names, if it has one (JD-164 D-14).
    pub target: Option<LinkTarget>,
}

impl Store {
    /// The row IDs of the projects named `projects`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`] and database errors.
    pub(super) fn project_ids(&self, projects: &[String]) -> Result<Vec<i64>, Error> {
        projects
            .iter()
            .map(|name| {
                db::find_project(&self.conn, name)?
                    .filter(|p| p.name == *name)
                    .map(|p| p.id)
                    .ok_or_else(|| Error::ProjectNotFound(name.clone()))
            })
            .collect()
    }

    /// Searches live documents by text and front matter.
    ///
    /// # Errors
    ///
    /// Returns [`Error::ProjectNotFound`], [`Error::Invalid`] for a bad type,
    /// query, filter, start or limit, and database errors.
    pub fn search(&self, request: &SearchRequest) -> Result<SearchResults, Error> {
        self.search_with_comments(request, false)
    }

    /// [`Store::search`], with the live comments of the documents searched
    /// too when `include_comments` is set and there is text or a quick link
    /// to find (JD-137 D-10, JD-164 D-14): their hits are merged with the
    /// files', by relevance or, without text, the latest first, and `total`
    /// and paging cover both. A comment hit names its comment.
    ///
    /// # Errors
    ///
    /// As [`Store::search`].
    pub fn search_with_comments(
        &self,
        request: &SearchRequest,
        include_comments: bool,
    ) -> Result<SearchResults, Error> {
        let doc_types = self.searched_types(request)?;
        let parsed = Query::parse(&request.query).map_err(|e| Error::invalid("query", e.0))?;
        let mut conditions =
            filter::parse(&request.filters).map_err(|e| Error::invalid("filters", e.0))?;
        let project_ids = self.project_ids(&request.projects)?;
        let document_id = request
            .document_id
            .as_deref()
            .map(|id| {
                id.parse::<crate::document::DocumentId>()
                    .map(|id| id.to_string())
                    .map_err(|e| Error::invalid("document_id", e.to_string()))
            })
            .transpose()?;
        let visible = request.visible.as_deref();
        let (words, comment_words, links, target) = match &parsed {
            Some(query) => (
                query.words(),
                query.comment_words(),
                self.link_filters(query, visible)?,
                self.search_target(query, visible)?,
            ),
            None => (Words::default(), None, LinkFilters::default(), None),
        };
        // What the text asks for holds beside the arguments: both narrow.
        let in_text = parsed
            .as_ref()
            .map(|query| self.query_filters(query, visible, visible))
            .transpose()?
            .unwrap_or_default();
        conditions.extend(in_text.conditions());
        let columns = in_text.columns();
        let offset = request.start - 1;
        let mut query = SearchQuery {
            project_ids: &project_ids,
            doc_types: &doc_types,
            text: words.find.as_deref(),
            without: words.leave_out.as_deref(),
            links: &links.files,
            conditions: &conditions,
            columns: &columns,
            document_id: document_id.as_deref(),
            offset,
            limit: request.limit,
        };
        let comment_words = comment_words.filter(|_| include_comments);
        if comment_words.is_some() {
            // The best offset + limit of each, merged, then paged.
            query.offset = 0;
            query.limit = offset.saturating_add(request.limit);
        }
        let (rows, mut total) = db::search_documents(&self.conn, &query)?;
        // Each hit counts its document's files, as `get` and `list` do.
        let mut items: Vec<(String, SearchHit)> = rows
            .into_iter()
            .map(|row| {
                let hit = SearchHit {
                    document: document_info(&self.conn, &row.document)?,
                    score: row.score,
                    snippet: row.snippet,
                    file: row.file,
                    comment: None,
                };
                Ok((row.updated, hit))
            })
            .collect::<Result<_, Error>>()?;
        if let Some(words) = comment_words {
            let comment_query = SearchQuery {
                text: words.find.as_deref(),
                without: words.leave_out.as_deref(),
                links: &links.comments,
                ..query.clone()
            };
            let (comments, comment_total) =
                db::search_comments(&self.conn, &comment_query, query.limit)?;
            total += comment_total;
            for found in comments {
                let hit = SearchHit {
                    comment: Some(format!("{}-{}", found.document.id, found.number)),
                    document: document_info(&self.conn, &found.document)?,
                    score: found.score,
                    snippet: found.snippet,
                    file: None,
                };
                items.push((found.updated, hit));
            }
            // Stable: on equal scores files stay before comments.
            items.sort_by(|(a_updated, a), (b_updated, b)| match (a.score, b.score) {
                (Some(a), Some(b)) => b.total_cmp(&a),
                _ => b_updated.cmp(a_updated),
            });
            items = items
                .into_iter()
                .skip(usize::try_from(offset).unwrap_or(usize::MAX))
                .take(usize::try_from(request.limit).unwrap_or(usize::MAX))
                .collect();
        }
        let shown = offset + items.len() as u64;
        Ok(SearchResults {
            items: items.into_iter().map(|(_, hit)| hit).collect(),
            total,
            next_start: (shown < total).then_some(shown + 1),
            target,
        })
    }

    /// The types `request` asks for, once its types and paging are checked.
    fn searched_types(&self, request: &SearchRequest) -> Result<Vec<String>, Error> {
        let mut doc_types = request.doc_types.clone();
        if let Some(doc_type) = request.doc_type.as_deref().filter(|t| *t != "all")
            && !doc_types.iter().any(|t| t == doc_type)
        {
            doc_types.push(doc_type.to_owned());
        }
        for doc_type in &doc_types {
            check_member("type", doc_type, &self.settings.types)?;
        }
        if request.start == 0 {
            return Err(Error::invalid("start", "must be 1 or more"));
        }
        if request.limit == 0 || request.limit > MAX_SEARCH_LIMIT {
            return Err(Error::invalid(
                "limit",
                format!("must be 1 to {MAX_SEARCH_LIMIT}"),
            ));
        }
        Ok(doc_types)
    }
}
