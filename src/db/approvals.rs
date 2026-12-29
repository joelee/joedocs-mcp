//! Queries for approvals (JD-173 D-15): `approvals`, and each document's
//! `last_approval_seq`.

use rusqlite::{Connection, Row, params};

/// What an approval record does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ApprovalAction {
    /// It approves a file.
    #[default]
    Approve,
    /// It withdraws an earlier approval.
    Withdraw,
}

impl ApprovalAction {
    /// The stored name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Withdraw => "withdraw",
        }
    }

    /// The action named `text`, if it is one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [Self::Approve, Self::Withdraw]
            .into_iter()
            .find(|action| action.as_str() == text)
    }
}

/// What an approval record is, by what it does and who wrote it. The two
/// kinds of approval never look alike (JD-173 REQ-07).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApprovalKind {
    /// A signed-in user approved, in the web interface.
    User,
    /// An API key wrote an approver's name in the document.
    Key,
    /// A withdrawal of either.
    Withdrawal,
}

/// One approval record, of an approval or a withdrawal.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ApprovalRow {
    /// The document's ID.
    pub document_id: String,
    /// The record's number in its document, from 1.
    pub number: u64,
    /// What it does.
    pub action: ApprovalAction,
    /// The approved file's path when it was approved, without `.md`;
    /// `None` for the main file, and on a withdrawal.
    pub file: Option<String>,
    /// The revision that last changed the approved file.
    pub revision: Option<u64>,
    /// The history commit of that revision.
    pub commit_id: Option<String>,
    /// SHA-256 of the approved text without its front matter, in hex.
    pub text_sha256: Option<String>,
    /// The request it answers.
    pub request: Option<String>,
    /// The name an API key gave for the approver.
    pub stated_approver: Option<String>,
    /// The front matter key that name was given in.
    pub stated_in: Option<String>,
    /// The number of the user's approval this one repeats.
    pub follows: Option<u64>,
    /// The number of the approval this one withdraws.
    pub withdraws: Option<u64>,
    /// The name of who wrote it: a key's or a user's.
    pub author: String,
    /// The author's API key ID.
    pub author_key: Option<String>,
    /// The author's user ID.
    pub author_user: Option<String>,
    /// The MCP client, or the web interface.
    pub client: String,
    /// The user's role when they wrote it.
    pub role: Option<String>,
    /// How the user was checked: `code` or `session`.
    pub verified: Option<String>,
    /// When it was written.
    pub created_at: String,
    /// The approver's note, or the reason of a withdrawal.
    pub note: String,
    /// SHA-256 of the record's file.
    pub content_sha256: Vec<u8>,
}

impl ApprovalRow {
    /// Which kind of record it is.
    #[must_use]
    pub fn kind(&self) -> ApprovalKind {
        match self.action {
            ApprovalAction::Withdraw => ApprovalKind::Withdrawal,
            ApprovalAction::Approve if self.author_user.is_some() => ApprovalKind::User,
            ApprovalAction::Approve => ApprovalKind::Key,
        }
    }
}

const COLUMNS: &str = "document_id, number, action, file, revision, commit_id, text_sha256, \
     request, stated_approver, stated_in, follows, withdraws, author, author_key, author_user, \
     client, role, verified, created_at, note, content_sha256";

fn from_row(row: &Row<'_>) -> rusqlite::Result<ApprovalRow> {
    let action: String = row.get(2)?;
    let action = ApprovalAction::parse(&action).ok_or_else(|| {
        rusqlite::Error::InvalidColumnType(
            2,
            format!("approval action {action}"),
            rusqlite::types::Type::Text,
        )
    })?;
    Ok(ApprovalRow {
        document_id: row.get(0)?,
        number: row.get(1)?,
        action,
        file: row.get(3)?,
        revision: row.get(4)?,
        commit_id: row.get(5)?,
        text_sha256: row.get(6)?,
        request: row.get(7)?,
        stated_approver: row.get(8)?,
        stated_in: row.get(9)?,
        follows: row.get(10)?,
        withdraws: row.get(11)?,
        author: row.get(12)?,
        author_key: row.get(13)?,
        author_user: row.get(14)?,
        client: row.get(15)?,
        role: row.get(16)?,
        verified: row.get(17)?,
        created_at: row.get(18)?,
        note: row.get(19)?,
        content_sha256: row.get(20)?,
    })
}

/// Adds `row`.
///
/// # Errors
///
/// Returns SQLite errors, such as a number the document already has.
pub fn insert_approval(conn: &Connection, row: &ApprovalRow) -> rusqlite::Result<()> {
    conn.execute(
        &format!(
            "INSERT INTO approvals ({COLUMNS})
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                 ?17, ?18, ?19, ?20, ?21)"
        ),
        params![
            row.document_id,
            row.number,
            row.action.as_str(),
            row.file,
            row.revision,
            row.commit_id,
            row.text_sha256,
            row.request,
            row.stated_approver,
            row.stated_in,
            row.follows,
            row.withdraws,
            row.author,
            row.author_key,
            row.author_user,
            row.client,
            row.role,
            row.verified,
            row.created_at,
            row.note,
            row.content_sha256,
        ],
    )?;
    Ok(())
}

/// Every approval record of `document_id`, oldest first.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn document_approvals(
    conn: &Connection,
    document_id: &str,
) -> rusqlite::Result<Vec<ApprovalRow>> {
    let mut statement = conn.prepare(&format!(
        "SELECT {COLUMNS} FROM approvals WHERE document_id = ?1 ORDER BY number"
    ))?;
    statement.query_map([document_id], from_row)?.collect()
}

/// The highest approval number `document_id` has given (0 for none).
///
/// # Errors
///
/// Returns SQLite errors, and `QueryReturnedNoRows` for no such document.
pub fn last_approval_seq(conn: &Connection, document_id: &str) -> rusqlite::Result<u64> {
    conn.query_row(
        "SELECT last_approval_seq FROM documents WHERE id = ?1",
        [document_id],
        |row| row.get(0),
    )
}

/// Records `seq` as the highest approval number `document_id` has given.
///
/// # Errors
///
/// Returns SQLite errors.
pub fn set_last_approval_seq(
    conn: &Connection,
    document_id: &str,
    seq: u64,
) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE documents SET last_approval_seq = ?2 WHERE id = ?1",
        params![document_id, seq],
    )?;
    Ok(())
}
