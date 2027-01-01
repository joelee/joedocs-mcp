//! Listing a document's comments, a page at a time (JD-137 D-08).

use super::answer_status::{DocumentAnswers, StandingSet};
use super::comment_changes::read_comment;
use super::comments::{
    ANSWERED_FILE, ANSWERED_REQUEST, ANSWERED_ROLE, RESOLVED_ATTENTION, comment_path,
};
use super::documents::{integrity, live_row, parse_id};
use super::{Error, Store};
use crate::db::{self, CommentRow};
use crate::document::front_matter::{self, Fields};

/// Most comments one page may hold.
pub const MAX_COMMENT_LIMIT: u64 = 200;

/// Which of a document's comments to list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentsRequest<'a> {
    /// The document's ID.
    pub document_id: &'a str,
    /// Only the comments numbered above this; 0 for all.
    pub since: u64,
    /// 1-based position of the first comment, among those above `since`.
    pub start: u64,
    /// Most comments to return, 1 to [`MAX_COMMENT_LIMIT`].
    pub limit: u64,
}

/// One comment of a page: a live one with its text, or a removed one
/// without.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedComment {
    /// The comment's row.
    pub row: CommentRow,
    /// Its ID, as `JD-89-12`.
    pub id: String,
    /// The comment it answers, as an ID.
    pub reply_to: Option<String>,
    /// Its text; `None` for a removed comment.
    pub content: Option<String>,
    /// The attention flag it resolved (JD-159 D-15), on a live comment
    /// that did.
    pub resolved_attention: Option<String>,
    /// The request for approval it answered with feedback (JD-173 REQ-03),
    /// on a live comment that did.
    pub answered_request: Option<String>,
    /// The file that asked, when it was not the main file.
    pub answered_file: Option<String>,
    /// The role on the project, when they sent it, of the person whose
    /// feedback it is: `admin` or `writer`.
    pub answered_role: Option<String>,
    /// The answers it holds and where they stand (JD-179 D-16), on a live
    /// comment that holds some. What the server recorded, never what a
    /// comment's text says.
    pub answers: Option<StandingSet>,
}

/// One page of a document's comments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentPage {
    /// The document's ID.
    pub document_id: String,
    /// Oldest first.
    pub comments: Vec<ListedComment>,
    /// The highest comment number the document has given, removed
    /// comments included.
    pub last_comment: u64,
    /// How many times answers were sent or revoked.
    pub last_answers: u64,
    /// `start` for the next page, if there is one.
    pub next_start: Option<u64>,
}

/// The part of a list that a request asks for.
#[derive(Debug, Clone, Copy)]
pub(super) struct Page {
    skip: usize,
    take: usize,
}

impl Page {
    /// `limit` items from the 1-based `start`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a bad `start` or `limit`.
    pub(super) fn new(start: u64, limit: u64) -> Result<Self, Error> {
        if start == 0 {
            return Err(Error::invalid("start", "must be 1 or more"));
        }
        if limit == 0 || limit > MAX_COMMENT_LIMIT {
            return Err(Error::invalid(
                "limit",
                format!("must be 1 to {MAX_COMMENT_LIMIT}"),
            ));
        }
        Ok(Self {
            skip: usize::try_from(start - 1).unwrap_or(usize::MAX),
            take: usize::try_from(limit).unwrap_or(usize::MAX),
        })
    }

    /// The page of `items`, and `start` for the next one, if there is one.
    pub(super) fn of<T>(self, items: Vec<T>) -> (Vec<T>, Option<u64>) {
        let shown = self.skip.saturating_add(self.take);
        let next_start = (shown < items.len()).then(|| shown as u64 + 1);
        let page = items.into_iter().skip(self.skip).take(self.take);
        (page.collect(), next_start)
    }
}

impl Store {
    /// A page of the comments of live document `request.document_id`,
    /// oldest first: live comments with their text, read from their files,
    /// and removed ones as placeholders.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a malformed ID, a bad `start` or
    /// `limit`, [`Error::NotFound`], [`Error::Archived`],
    /// [`Error::Integrity`] for a comment file changed outside the server,
    /// and database errors.
    pub fn list_comments(&self, request: &CommentsRequest<'_>) -> Result<CommentPage, Error> {
        let page = Page::new(request.start, request.limit)?;
        let row = live_row(&self.conn, &parse_id(request.document_id)?)?;
        let newer: Vec<CommentRow> = db::document_comments(&self.conn, &row.id)?
            .into_iter()
            .filter(|comment| comment.number > request.since)
            .collect();
        let (newer, next_start) = page.of(newer);
        let last_answers = db::last_answers_seq(&self.conn, &row.id)?;
        let sets = if last_answers == 0 || newer.is_empty() {
            None
        } else {
            Some(DocumentAnswers::of(self, row.clone())?)
        };
        let comments = newer
            .into_iter()
            .map(|comment| {
                let (content, fields) = if comment.removed_at.is_some() {
                    (None, Fields::new())
                } else {
                    let path = comment_path(&row, comment.number);
                    let text = read_comment(&self.paths.home, &row, &comment, &path)?;
                    let parsed = front_matter::parse(&text).map_err(|_| integrity(&row))?;
                    (Some(parsed.body.to_owned()), parsed.fields)
                };
                let text = |key: &str| {
                    let value = fields.get(key).and_then(serde_json::Value::as_str);
                    value.map(str::to_owned)
                };
                let answers = match &sets {
                    Some(sets) => sets.standing_of(comment.number)?,
                    None => None,
                };
                // The keys of a request's feedback are a set's too.
                let feedback = |key| text(key).filter(|_| answers.is_none());
                Ok(ListedComment {
                    id: format!("{}-{}", row.id, comment.number),
                    reply_to: comment.reply_to.map(|n| format!("{}-{n}", row.id)),
                    content,
                    resolved_attention: text(RESOLVED_ATTENTION),
                    answered_request: text(ANSWERED_REQUEST),
                    answered_file: feedback(ANSWERED_FILE),
                    answered_role: feedback(ANSWERED_ROLE),
                    answers,
                    row: comment,
                })
            })
            .collect::<Result<_, Error>>()?;
        Ok(CommentPage {
            last_comment: db::last_comment_seq(&self.conn, &row.id)?,
            last_answers,
            document_id: row.id,
            comments,
            next_start,
        })
    }
}
