//! What changed in some documents since the caller last looked (JD-164
//! REQ-02, REQ-03, REQ-15): their new revisions and comments, and whether
//! the status or the `attention` flag changed, with the reviews that name
//! them. It says what changed and where each document stands now, never the
//! text of a document, a comment, a summary or the flag, nor a title: the
//! caller reads those with the other tools.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use super::comment_changes::read_comment;
use super::comments::{RESOLVED_ATTENTION, comment_path};
use super::documents::{ARCHIVE, integrity, parse_id};
use super::{Error, Store};
use crate::clock::format_timestamp;
use crate::db::{self, DocumentRow};
use crate::document::front_matter;

/// Most documents one check may name.
pub const MAX_CHECKED_DOCUMENTS: usize = 20;

/// Most reviews followed with one document: the newest.
pub const MAX_FOLLOWED_REVIEWS: usize = 20;

/// Most revisions, and most comments, listed for one document: the newest.
pub const MAX_LISTED_CHANGES: usize = 50;

/// The document type whose documents are followed with those they name.
const REVIEWS: &str = "reviews";

/// Where a document stood when the caller last looked. A part left out is
/// taken as where it stands now, so nothing of it is reported.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Position {
    /// The document's ID.
    pub document_id: String,
    /// The latest revision the caller knows.
    pub revision: Option<u64>,
    /// The highest comment number the caller knows.
    pub last_comment: Option<u64>,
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
    /// Its status, when it changed.
    pub status: Option<StatusChange>,
    /// Its `attention` flag, when it changed.
    pub attention: Option<AttentionChange>,
}

impl DocumentChange {
    /// When the newest of its revisions and comments was made.
    #[must_use]
    pub fn at(&self) -> Option<&str> {
        let revision = self.revisions.last().map(|r| r.at.as_str());
        let comment = self.comments.last().map(|c| c.at.as_str());
        revision.max(comment)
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

/// The revision and the comment number up to which the caller knows a
/// document.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Known {
    revision: u64,
    last_comment: u64,
}

impl Known {
    const NOTHING: Self = Self {
        revision: 0,
        last_comment: 0,
    };

    /// What `sent` knows of a document that stands at `now`; `None` when
    /// it is ahead of it.
    fn sent(sent: &Position, now: Self) -> Option<Self> {
        let known = Self {
            revision: sent.revision.unwrap_or(now.revision),
            last_comment: sent.last_comment.unwrap_or(now.last_comment),
        };
        (known.revision <= now.revision && known.last_comment <= now.last_comment).then_some(known)
    }

    /// The later of the two, part by part.
    fn or_later(self, other: Self) -> Self {
        Self {
            revision: self.revision.max(other.revision),
            last_comment: self.last_comment.max(other.last_comment),
        }
    }
}

/// How the reviews of a document are looked at.
#[derive(Clone, Copy)]
struct Look<'a> {
    /// The time before which changes are passed over.
    floor: Option<&'a str>,
    /// Whether a review the caller did not send is new to it.
    tells_new: bool,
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
        // The documents checked on their own, and those reported so far:
        // two plans may share a review.
        let mut done = documents
            .iter()
            .map(|d| id_of(&d.at))
            .collect::<Result<HashSet<_>, _>>()?;
        for followed in documents {
            let id = id_of(&followed.at)?;
            let row = db::get_document(&self.conn, &id)?.filter(|row| readable(&row.project));
            let Some(row) = row else {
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
            let now = self.known_now(&row)?;
            let sent = Known::sent(&followed.at, now);
            if sent.is_none() {
                answer.ahead.push(row.id.clone());
            }
            let known = self.not_before(floor, &row, sent.unwrap_or(now), &mut answer)?;
            answer.changes.extend(self.change_in(&row, known, now)?);
            let placed = followed.at.revision.is_some() || followed.at.last_comment.is_some();
            let look = Look {
                floor,
                tells_new: placed && sent.is_some(),
            };
            let (since, reviews) =
                self.review_changes(&row, followed, look, &mut done, &mut answer)?;
            answer.documents.push(Stands {
                since: Followed {
                    at: Position::of(&row, known),
                    reviews: since,
                },
                now: Followed {
                    at: Position::of(&row, now),
                    reviews,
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

    /// Adds the changes in the reviews of `row` to `answer`, and returns
    /// where those the caller knows were counted from and where the live
    /// ones stand. A review sent that is of another project or type is
    /// passed over in silence: the caller may not know that it exists.
    fn review_changes(
        &self,
        row: &DocumentRow,
        followed: &Followed,
        look: Look<'_>,
        done: &mut HashSet<String>,
        answer: &mut Changes,
    ) -> Result<(Vec<Position>, Vec<Position>), Error> {
        let named = db::documents_naming(&self.conn, row, REVIEWS, MAX_FOLLOWED_REVIEWS)?;
        let mut sent: Vec<(String, Option<&Position>)> = Vec::new();
        for position in &followed.reviews {
            sent.push((id_of(position)?, Some(position)));
        }
        for id in &named {
            if !sent.iter().any(|(known, _)| known == id) {
                sent.push((id.clone(), None));
            }
        }
        let mut since = Vec::new();
        let mut stand = HashMap::new();
        for (id, position) in sent {
            let review = db::get_document(&self.conn, &id)?
                .filter(|r| r.project_id == row.project_id && r.doc_type == REVIEWS);
            let Some(review) = review else { continue };
            let now = self.known_now(&review)?;
            stand.insert(id.clone(), Position::of(&review, now));
            if done.contains(&id) {
                since.extend(position.cloned());
                continue;
            }
            let known = match position {
                Some(position) => Known::sent(position, now).unwrap_or_else(|| {
                    answer.ahead.push(id.clone());
                    now
                }),
                None if look.tells_new => Known::NOTHING,
                None => now,
            };
            let known = self.not_before(look.floor, &review, known, answer)?;
            // One that is new to the caller stays so for the position too.
            if position.is_some() || !look.tells_new {
                since.push(Position::of(&review, known));
            }
            if let Some(mut change) = self.change_in(&review, known, now)? {
                change.new = position.is_none();
                change.review_of = Some(row.id.clone());
                answer.changes.push(change);
                done.insert(id);
            }
        }
        let stand = named.iter().filter_map(|id| stand.remove(id)).collect();
        Ok((since, stand))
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
        let (revision, last_comment) = db::last_before(&self.conn, &row.id, floor)?;
        let old = Known {
            revision,
            last_comment,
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
        if revisions.is_empty() && comments.is_empty() {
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
