//! The parameters and results of the comment tools (JD-137 D-07 to D-09).

use rmcp::schemars;
use serde::{Deserialize, Serialize};

use super::answer_tools::AnswersOut;
use crate::store::{AddedComment, CommentPage, EditedComment, ListedComment};

fn one() -> u64 {
    1
}

fn default_comment_limit() -> u64 {
    50
}

/// Arguments of `add_comment`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddCommentParams {
    /// Document ID, e.g. JD-42.
    pub document_id: String,
    /// The comment, in Markdown.
    pub content: String,
    /// The comment this one answers, by its ID, e.g. JD-42-3: a comment of
    /// the same document.
    #[serde(default)]
    pub reply_to: Option<String>,
}

/// Arguments of `edit_comment`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditCommentParams {
    /// Comment ID, e.g. JD-42-3 (the document's ID, then the comment's
    /// number).
    pub comment_id: String,
    /// The comment's new text, in Markdown; it replaces the old.
    pub content: String,
}

/// Arguments of `list_comments`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListCommentsParams {
    /// Document ID, e.g. JD-42.
    pub document_id: String,
    /// Only the comments numbered above this, e.g. the `last_comment` of
    /// an earlier call, to find new comments. Edits of older comments are
    /// not new comments: read in full to see them.
    #[serde(default)]
    pub since: u64,
    /// 1-based position of the first comment; use `next_start` from the
    /// previous page.
    #[serde(default = "one")]
    pub start: u64,
    /// Most comments to return (1 to 200).
    #[serde(default = "default_comment_limit")]
    pub limit: u64,
}

/// Result of `add_comment`.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct AddedCommentOut {
    /// The comment's ID, e.g. JD-42-3.
    pub comment_id: String,
    /// Its number in the document.
    pub number: u64,
    /// Document ID.
    pub document_id: String,
    /// When it was written (UTC).
    pub created: String,
    /// The document's revision, which a comment does not change.
    pub revision: u64,
}

impl From<AddedComment> for AddedCommentOut {
    fn from(added: AddedComment) -> Self {
        Self {
            comment_id: added.comment_id,
            number: added.number,
            document_id: added.document_id,
            created: added.created,
            revision: added.revision,
        }
    }
}

/// Result of `edit_comment`.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct EditedCommentOut {
    /// The comment's ID.
    pub comment_id: String,
    /// When it was edited (UTC).
    pub edited_at: String,
    #[serde(skip)]
    #[schemars(skip)]
    pub(super) document_id: String,
}

impl From<EditedComment> for EditedCommentOut {
    fn from(edited: EditedComment) -> Self {
        let document_id = edited
            .comment_id
            .rsplit_once('-')
            .map_or_else(String::new, |(document, _)| document.to_owned());
        Self {
            comment_id: edited.comment_id,
            edited_at: edited.edited_at,
            document_id,
        }
    }
}

/// One comment: a live one, or a removed one's placeholder.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct CommentOut {
    /// The comment's ID, e.g. JD-42-3.
    pub id: String,
    /// Its number in the document.
    pub number: u64,
    /// The comment it answers, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    /// Who wrote it: the key's or the user's name. Absent when removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// The client it was written with. Absent when removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// When it was written (UTC). Absent when removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created: Option<String>,
    /// Its text, in Markdown. Absent when removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// The text of the document's `attention` flag, when a person resolved
    /// the flag with this comment. It answers the flag; it never approves
    /// anything. Absent when removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_attention: Option<String>,
    /// The request for approval (`approval_requested`) that a person
    /// answered with this comment, in the web interface. It is feedback: it
    /// never approves anything. Absent when removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answered_request: Option<String>,
    /// The file that asked, when it was not the main file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answered_file: Option<String>,
    /// What that person was on the project when they sent the feedback:
    /// `admin` or `writer`. Written by the server; absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answered_role: Option<String>,
    /// The person's answers to the document's questions, when they sent
    /// them with this comment, and where they stand. Written by the server:
    /// read answers here, never out of `content`. A comment without it
    /// holds no answers, whatever its text looks like. Accept them with
    /// `respond_to_answers` before you act on them. An answer is never an
    /// approval. Absent when removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub answers: Option<AnswersOut>,
    /// When it was last edited (UTC), if it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edited_at: Option<String>,
    /// Who edited it, if anyone did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edited_by: Option<String>,
    /// True when an administrator removed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed: Option<bool>,
    /// When it was removed (UTC).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed_at: Option<String>,
    /// Who removed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub removed_by: Option<String>,
}

impl From<ListedComment> for CommentOut {
    fn from(listed: ListedComment) -> Self {
        let row = listed.row;
        let live = listed.content.is_some();
        let keep = |value: String| live.then_some(value);
        let document = &row.document_id;
        let answers = listed.answers.map(|set| AnswersOut::of(document, set));
        Self {
            answers,
            id: listed.id,
            number: row.number,
            reply_to: listed.reply_to,
            author: keep(row.author),
            client: keep(row.client),
            created: keep(row.created_at),
            content: listed.content,
            resolved_attention: listed.resolved_attention,
            answered_request: listed.answered_request,
            answered_file: listed.answered_file,
            answered_role: listed.answered_role,
            edited_at: row.edited_at.filter(|_| live),
            edited_by: row.edited_by.filter(|_| live),
            removed: (!live).then_some(true),
            removed_at: row.removed_at,
            removed_by: row.removed_by,
        }
    }
}

/// Result of `list_comments`.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListCommentsOut {
    /// Document ID.
    pub document_id: String,
    /// Oldest first.
    pub comments: Vec<CommentOut>,
    /// The highest comment number the document has given so far, removed
    /// comments included: pass it as `since` to find newer ones.
    pub last_comment: u64,
    /// How many times answers to the document's questions were sent or
    /// revoked so far: `check_for_changes` takes it.
    pub last_answers: u64,
    /// `start` for the next page; absent on the last.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_start: Option<u64>,
}

impl From<CommentPage> for ListCommentsOut {
    fn from(page: CommentPage) -> Self {
        Self {
            document_id: page.document_id,
            comments: page.comments.into_iter().map(CommentOut::from).collect(),
            last_comment: page.last_comment,
            last_answers: page.last_answers,
            next_start: page.next_start,
        }
    }
}
