//! The parameters and result of `check_for_changes` (JD-164 D-07, D-08).
//! An answer names documents, files, revisions, comments, approvals and
//! sent answers, never the text or the title of any.

use rmcp::schemars;
use serde::{Deserialize, Serialize};

use super::ToolError;
use super::approval_tools::kind_name;
use crate::store::{
    self, AttentionChange, Changes, DocumentChange, Followed, MAX_CHECKED_DOCUMENTS,
    MAX_FOLLOWED_REVIEWS, NewAnswersMade, NewApprovalMade, NewCommentMade, NewRevision, Position,
    Standing, Stands,
};

/// Arguments of `check_for_changes`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CheckForChangesParams {
    /// The documents to check, 1 to 20: the `documents` of the last
    /// answer as they are, or, the first time, each one's ID with the
    /// revision and the last comment you know.
    pub documents: Vec<DocumentPosition>,
}

/// A document and how far you know it; in an answer, where it stands now.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DocumentPosition {
    /// Document ID, e.g. JD-42.
    pub document_id: String,
    /// The latest revision you know. Left out, no revision is reported,
    /// unless this is a review of another document you send: then it counts
    /// from what that one's `reviews` say, and is new when they leave it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    /// The number of the last comment you know, 0 for none. Left out, no
    /// comment is reported, unless this is such a review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_comment: Option<u64>,
    /// The number of the last approval you know (3 for JD-42-A3), 0 for
    /// none. Left out, no approval is reported, unless this is such a review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_approval: Option<u64>,
    /// How many times answers to its questions were sent or revoked, as far
    /// as you know (`last_answers` of `list_comments`), 0 for never. Left
    /// out, none is reported, unless this is such a review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_answers: Option<u64>,
    /// Only in an answer, and ignored when sent back: `archived`, or
    /// `unavailable` for a document that is not there or that you may not
    /// read. Absent for a live document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// The reviews of the document (documents of type reviews, in its
    /// project, whose front matter names it), the newest 20.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reviews: Vec<ReviewPosition>,
}

/// A review of a document and how far you know it; in an answer, where it
/// stands now.
#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewPosition {
    /// The review's document ID.
    pub document_id: String,
    /// The latest revision you know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    /// The number of the last comment you know, 0 for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_comment: Option<u64>,
    /// The number of the last approval you know, 0 for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_approval: Option<u64>,
    /// How many times answers to its questions were sent or revoked, as far
    /// as you know, 0 for never.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_answers: Option<u64>,
}

impl CheckForChangesParams {
    /// The documents to check, refusing too few or too many.
    pub(super) fn followed(self) -> Result<Vec<Followed>, ToolError> {
        let most = |count: usize, limit: usize, what: &str| {
            if count > limit {
                let message = format!("may hold at most {limit} {what}, not {count}");
                return Err(store::Error::invalid("documents", message));
            }
            Ok(())
        };
        if self.documents.is_empty() {
            return Err(store::Error::invalid("documents", "must name a document").into());
        }
        most(self.documents.len(), MAX_CHECKED_DOCUMENTS, "documents")?;
        self.documents
            .into_iter()
            .map(|document| {
                let reviews = document.reviews;
                most(reviews.len(), MAX_FOLLOWED_REVIEWS, "reviews of a document")?;
                Ok(Followed {
                    at: Position {
                        document_id: document.document_id,
                        revision: document.revision,
                        last_comment: document.last_comment,
                        last_approval: document.last_approval,
                        last_answers: document.last_answers,
                    },
                    reviews: reviews.into_iter().map(Position::from).collect(),
                })
            })
            .collect()
    }
}

impl From<ReviewPosition> for Position {
    fn from(review: ReviewPosition) -> Self {
        Self {
            document_id: review.document_id,
            revision: review.revision,
            last_comment: review.last_comment,
            last_approval: review.last_approval,
            last_answers: review.last_answers,
        }
    }
}

impl From<Position> for ReviewPosition {
    fn from(position: Position) -> Self {
        Self {
            document_id: position.document_id,
            revision: position.revision,
            last_comment: position.last_comment,
            last_approval: position.last_approval,
            last_answers: position.last_answers,
        }
    }
}

impl From<Stands> for DocumentPosition {
    fn from(stands: Stands) -> Self {
        let Followed { at, reviews } = stands.now;
        Self {
            document_id: at.document_id,
            revision: at.revision,
            last_comment: at.last_comment,
            last_approval: at.last_approval,
            last_answers: at.last_answers,
            state: match stands.standing {
                Standing::Live => None,
                Standing::Archived => Some("archived".to_owned()),
                Standing::Unavailable => Some("unavailable".to_owned()),
            },
            reviews: reviews.into_iter().map(ReviewPosition::from).collect(),
        }
    }
}

/// Result of `check_for_changes`.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct CheckForChangesOut {
    /// The documents that changed; empty when nothing did.
    pub changes: Vec<DocumentChangeOut>,
    /// Where each document stands now, in the order sent: send this back
    /// with the next check.
    pub documents: Vec<DocumentPosition>,
}

/// What changed in one document. Read the text with `get_document`,
/// `diff_document` and `list_comments`.
#[derive(Debug, Serialize, schemars::JsonSchema)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is an independent fact about the change"
)]
pub struct DocumentChangeOut {
    /// The document's ID.
    pub document_id: String,
    /// Its type, e.g. plans.
    #[serde(rename = "type")]
    pub doc_type: String,
    /// For a review: the checked document it reviews.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review_of: Option<String>,
    /// Present, and true, for a review that is new to you, as you sent no
    /// revision or comment of it: all of it is new.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schemars(default)]
    pub new: bool,
    /// Present, and true, when it is archived now.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schemars(default)]
    pub archived: bool,
    /// Its new revisions, oldest first: at most the newest 50.
    pub revisions: Vec<ChangedRevisionOut>,
    /// Present, and true, when older new revisions are not listed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schemars(default)]
    pub more_revisions: bool,
    /// Its new comments, oldest first: at most the newest 50.
    pub comments: Vec<NewCommentOut>,
    /// Present, and true, when older new comments are not listed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schemars(default)]
    pub more_comments: bool,
    /// Its new approvals and withdrawals, oldest first: at most the newest
    /// 50. Absent when there are none. Read them with `list_approvals`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schemars(default)]
    pub approvals: Vec<NewApprovalOut>,
    /// Present, and true, when older new approvals are not listed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schemars(default)]
    pub more_approvals: bool,
    /// The answers to its questions that people sent, or revoked, oldest
    /// first: at most the newest 50. Absent when there are none. Read them
    /// with `list_comments`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schemars(default)]
    pub answers: Vec<NewAnswersOut>,
    /// Present, and true, when older ones are not listed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schemars(default)]
    pub more_answers: bool,
    /// Its status, when it is not what it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<StatusChangeOut>,
    /// What became of its `attention` flag, when it is not what it was:
    /// `set`, `changed` or `removed`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attention: Option<String>,
}

/// One new revision.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ChangedRevisionOut {
    /// Its number.
    pub revision: u64,
    /// What happened, e.g. `create`, `update` or `archive`.
    pub action: String,
    /// Whether the main file changed.
    pub main_file: bool,
    /// The other files that changed, e.g. builder/log.
    pub files: Vec<String>,
    /// Who wrote it: the key's or the user's name.
    pub author: String,
    /// The client it was written with.
    pub client: String,
}

/// One new comment.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct NewCommentOut {
    /// The comment's ID, e.g. JD-42-3.
    pub id: String,
    /// Who wrote it: the key's or the user's name.
    pub author: String,
    /// The client it was written with.
    pub client: String,
    /// The comment it answers, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    /// Present, and true, when a person resolved the document's
    /// `attention` flag with it. It is never an approval.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    #[schemars(default)]
    pub resolved_attention: bool,
}

/// One new approval, or the withdrawal of one.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct NewApprovalOut {
    /// Its ID, e.g. JD-42-A3.
    pub id: String,
    /// `user_approval`: a signed-in user approved, in the web interface.
    /// `recorded_by_key`: an API key wrote an approver's name in the
    /// document, and nothing more is proven. `withdrawal`: the approval
    /// that `withdraws` names no longer stands.
    pub kind: String,
    /// On a withdrawal: the approval it ends.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdraws: Option<String>,
    /// The approved file, when it is not the main file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The approved revision.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    /// Who wrote it: the user's or the key's name.
    pub author: String,
    /// The client it was written with.
    pub client: String,
}

/// A person's answers to the document's questions that are new, or that
/// they took back.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct NewAnswersOut {
    /// The ID of the comment that holds them, e.g. JD-42-3.
    pub id: String,
    /// What happened last: `submitted`, `feedback` (with questions left
    /// open) or `revoked`.
    pub status: String,
    /// The person who sent them.
    pub author: String,
    /// The file that asks, by its path then, when it is not the main file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The document's revision they were given to.
    pub revision: u64,
}

/// A status that is not what it was.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct StatusChangeOut {
    /// The status then; absent for a document that is new to you.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The status now.
    pub to: String,
}

impl TryFrom<Changes> for CheckForChangesOut {
    type Error = ToolError;

    /// The answer, refused when a document was sent as further on than it
    /// is.
    fn try_from(changes: Changes) -> Result<Self, ToolError> {
        if !changes.ahead.is_empty() {
            return Err(store::Error::invalid(
                "documents",
                format!(
                    "{} is not as far on as the position sent, as after a restore from a backup: \
                     send its document_id alone, without the numbers, to start from now",
                    changes.ahead.join(", ")
                ),
            )
            .into());
        }
        Ok(Self {
            changes: changes.changes.into_iter().map(Into::into).collect(),
            documents: changes.documents.into_iter().map(Into::into).collect(),
        })
    }
}

impl From<DocumentChange> for DocumentChangeOut {
    fn from(change: DocumentChange) -> Self {
        let id = change.document_id;
        let comment = |made: NewCommentMade| NewCommentOut {
            id: format!("{id}-{}", made.number),
            author: made.author,
            client: made.client,
            reply_to: made.reply_to.map(|n| format!("{id}-{n}")),
            resolved_attention: made.resolved_attention,
        };
        let approval = |made: NewApprovalMade| NewApprovalOut {
            id: format!("{id}-A{}", made.number),
            kind: kind_name(made.kind).to_owned(),
            withdraws: made.withdraws.map(|n| format!("{id}-A{n}")),
            file: made.file,
            revision: made.revision,
            author: made.author,
            client: made.client,
        };
        let answers = |made: NewAnswersMade| NewAnswersOut {
            id: format!("{id}-{}", made.number),
            status: made.status.as_str().to_owned(),
            author: made.author,
            file: made.file,
            revision: made.revision,
        };
        Self {
            comments: change.comments.into_iter().map(comment).collect(),
            approvals: change.approvals.into_iter().map(approval).collect(),
            more_approvals: change.more_approvals,
            answers: change.answers.into_iter().map(answers).collect(),
            more_answers: change.more_answers,
            document_id: id,
            doc_type: change.doc_type,
            review_of: change.review_of,
            new: change.new,
            archived: change.archived,
            revisions: change.revisions.into_iter().map(Into::into).collect(),
            more_revisions: change.more_revisions,
            more_comments: change.more_comments,
            status: change.status.map(|status| StatusChangeOut {
                from: status.from,
                to: status.to,
            }),
            attention: change.attention.map(|change| {
                match change {
                    AttentionChange::Set => "set",
                    AttentionChange::Changed => "changed",
                    AttentionChange::Removed => "removed",
                }
                .to_owned()
            }),
        }
    }
}

impl From<NewRevision> for ChangedRevisionOut {
    fn from(revision: NewRevision) -> Self {
        Self {
            revision: revision.revision,
            action: revision.action,
            main_file: revision.main_file,
            files: revision.files,
            author: revision.author,
            client: revision.client,
        }
    }
}
