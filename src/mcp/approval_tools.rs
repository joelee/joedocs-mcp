//! The parameters and result of `list_approvals` (JD-173 REQ-07).

use rmcp::schemars;
use serde::{Deserialize, Serialize};

use crate::db::ApprovalKind;
use crate::store::{Approval, ApprovalPage, ApprovedText};

fn one() -> u64 {
    1
}

fn default_limit() -> u64 {
    50
}

/// Arguments of `list_approvals`.
#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListApprovalsParams {
    /// Document ID, e.g. JD-42.
    pub document_id: String,
    /// Only the records numbered above this, e.g. the `last_approval` of
    /// an earlier call. A withdrawal is a record of its own, so it is new;
    /// what it does to an older one shows only when that one is read again.
    #[serde(default)]
    pub since: u64,
    /// 1-based position of the first record; use `next_start` from the
    /// previous page.
    #[serde(default = "one")]
    pub start: u64,
    /// Most records to return (1 to 200).
    #[serde(default = "default_limit")]
    pub limit: u64,
}

/// One approval record, and how it stands now.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ApprovalOut {
    /// The record's ID, e.g. JD-42-A3.
    pub id: String,
    /// Its number in the document.
    pub number: u64,
    /// `user_approval`: a signed-in user approved, in the web interface.
    /// `recorded_by_key`: an API key wrote an approver's name in the
    /// document; it proves only that, not who approved. `withdrawal`: it
    /// ends the approval that `withdraws` names, and those that follow it.
    pub kind: String,
    /// On an approval: whether it still stands. False once withdrawn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stands: Option<bool>,
    /// The withdrawal that ended it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdrawn_by: Option<String>,
    /// On a withdrawal: the approval it ends.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdraws: Option<String>,
    /// On a `recorded_by_key`: the user's approval it repeats in the
    /// document, of the same text. The two are one decision.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub follows: Option<String>,
    /// The approved file's path then; absent for the main file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// The file's path now, when it was renamed since.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_now: Option<String>,
    /// The approved revision: the one that last changed the file then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    /// That revision's commit in the history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// SHA-256, in hex, of the approved text, without its front matter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_sha256: Option<String>,
    /// What became of the approved text: `unchanged` (the file still holds
    /// it, word for word), `changed`, or `gone` (the file left the
    /// document).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_now: Option<String>,
    /// With `gone`: the revision that took the file away.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gone_at: Option<u64>,
    /// The request it answers, as `approval_requested` said it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request: Option<String>,
    /// On a `recorded_by_key`: the approver's name, as the key gave it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stated_approver: Option<String>,
    /// The front matter key it gave that name in, `approved_by` or
    /// `signed_off_by`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stated_in: Option<String>,
    /// Who wrote the record: the user's or the key's name.
    pub author: String,
    /// On a user's record: the role they had on the project.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// On a user's record: how they were checked, `code` (an authenticator
    /// code given for this) or `session` (signed in).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verified: Option<String>,
    /// The client it was written with.
    pub client: String,
    /// When it was written (UTC).
    pub created: String,
    /// The approver's note, or the reason of a withdrawal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Result of `list_approvals`.
#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListApprovalsOut {
    /// Document ID.
    pub document_id: String,
    /// Oldest first, withdrawals too.
    pub approvals: Vec<ApprovalOut>,
    /// The highest approval number the document has given so far: pass it
    /// as `since` to find newer ones.
    pub last_approval: u64,
    /// `start` for the next page; absent on the last.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_start: Option<u64>,
}

/// The name agents read for a kind of record.
pub(super) fn kind_name(kind: ApprovalKind) -> &'static str {
    match kind {
        ApprovalKind::User => "user_approval",
        ApprovalKind::Key => "recorded_by_key",
        ApprovalKind::Withdrawal => "withdrawal",
    }
}

impl From<Approval> for ApprovalOut {
    fn from(approval: Approval) -> Self {
        let kind = approval.record.kind();
        let stands = approval.stands();
        let record = approval.record;
        let named = |number: u64| format!("{}-A{number}", record.document_id);
        let (text_now, gone_at) = match approval.text {
            None => (None, None),
            Some(ApprovedText::Unchanged) => (Some("unchanged"), None),
            Some(ApprovedText::Changed) => (Some("changed"), None),
            Some(ApprovedText::Gone(at)) => (Some("gone"), Some(at)),
        };
        Self {
            id: approval.id,
            number: record.number,
            kind: kind_name(kind).to_owned(),
            stands: (kind != ApprovalKind::Withdrawal).then_some(stands),
            withdrawn_by: approval.withdrawn_by.map(named),
            withdraws: record.withdraws.map(named),
            follows: record.follows.map(named),
            file: record.file,
            file_now: approval.renamed_to,
            revision: record.revision,
            commit: record.commit_id,
            text_sha256: record.text_sha256,
            text_now: text_now.map(str::to_owned),
            gone_at,
            request: record.request,
            stated_approver: record.stated_approver,
            stated_in: record.stated_in,
            author: record.author,
            role: record.role,
            verified: record.verified,
            client: record.client,
            created: record.created_at,
            note: Some(record.note).filter(|note| !note.is_empty()),
        }
    }
}

impl From<ApprovalPage> for ListApprovalsOut {
    fn from(page: ApprovalPage) -> Self {
        Self {
            document_id: page.document_id,
            approvals: page.approvals.into_iter().map(ApprovalOut::from).collect(),
            last_approval: page.last_approval,
            next_start: page.next_start,
        }
    }
}
