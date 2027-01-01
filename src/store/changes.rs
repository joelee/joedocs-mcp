//! What changed in some documents since the caller last looked (JD-164
//! REQ-02, REQ-03, REQ-15): their new revisions, comments and approvals
//! (JD-173 REQ-07), the answers sent and revoked (JD-179 D-18), and whether
//! the status or the `attention` flag changed, with the reviews that name
//! them. It says what changed and where each document stands now, never the
//! text of a document, a comment, an answer, a summary or the flag, nor a
//! title: the caller reads those with the other tools.

use std::collections::HashMap;
use std::time::Duration;

use super::comment_changes::read_comment;
use super::comments::{RESOLVED_ATTENTION, comment_path};
use super::documents::{ARCHIVE, integrity, parse_id};
use super::{AnswerStatus, Error, Store};
use crate::clock::format_timestamp;
use crate::db::{self, ApprovalKind, DocumentRow};
use crate::document::front_matter;

/// Most documents one check may name.
pub const MAX_CHECKED_DOCUMENTS: usize = 20;

/// Most reviews followed with one document: the newest.
pub const MAX_FOLLOWED_REVIEWS: usize = 20;

/// Most revisions, and most comments, listed for one document: the newest.
pub const MAX_LISTED_CHANGES: usize = 50;

/// The document type whose documents are followed with those they name.
const REVIEWS: &str = "reviews";

/// Where a document stood when the caller last looked. A part left out
/// counts from where the document stands now, so nothing of it is reported,
/// unless the call says more of it elsewhere (see [`Store::changes_since`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Position {
    /// The document's ID.
    pub document_id: String,
    /// The latest revision the caller knows.
    pub revision: Option<u64>,
    /// The highest comment number the caller knows.
    pub last_comment: Option<u64>,
    /// The highest approval number the caller knows.
    pub last_approval: Option<u64>,
    /// How many times answers were sent or revoked, as far as the caller
    /// knows.
    pub last_answers: Option<u64>,
}

/// A document to check, and its reviews as the caller last saw them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Followed {
    /// The document.
    pub at: Position,
    /// Its reviews the caller knows.
    pub reviews: Vec<Position>,
}

/// Whether a document can still be followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// It is live.
    Live,
    /// It is archived.
    Archived,
    /// There is no such document, or the caller may not read it: the two
    /// are not told apart.
    Unavailable,
}

/// Where a checked document stands now, to send with the next check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stands {
    /// Where its changes were counted from: the positions sent, but where
    /// it stands now for one that was left out or was ahead, and later
    /// where an age limit passed over older changes.
    pub since: Followed,
    /// The document, and its live reviews, newest
    /// [`MAX_FOLLOWED_REVIEWS`], oldest first.
    pub now: Followed,
    /// Whether it can still be followed.
    pub standing: Standing,
}

/// One new revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRevision {
    /// Its number.
    pub revision: u64,
    /// What happened, e.g. `update`.
    pub action: String,
    /// Whether the main file changed.
    pub main_file: bool,
    /// The other files that changed, by path.
    pub files: Vec<String>,
    /// The key or user that wrote it.
    pub author: String,
    /// The client it was written with.
    pub client: String,
    /// When (UTC).
    pub at: String,
}

/// One new comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewCommentMade {
    /// Its number in the document.
    pub number: u64,
    /// The key or user that wrote it.
    pub author: String,
    /// The client it was written with.
    pub client: String,
    /// When (UTC).
    pub at: String,
    /// The number of the comment it answers.
    pub reply_to: Option<u64>,
    /// Whether it resolved the document's `attention` flag.
    pub resolved_attention: bool,
}

/// One new approval, or the withdrawal of one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewApprovalMade {
    /// Its number in the document.
    pub number: u64,
    /// What it is.
    pub kind: ApprovalKind,
    /// The number of the approval a withdrawal ends.
    pub withdraws: Option<u64>,
    /// The approved file's path then; `None` for the main file.
    pub file: Option<String>,
    /// The approved revision.
    pub revision: Option<u64>,
    /// The key or user that wrote it.
    pub author: String,
    /// The client it was written with.
    pub client: String,
    /// When (UTC).
    pub at: String,
}

/// Answers a person sent, or revoked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewAnswersMade {
    /// The number of the comment that holds them.
    pub number: u64,
    /// What happened last: sent, as answers or as feedback, or revoked.
    pub status: AnswerStatus,
    /// The file they answer, by its path then; `None` for the main file.
    pub file: Option<String>,
    /// The document's revision they were given to.
    pub revision: u64,
    /// The person's name.
    pub author: String,
    /// When (UTC).
    pub at: String,
}

/// A status that is not what the caller last saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusChange {
    /// The status then; `None` when the caller had not seen the document.
    pub from: Option<String>,
    /// The status now.
    pub to: String,
}

/// What became of the `attention` flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttentionChange {
    /// It is set, and was not.
    Set,
    /// It is set, to another text.
    Changed,
    /// It is no longer set.
    Removed,
}

/// What changed in one document.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is an independent fact about the change"
)]
pub struct DocumentChange {
    /// The document's ID.
    pub document_id: String,
    /// Its type.
    pub doc_type: String,
    /// The checked document it is a review of.
    pub review_of: Option<String>,
    /// Whether it is a review the caller did not know.
    pub new: bool,
    /// Whether it is archived now.
    pub archived: bool,
    /// Its new revisions, oldest first.
    pub revisions: Vec<NewRevision>,
    /// Whether there are more new revisions, older than those listed.
    pub more_revisions: bool,
    /// Its new comments that have not been removed since, oldest first.
    pub comments: Vec<NewCommentMade>,
    /// Whether there are more new comments, older than those listed.
    pub more_comments: bool,
    /// Its new approvals and withdrawals, oldest first.
    pub approvals: Vec<NewApprovalMade>,
    /// Whether there are more of them, older than those listed.
    pub more_approvals: bool,
    /// The answers sent or revoked since, oldest first, each set once.
    pub answers: Vec<NewAnswersMade>,
    /// Whether there are more of them, older than those listed.
    pub more_answers: bool,
    /// Its status, when it changed.
    pub status: Option<StatusChange>,
    /// Its `attention` flag, when it changed.
    pub attention: Option<AttentionChange>,
}

impl DocumentChange {
    /// When the newest of its revisions, comments, approvals and answers
    /// was made.
    #[must_use]
    pub fn at(&self) -> Option<&str> {
        let revision = self.revisions.last().map(|r| r.at.as_str());
        let comment = self.comments.last().map(|c| c.at.as_str());
        let approval = self.approvals.last().map(|a| a.at.as_str());
        let answers = self.answers.last().map(|a| a.at.as_str());
        revision.max(comment).max(approval).max(answers)
    }
}

/// The answer to a check.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    /// The documents that changed: each one checked, then its reviews.
    pub changes: Vec<DocumentChange>,
    /// Where each document checked stands, in the order sent.
    pub documents: Vec<Stands>,
    /// The documents the caller places ahead of where they are, as after
    /// a restore from a backup. They count as sent without a position.
    pub ahead: Vec<String>,
    /// Whether an age limit passed over changes the caller did not know.
    pub passed_over: bool,
}

impl Position {
    /// The position of `row` for one who knows it up to `known`.
    fn of(row: &DocumentRow, known: Known) -> Self {
        Self {
            document_id: row.id.clone(),
            revision: Some(known.revision),
            last_comment: Some(known.last_comment),
            last_approval: Some(known.last_approval),
            last_answers: Some(known.last_answers),
        }
    }

    /// No position: only the document's ID.
    fn unknown(id: String) -> Self {
        Self {
            document_id: id,
            ..Self::default()
        }
    }
}

/// The document ID in `position`, as the index has it.
fn id_of(position: &Position) -> Result<String, Error> {
    Ok(parse_id(&position.document_id)?.to_string())
}

/// The revision, and the numbers of comments, approvals and answers, up to
/// which the caller knows a document.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Known {
    revision: u64,
    last_comment: u64,
    last_approval: u64,
    last_answers: u64,
}

impl Known {
    /// The later of the two, part by part.
    fn or_later(self, other: Self) -> Self {
        Self {
            revision: self.revision.max(other.revision),
            last_comment: self.last_comment.max(other.last_comment),
            last_approval: self.last_approval.max(other.last_approval),
            last_answers: self.last_answers.max(other.last_answers),
        }
    }
}

/// The numbers a call sends of one document, the earliest of each kind.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Sent {
    revision: Option<u64>,
    last_comment: Option<u64>,
    last_approval: Option<u64>,
    last_answers: Option<u64>,
}

impl Sent {
    /// Adds the numbers of `position`, of a document that stands at `now`.
    /// Returns whether it can be right: one ahead of `now` counts as `now`.
    fn add(&mut self, position: &Position, now: Known) -> bool {
        let latest = Self {
            revision: Some(now.revision),
            last_comment: Some(now.last_comment),
            last_approval: Some(now.last_approval),
            last_answers: Some(now.last_answers),
        };
        let ahead = position.revision > latest.revision
            || position.last_comment > latest.last_comment
            || position.last_approval > latest.last_approval
            || position.last_answers > latest.last_answers;
        let sent = if ahead {
            latest
        } else {
            Self {
                revision: position.revision,
                last_comment: position.last_comment,
                last_approval: position.last_approval,
                last_answers: position.last_answers,
            }
        };
        let earliest = |known: Option<u64>, sent| known.into_iter().chain(sent).min();
        self.revision = earliest(self.revision, sent.revision);
        self.last_comment = earliest(self.last_comment, sent.last_comment);
        self.last_approval = earliest(self.last_approval, sent.last_approval);
        self.last_answers = earliest(self.last_answers, sent.last_answers);
        !ahead
    }
}

/// All that a call says of one document: on its own, and as a review of
/// others it checks (JD-164 AMD02-D-07).
#[derive(Default)]
struct Said {
    /// What it was sent with itself.
    itself: Sent,
    /// What the documents it is a review of were sent with for it.
    as_review: Sent,
    /// Whether one of those came with a position of its own, but without it.
    left_out: bool,
    /// The first document checked that it is a review of.
    review_of: Option<String>,
    /// Whether its changes are in the answer.
    reported: bool,
}

impl Said {
    /// Where the changes of the document, which stands at `now`, count
    /// from. Of each number: the one sent with it, else the one a document
    /// it reviews was sent with, else none of it is known when it is new
    /// to such a document, and all of it when nothing says otherwise.
    fn known(&self, now: Known) -> Known {
        let part = |itself: Option<u64>, as_review: Option<u64>, now| {
            let unsaid = if self.left_out { 0 } else { now };
            itself.or(as_review).unwrap_or(unsaid)
        };
        Known {
            revision: part(self.itself.revision, self.as_review.revision, now.revision),
            last_comment: part(
                self.itself.last_comment,
                self.as_review.last_comment,
                now.last_comment,
            ),
            last_approval: part(
                self.itself.last_approval,
                self.as_review.last_approval,
                now.last_approval,
            ),
            last_answers: part(
                self.itself.last_answers,
                self.as_review.last_answers,
                now.last_answers,
            ),
        }
    }

    /// Whether the document is a review the caller does not know.
    fn is_new(&self) -> bool {
        self.left_out && [self.itself, self.as_review] == [Sent::default(); 2]
    }
}

/// A document to check, found.
struct Checked {
    row: DocumentRow,
    now: Known,
    /// Whether a review it was sent without is new to the caller.
    tells_new: bool,
    /// Its reviews: those sent with it, then the others.
    reviews: Vec<CheckedReview>,
    /// The IDs of its live reviews, oldest first.
    named: Vec<String>,
}

/// A review of a document to check.
struct CheckedReview {
    row: DocumentRow,
    now: Known,
    /// Whether the document was sent with it.
    listed: bool,
}

impl Store {
    /// What changed in `documents`, and in the reviews that name them,
    /// since the positions given, but for changes older than `max_age`.
    /// `readable` says whether the caller may read a project.
    ///
    /// A review is a live document of type `reviews`, of the same project,
    /// whose front matter names the document. One the caller did not send
    /// is new to it, unless the document came without a position.
    ///
    /// The order of `documents` does not matter, and each document is
    /// reported once: two may share a review, and a review may be sent on
    /// its own too. The numbers sent with it count then, else the earliest
    /// of those its documents were sent with, so its ID alone hides nothing.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a malformed ID, and storage errors.
    pub fn changes_since(
        &self,
        documents: &[Followed],
        max_age: Option<Duration>,
        readable: &dyn Fn(&str) -> bool,
    ) -> Result<Changes, Error> {
        let floor = max_age.and_then(|age| self.clock.now().checked_sub(age).ok());
        let floor = floor.map(format_timestamp);
        let floor = floor.as_deref();
        // Everything is read from one moment, so a position never passes a
        // change this answer does not have.
        let _snapshot = self.conn.unchecked_transaction()?;
        let mut answer = Changes::default();
        // All that was sent is gathered before anything is counted.
        let mut said = HashMap::new();
        let mut checked = Vec::with_capacity(documents.len());
        for followed in documents {
            let id = id_of(&followed.at)?;
            let found = self.find_checked(&id, followed, readable, &mut said, &mut answer)?;
            checked.push((id, found));
        }
        for (id, found) in checked {
            let Some(found) = found else {
                let unknown = Followed {
                    at: Position::unknown(id),
                    reviews: Vec::new(),
                };
                answer.documents.push(Stands {
                    since: unknown.clone(),
                    now: unknown,
                    standing: Standing::Unavailable,
                });
                continue;
            };
            let (row, now) = (&found.row, found.now);
            let at = self.report(row, now, floor, &mut said, &mut answer)?;
            let mut since = Vec::new();
            for review in &found.reviews {
                let at = self.report(&review.row, review.now, floor, &mut said, &mut answer)?;
                // One that is new to the caller stays so for the position too.
                if review.listed || !found.tells_new {
                    since.push(at);
                }
            }
            let live = |id: &String| found.reviews.iter().find(|review| review.row.id == *id);
            let live = found.named.iter().filter_map(live);
            answer.documents.push(Stands {
                since: Followed { at, reviews: since },
                now: Followed {
                    at: Position::of(row, now),
                    reviews: live.map(|r| Position::of(&r.row, r.now)).collect(),
                },
                standing: if row.archived_at.is_some() {
                    Standing::Archived
                } else {
                    Standing::Live
                },
            });
        }
        Ok(answer)
    }

    /// Finds the document `followed` names and its reviews, and adds what
    /// was sent of each to `said`, and to `answer` those placed ahead of
    /// where they are. `None` for a document that is not there or that the
    /// caller may not read. A review sent that is of another project or
    /// type is passed over in silence: the caller may not know that it
    /// exists.
    fn find_checked(
        &self,
        id: &str,
        followed: &Followed,
        readable: &dyn Fn(&str) -> bool,
        said: &mut HashMap<String, Said>,
        answer: &mut Changes,
    ) -> Result<Option<Checked>, Error> {
        let row = db::get_document(&self.conn, id)?.filter(|row| readable(&row.project));
        let Some(row) = row else { return Ok(None) };
        let mut note_ahead = |id: &str| {
            if !answer.ahead.iter().any(|ahead| ahead == id) {
                answer.ahead.push(id.to_owned());
            }
        };
        let now = self.known_now(&row)?;
        let itself = &mut said.entry(row.id.clone()).or_default().itself;
        let placed = itself.add(&followed.at, now);
        if !placed {
            note_ahead(&row.id);
        }
        let numbered = followed.at != Position::unknown(followed.at.document_id.clone());
        let tells_new = placed && numbered;

        let named = db::documents_naming(&self.conn, &row, REVIEWS, MAX_FOLLOWED_REVIEWS)?;
        let mut sent: Vec<(String, Option<&Position>)> = Vec::new();
        for position in &followed.reviews {
            sent.push((id_of(position)?, Some(position)));
        }
        for id in &named {
            if !sent.iter().any(|(known, _)| known == id) {
                sent.push((id.clone(), None));
            }
        }
        let mut reviews = Vec::with_capacity(sent.len());
        for (id, position) in sent {
            let review = db::get_document(&self.conn, &id)?
                .filter(|r| r.project_id == row.project_id && r.doc_type == REVIEWS);
            let Some(review) = review else { continue };
            let now = self.known_now(&review)?;
            let of = said.entry(id).or_default();
            of.review_of.get_or_insert_with(|| row.id.clone());
            match position {
                Some(position) if !of.as_review.add(position, now) => note_ahead(&review.id),
                Some(_) => {}
                None => of.left_out |= tells_new,
            }
            reviews.push(CheckedReview {
                row: review,
                now,
                listed: position.is_some(),
            });
        }
        Ok(Some(Checked {
            row,
            now,
            tells_new,
            reviews,
            named,
        }))
    }

    /// Adds what changed in `row`, which stands at `now`, to `answer`,
    /// unless it is there, and returns where that was counted from.
    fn report(
        &self,
        row: &DocumentRow,
        now: Known,
        floor: Option<&str>,
        said: &mut HashMap<String, Said>,
        answer: &mut Changes,
    ) -> Result<Position, Error> {
        let said = said.entry(row.id.clone()).or_default();
        let known = self.not_before(floor, row, said.known(now), answer)?;
        if !std::mem::replace(&mut said.reported, true)
            && let Some(mut change) = self.change_in(row, known, now)?
        {
            change.new = said.is_new();
            change.review_of.clone_from(&said.review_of);
            answer.changes.push(change);
        }
        Ok(Position::of(row, known))
    }

    /// `known`, or later where `row` changed before `floor` after it: what
    /// lies between is passed over, which `answer` notes.
    fn not_before(
        &self,
        floor: Option<&str>,
        row: &DocumentRow,
        known: Known,
        answer: &mut Changes,
    ) -> Result<Known, Error> {
        let Some(floor) = floor else {
            return Ok(known);
        };
        let (revision, last_comment, last_approval, last_answers) =
            db::last_before(&self.conn, &row.id, floor)?;
        let old = Known {
            revision,
            last_comment,
            last_approval,
            last_answers,
        };
        let later = known.or_later(old);
        answer.passed_over |= later != known;
        Ok(later)
    }

    /// Where `row` stands.
    fn known_now(&self, row: &DocumentRow) -> Result<Known, Error> {
        Ok(Known {
            revision: row.revision,
            last_comment: db::last_comment_seq(&self.conn, &row.id)?,
            last_approval: db::last_approval_seq(&self.conn, &row.id)?,
            last_answers: db::last_answers_seq(&self.conn, &row.id)?,
        })
    }

    /// What changed in `row` between `known` and `now`; `None` when
    /// nothing did, or only comments that are removed again.
    fn change_in(
        &self,
        row: &DocumentRow,
        known: Known,
        now: Known,
    ) -> Result<Option<DocumentChange>, Error> {
        let (revisions, more_revisions) = if known.revision < now.revision {
            self.new_revisions(row, known.revision)?
        } else {
            (Vec::new(), false)
        };
        let (comments, more_comments) = if known.last_comment < now.last_comment {
            self.new_comments(row, known.last_comment)?
        } else {
            (Vec::new(), false)
        };
        let (approvals, more_approvals) = if known.last_approval < now.last_approval {
            self.new_approvals(row, known.last_approval)?
        } else {
            (Vec::new(), false)
        };
        let (answers, more_answers) = if known.last_answers < now.last_answers {
            self.new_answers(row, known.last_answers)?
        } else {
            (Vec::new(), false)
        };
        let quiet = revisions.is_empty() && comments.is_empty() && approvals.is_empty();
        if quiet && answers.is_empty() {
            return Ok(None);
        }
        let archived = row.archived_at.is_some();
        let (status, attention) = if !archived && row.main_revision > known.revision {
            self.new_flags(row, known.revision)?
        } else {
            (None, None)
        };
        Ok(Some(DocumentChange {
            document_id: row.id.clone(),
            doc_type: row.doc_type.clone(),
            review_of: None,
            new: false,
            archived,
            revisions,
            more_revisions,
            comments,
            more_comments,
            approvals,
            more_approvals,
            answers,
            more_answers,
            status,
            attention,
        }))
    }

    /// The revisions of `row` after `known`, oldest first, and whether
    /// older ones were left out.
    fn new_revisions(
        &self,
        row: &DocumentRow,
        known: u64,
    ) -> Result<(Vec<NewRevision>, bool), Error> {
        let page = MAX_LISTED_CHANGES as u64 + 1;
        let mut found = db::list_revisions(&self.conn, &row.id, 0, page)?;
        found.retain(|revision| revision.revision > known);
        let more = found.len() > MAX_LISTED_CHANGES;
        found.truncate(MAX_LISTED_CHANGES);
        let changed = db::revision_files(&self.conn, &row.id)?;
        let revisions = found
            .into_iter()
            .rev()
            .map(|revision| {
                let files = || changed.iter().filter(|c| c.revision == revision.revision);
                NewRevision {
                    main_file: files().any(|c| c.main),
                    files: files()
                        .filter(|c| !c.main)
                        .map(|c| c.path.clone())
                        .collect(),
                    revision: revision.revision,
                    action: revision.action,
                    author: revision.author,
                    client: revision.client,
                    at: revision.created_at,
                }
            })
            .collect();
        Ok((revisions, more))
    }

    /// The live comments of `row` numbered above `known`, oldest first,
    /// and whether older ones were left out.
    fn new_comments(
        &self,
        row: &DocumentRow,
        known: u64,
    ) -> Result<(Vec<NewCommentMade>, bool), Error> {
        let mut found = db::document_comments(&self.conn, &row.id)?;
        found.retain(|comment| comment.number > known && comment.removed_at.is_none());
        let more = found.len() > MAX_LISTED_CHANGES;
        let comments = found
            .split_off(found.len().saturating_sub(MAX_LISTED_CHANGES))
            .into_iter()
            .map(|comment| NewCommentMade {
                resolved_attention: self.resolved_attention(row, &comment),
                number: comment.number,
                author: comment.author,
                client: comment.client,
                at: comment.created_at,
                reply_to: comment.reply_to,
            })
            .collect();
        Ok((comments, more))
    }

    /// The approvals and withdrawals of `row` numbered above `known`,
    /// oldest first, and whether older ones were left out. A withdrawal
    /// names the file and the revision of the approval it ends.
    fn new_approvals(
        &self,
        row: &DocumentRow,
        known: u64,
    ) -> Result<(Vec<NewApprovalMade>, bool), Error> {
        let records = db::document_approvals(&self.conn, &row.id)?;
        let new = |record: &&db::ApprovalRow| record.number > known;
        let count = records.iter().filter(new).count();
        let older = count.saturating_sub(MAX_LISTED_CHANGES);
        let approvals = records
            .iter()
            .filter(new)
            .skip(older)
            .map(|record| {
                let ended = |number| records.iter().find(|r| r.number == number);
                let approved = record.withdraws.and_then(ended).unwrap_or(record);
                NewApprovalMade {
                    number: record.number,
                    kind: record.kind(),
                    withdraws: record.withdraws,
                    file: approved.file.clone(),
                    revision: approved.revision,
                    author: record.author.clone(),
                    client: record.client.clone(),
                    at: record.created_at.clone(),
                }
            })
            .collect();
        Ok((approvals, older > 0))
    }

    /// The answers to `row` that were sent or revoked after `known`, oldest
    /// first, and whether older ones were left out. Those of a removed
    /// comment are, as the comment is.
    fn new_answers(
        &self,
        row: &DocumentRow,
        known: u64,
    ) -> Result<(Vec<NewAnswersMade>, bool), Error> {
        let mut made: Vec<(u64, NewAnswersMade)> = db::answer_sets_of(&self.conn, &row.id)?
            .into_iter()
            .filter(|set| !set.removed)
            .map(|set| {
                let sent = if set.row.feedback {
                    AnswerStatus::Feedback
                } else {
                    AnswerStatus::Submitted
                };
                let (seq, status, at) = match set.row.revoked {
                    Some((by, seq)) => (seq, AnswerStatus::Revoked, by.at),
                    None => (set.row.sent_seq, sent, set.sent_at),
                };
                let made = NewAnswersMade {
                    number: set.number,
                    status,
                    file: set.row.file,
                    revision: set.row.revision,
                    author: set.author,
                    at,
                };
                (seq, made)
            })
            .filter(|(seq, _)| *seq > known)
            .collect();
        made.sort_by_key(|(seq, _)| *seq);
        let older = made.len().saturating_sub(MAX_LISTED_CHANGES);
        let answers = made.into_iter().skip(older).map(|(_, made)| made);
        Ok((answers.collect(), older > 0))
    }

    /// Whether `comment` resolved its document's flag. One whose file does
    /// not read as it was written counts as not: `list_comments` says what
    /// is wrong with it.
    fn resolved_attention(&self, row: &DocumentRow, comment: &db::CommentRow) -> bool {
        let path = comment_path(row, comment.number);
        read_comment(&self.paths.home, row, comment, &path).is_ok_and(|text| {
            front_matter::parse(&text)
                .is_ok_and(|parsed| parsed.fields.contains_key(RESOLVED_ATTENTION))
        })
    }

    /// The status and the `attention` flag of the live `row`, where they
    /// are not as they were at revision `known`, whose main file is read
    /// from the history.
    fn new_flags(
        &self,
        row: &DocumentRow,
        known: u64,
    ) -> Result<(Option<StatusChange>, Option<AttentionChange>), Error> {
        let (old_status, old_flag) = self.flags_at(row, known)?;
        let status = (old_status.as_ref() != Some(&row.status)).then(|| StatusChange {
            from: old_status,
            to: row.status.clone(),
        });
        let attention = match (old_flag, self.attention_text(&row.id)?) {
            (None, Some(_)) => Some(AttentionChange::Set),
            (Some(_), None) => Some(AttentionChange::Removed),
            (Some(old), Some(new)) if old != new => Some(AttentionChange::Changed),
            _ => None,
        };
        Ok((status, attention))
    }

    /// The status and the non-empty `attention` text of `row`'s main file
    /// at `revision`; none at revision 0.
    fn flags_at(
        &self,
        row: &DocumentRow,
        revision: u64,
    ) -> Result<(Option<String>, Option<String>), Error> {
        let mut found = db::get_revision(&self.conn, &row.id, revision)?;
        // An archive has no content of its own: the one before it has.
        if found.as_ref().is_some_and(|r| r.action == ARCHIVE) {
            found = db::get_revision(&self.conn, &row.id, revision - 1)?;
        }
        let Some(found) = found else {
            return Ok((None, None));
        };
        let text = self.committed_text(row, &found)?;
        let fields = front_matter::parse(&text)
            .map_err(|_| integrity(row))?
            .fields;
        let status = fields.get("status").and_then(|v| v.as_str());
        let flag = fields.get("attention").map(|value| match value {
            serde_json::Value::String(text) => text.clone(),
            other => other.to_string(),
        });
        Ok((
            status.map(str::to_owned),
            flag.filter(|text| !text.trim().is_empty()),
        ))
    }
}
