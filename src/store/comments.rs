//! Comments on documents (JD-137). A comment is a file of its own in the
//! document's folder, `~comments/<n>.md`, numbered from 1 per document,
//! with front matter the server writes (D-02). Each change to one is a
//! history commit with no document revision (D-03), so the document's
//! revision, `updated` and files stay as they were. The index keeps them
//! in `comments` and `comment_fts` (D-01), which `reindex` rebuilds.
//!
//! A comment is evidence only: nothing reads one as an approval, a
//! sign-off or an instruction.

use std::fmt;
use std::str::FromStr;

use serde_json::Value;

use super::answers::NewSet;
use super::documents::{live_row, parse_id, sha256};
use super::journal::Journal;
use super::{Actor, Error, Role, Store, begin_write};
use crate::db::{self, CommentRow, DocumentRow};
use crate::document::DocumentId;
use crate::document::front_matter::Fields;
use crate::history::Commit;

/// The folder of a document's comments, inside its own folder.
pub const COMMENTS_DIR: &str = "~comments";

/// The key list pattern of comment files.
pub const COMMENTS_PATTERN: &str = "~comments/*";

/// The key of a comment that resolved its document's `attention` flag: the
/// flag's text (JD-159 D-15).
pub(super) const RESOLVED_ATTENTION: &str = "resolved_attention";

/// The key of a comment sent as feedback on a request for approval: the
/// request's text (JD-173 REQ-03).
pub(super) const ANSWERED_REQUEST: &str = "answered_request";

/// The key naming the file that asked, when it is not the main file.
pub(super) const ANSWERED_FILE: &str = "answered_file";

/// The key saying what the person who sent the feedback was on the project
/// then, `admin` or `writer` (JD-173 AMD01-REQ-07).
pub(super) const ANSWERED_ROLE: &str = "answered_role";

/// The key saying which revision of the document a set of answers was given
/// to (JD-179 D-09).
pub(super) const ANSWERED_REVISION: &str = "answered_revision";

/// The key saying whether they were sent as `answers` or as `feedback`.
pub(super) const ANSWERED_AS: &str = "answered_as";

/// The key holding them: each question as it was asked, and what was said
/// to it.
pub(super) const ANSWERS: &str = "answers";

/// The front matter keys of a comment file, all written by the server, in
/// the order they are written (D-02).
pub const COMMENT_KEYS: [&str; 27] = [
    "id",
    "document",
    "comment",
    "reply_to",
    "created",
    "created_by",
    "created_by_key",
    "created_by_user",
    "client",
    RESOLVED_ATTENTION,
    ANSWERED_REQUEST,
    ANSWERED_FILE,
    ANSWERED_REVISION,
    ANSWERED_AS,
    ANSWERED_ROLE,
    ANSWERS,
    "returned_at",
    "returned_by",
    "returned_by_key",
    "returned_question",
    "accepted_at",
    "accepted_by",
    "accepted_by_key",
    "revoked_at",
    "revoked_by",
    "edited_at",
    "edited_by",
];

/// The trailer naming the comment a commit changed (D-03).
pub(super) const COMMENT_TRAILER: &str = "JoeDocs-Comment";

/// The trailer saying what the commit did to it: `add`, `edit`, `remove`
/// or `restore`, and `accept`, `return` or `revoke` for a set of answers.
pub(super) const COMMENT_ACTION_TRAILER: &str = "JoeDocs-Comment-Action";

const CLIENT_TRAILER: &str = "JoeDocs-Client";

/// A comment's ID: its document's ID and its number, as `JD-89-12`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommentId {
    document: DocumentId,
    number: u64,
}

impl CommentId {
    /// Comment `number` of `document`.
    #[must_use]
    pub fn new(document: DocumentId, number: u64) -> Self {
        Self { document, number }
    }

    /// The document's ID.
    #[must_use]
    pub fn document(&self) -> &DocumentId {
        &self.document
    }

    /// The comment's number in its document, from 1.
    #[must_use]
    pub fn number(&self) -> u64 {
        self.number
    }
}

impl fmt::Display for CommentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.document, self.number)
    }
}

/// A comment ID that is not in the form `JD-89-12`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("\"{0}\" is not a comment ID such as JD-89-12")]
pub struct InvalidCommentId(pub String);

impl FromStr for CommentId {
    type Err = InvalidCommentId;

    /// Parses `JD-89-12` exactly: the project key in upper case, and
    /// numbers from 1 with no leading zero.
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidCommentId(value.to_owned());
        let (document, number) = value.rsplit_once('-').ok_or_else(invalid)?;
        let parsed: DocumentId = document.parse().map_err(|_| invalid())?;
        if parsed.to_string() != document
            || number.is_empty()
            || number.starts_with('0')
            || !number.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(invalid());
        }
        let number = number.parse().map_err(|_| invalid())?;
        Ok(Self::new(parsed, number))
    }
}

/// A comment to add.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewComment<'a> {
    /// The document commented on.
    pub document_id: &'a str,
    /// The comment's Markdown.
    pub content: &'a str,
    /// The ID of the comment this one answers, of the same document.
    pub reply_to: Option<&'a str>,
}

/// What a comment written with it takes off its document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Answers<'a> {
    /// Nothing: a plain comment.
    Nothing,
    /// The document's `attention` flag, with this text.
    Attention(&'a str),
    /// A file's request for approval, with this text.
    Request {
        /// The request.
        text: &'a str,
        /// The file that asked; `None` for the main file.
        file: Option<&'a str>,
        /// What the person who answers is on the project now.
        role: Role,
    },
    /// The questions of a file (JD-179 D-09).
    Set(NewSet<'a>),
}

impl Answers<'_> {
    /// The front matter keys that say so.
    fn keys(self) -> Result<Vec<(&'static str, Value)>, Error> {
        Ok(match self {
            Self::Nothing => Vec::new(),
            Self::Attention(flag) => vec![(RESOLVED_ATTENTION, flag.into())],
            Self::Request { text, file, role } => std::iter::once((ANSWERED_REQUEST, text.into()))
                .chain(file.map(|file| (ANSWERED_FILE, file.into())))
                .chain([(ANSWERED_ROLE, role.as_str().into())])
                .collect(),
            Self::Set(set) => set.keys()?,
        })
    }
}

/// What [`Store::add_comment`] wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddedComment {
    /// The new comment's ID.
    pub comment_id: String,
    /// Its number.
    pub number: u64,
    /// The document's ID.
    pub document_id: String,
    /// When, as RFC 3339 text.
    pub created: String,
    /// The document's revision, which a comment does not change.
    pub revision: u64,
}

impl Store {
    /// Adds a comment to a live multi-file document, as the file
    /// `~comments/<n>.md` and one commit, numbered under the write lock.
    /// The document's revision and front matter are unchanged.
    ///
    /// # Errors
    ///
    /// Returns [`Error::CommentDenied`] for an actor with neither an API
    /// key nor a user, [`Error::Invalid`] for empty content, a bad
    /// `reply_to` or a single-file document, [`Error::NotFound`],
    /// [`Error::Archived`], [`Error::TooLarge`], [`Error::Integrity`] when
    /// a file the index does not know holds the comment's path, and
    /// storage errors.
    pub fn add_comment(
        &mut self,
        actor: &Actor,
        request: &NewComment<'_>,
    ) -> Result<AddedComment, Error> {
        check_new(actor, request)?;
        let _lock = begin_write(&self.paths, &self.conn, self.history.as_ref())?;
        self.add_comment_locked(actor, request, Answers::Nothing)
    }

    /// [`Store::add_comment`] while the caller holds the write lock;
    /// `answers` is the flag or the request it answers. Refuses before it
    /// writes anything.
    pub(super) fn add_comment_locked(
        &mut self,
        actor: &Actor,
        request: &NewComment<'_>,
        answers: Answers<'_>,
    ) -> Result<AddedComment, Error> {
        let id = check_new(actor, request)?;
        let row = live_row(&self.conn, &id)?;
        if !row.multifile {
            return Err(Error::invalid(
                "document_id",
                format!(
                    "{} is a single-file document from before 0.7.0, which takes no comments; \
                     convert it first (joedocs document convert)",
                    row.id
                ),
            ));
        }
        let reply_to = request
            .reply_to
            .map(|reply| reply_target(&self.conn, &id, reply))
            .transpose()?;
        let number = db::last_comment_seq(&self.conn, &row.id)? + 1;
        let comment_id = CommentId::new(id, number).to_string();
        let at = self.clock.now();
        let created = crate::clock::format_timestamp(at);
        let mut fields = new_fields(actor, &comment_id, number, reply_to.as_ref(), &created);
        for (key, value) in answers.keys()? {
            fields.insert(key.to_owned(), value);
        }
        let text = render_comment(&fields, request.content)?;
        check_size(
            &text,
            self.settings.max_document_bytes,
            matches!(answers, Answers::Set(_)),
        )?;
        let path = comment_path(&row, number);
        let full = self.paths.home.join(&path);
        if full.exists() {
            return Err(Error::Integrity {
                id: row.id.clone(),
                path,
            });
        }
        let message = comment_message(
            &format!("Comment {comment_id} on {}", row.id),
            &comment_id,
            "add",
            actor,
        );
        let tx = self.conn.transaction()?;
        let mut journal = Journal::default();
        journal.write(&full, text.as_bytes())?;
        let commit_id = self.history.commit(&Commit {
            paths: vec![path],
            author: actor.name().to_owned(),
            at,
            message,
        })?;
        journal.complete();
        db::set_last_comment_seq(&tx, &row.id, number)?;
        let row_id = db::insert_comment(
            &tx,
            &CommentRow {
                id: 0,
                document_id: row.id.clone(),
                number,
                reply_to: reply_to.as_ref().map(CommentId::number),
                author: actor.name().to_owned(),
                author_key: actor.key_id().map(str::to_owned),
                author_user: actor.user_id().map(str::to_owned),
                client: actor.client().to_owned(),
                created_at: created.clone(),
                edited_at: None,
                edited_by: None,
                content_sha256: sha256(text.as_bytes()),
                removed_at: None,
                removed_by: None,
                removed_reason: None,
            },
        )?;
        db::index_comment(&tx, row_id, request.content)?;
        if let Answers::Set(set) = answers {
            set.insert(&tx, &row.id, row_id)?;
        }
        db::set_history_head(&tx, &commit_id)?;
        tx.commit()?;
        Ok(AddedComment {
            comment_id,
            number,
            document_id: row.id,
            created,
            revision: row.revision,
        })
    }

    /// The highest comment number document `id` has given, removed
    /// comments included (0 for none).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a malformed ID, [`Error::NotFound`],
    /// and database errors.
    pub fn last_comment(&self, id: &str) -> Result<u64, Error> {
        let id = parse_id(id)?.to_string();
        if db::get_document(&self.conn, &id)?.is_none() {
            return Err(Error::NotFound(id));
        }
        Ok(db::last_comment_seq(&self.conn, &id)?)
    }

    /// Every comment of document `id`, live and removed, oldest first.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a malformed ID, and database errors.
    pub fn comments_of(&self, id: &str) -> Result<Vec<CommentRow>, Error> {
        let id = parse_id(id)?.to_string();
        Ok(db::document_comments(&self.conn, &id)?)
    }

    /// How many live comments each of `ids` has, for those with any
    /// (JD-138 D-11): one grouped query per 500 IDs. Changes nothing.
    ///
    /// # Errors
    ///
    /// Returns database errors.
    pub fn comment_counts(
        &self,
        ids: &[String],
    ) -> Result<std::collections::HashMap<String, u64>, Error> {
        let mut counts = std::collections::HashMap::new();
        for chunk in ids.chunks(500) {
            counts.extend(db::live_comment_counts(&self.conn, chunk)?);
        }
        Ok(counts)
    }

    /// Comment `number` of document `id`, live or removed, if it was ever
    /// given: for a quick link to it (JD-138 D-02).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] for a malformed ID, and database errors.
    pub fn find_comment(&self, id: &str, number: u64) -> Result<Option<CommentRow>, Error> {
        let id = parse_id(id)?.to_string();
        Ok(db::get_comment(&self.conn, &id, number)?)
    }
}

/// The checks of a new comment that need no lock: its document's ID.
pub(super) fn check_new(actor: &Actor, request: &NewComment<'_>) -> Result<DocumentId, Error> {
    let id = parse_id(request.document_id)?;
    if request.content.trim().is_empty() {
        return Err(Error::invalid("content", "must not be empty"));
    }
    if actor.key_id().is_none() && actor.user_id().is_none() {
        return Err(Error::CommentDenied(
            "a comment is written with an API key or by a signed-in user".to_owned(),
        ));
    }
    Ok(id)
}

/// The comment `reply` names, which must be a comment of `document`.
fn reply_target(
    conn: &db::Connection,
    document: &DocumentId,
    reply: &str,
) -> Result<CommentId, Error> {
    let target: CommentId = reply
        .parse()
        .map_err(|e: InvalidCommentId| Error::invalid("reply_to", e.to_string()))?;
    if target.document() != document {
        return Err(Error::invalid(
            "reply_to",
            format!("{target} is a comment of another document, not {document}"),
        ));
    }
    match db::get_comment(conn, &document.to_string(), target.number())? {
        None => Err(Error::invalid(
            "reply_to",
            format!("{document} has no comment {target}"),
        )),
        Some(comment) if comment.removed_at.is_some() => {
            Err(Error::CommentRemoved(target.to_string()))
        }
        Some(_) => Ok(target),
    }
}

/// The front matter of a new comment (D-02), in its order.
fn new_fields(
    actor: &Actor,
    comment_id: &str,
    number: u64,
    reply_to: Option<&CommentId>,
    created: &str,
) -> Fields {
    let mut fields = Fields::new();
    fields.insert("id".into(), comment_id.into());
    let document = comment_id.rsplit_once('-').map_or(comment_id, |(d, _)| d);
    fields.insert("document".into(), document.into());
    fields.insert("comment".into(), number.into());
    if let Some(reply) = reply_to {
        fields.insert("reply_to".into(), reply.to_string().into());
    }
    fields.insert("created".into(), created.into());
    fields.insert("created_by".into(), actor.name().into());
    if let Some(key) = actor.key_id() {
        fields.insert("created_by_key".into(), key.into());
    } else if let Some(user) = actor.user_id() {
        fields.insert("created_by_user".into(), user.into());
    }
    fields.insert("client".into(), actor.client().into());
    fields
}

/// The live comments of `row`, each with its vault path.
pub(super) fn live_comments(
    conn: &db::Connection,
    row: &DocumentRow,
) -> Result<Vec<(CommentRow, String)>, Error> {
    Ok(db::document_comments(conn, &row.id)?
        .into_iter()
        .filter(|comment| comment.removed_at.is_none())
        .map(|comment| {
            let path = comment_path(row, comment.number);
            (comment, path)
        })
        .collect())
}

/// The commit message of a change to a comment: `subject`, then the
/// comment trailers (D-03).
pub(super) fn comment_message(
    subject: &str,
    comment_id: &str,
    action: &str,
    actor: &Actor,
) -> String {
    format!(
        "{subject}\n\n{COMMENT_TRAILER}: {comment_id}\n{COMMENT_ACTION_TRAILER}: {action}\n\
         {CLIENT_TRAILER}: {}\n",
        actor.client()
    )
}

/// The vault path of comment `number` of `row`.
pub(super) fn comment_path(row: &DocumentRow, number: u64) -> String {
    super::files::vault_path(row, &format!("{COMMENTS_DIR}/{number}"))
}

/// How many bytes an accept and a revoke may add to a comment that holds
/// answers.
const ROOM: u64 = 1024;

/// Refuses a comment file of more than `max` bytes. One that `holds_answers`
/// leaves room for what an agent and the person still do with them, so that
/// neither is ever refused for its size (JD-179 AMD01-D-10).
pub(super) fn check_size(text: &str, max: u64, holds_answers: bool) -> Result<(), Error> {
    let size = text.len() as u64;
    let with_room = max.saturating_sub(ROOM);
    if holds_answers && size > with_room {
        return Err(Error::AnswersTooLarge {
            size,
            limit: with_room,
        });
    }
    if size > max {
        return Err(Error::TooLarge { size, limit: max });
    }
    Ok(())
}

/// A comment file: `---`, `fields`, `---`, then `body` as given.
pub(super) fn render_comment(fields: &Fields, body: &str) -> Result<String, Error> {
    let yaml = serde_saphyr::to_string(fields)
        .map_err(|e| Error::invalid("content", format!("cannot write front matter: {e}")))?;
    let newline = if yaml.ends_with('\n') { "" } else { "\n" };
    Ok(format!("---\n{yaml}{newline}---\n{body}"))
}
